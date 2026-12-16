"""Send an outstation a REQUEST_LINK_STATUS from master 1 and check it answers LINK_STATUS.

usage: python3 link_status.py <serial device | host:port>

A serial device is opened raw at 115200 8N1, such as /dev/ttyACM0 or a Renode pseudo-terminal;
host:port is a TCP connection, such as 192.168.100.2:20000.
"""
import os
import socket
import sys
import termios
import time

OUTSTATION = 1024
MASTER = 1


def crc(data):
    value = 0
    for byte in data:
        value ^= byte
        for _ in range(8):
            value = (value >> 1) ^ 0xA6BC if value & 1 else value >> 1
    value ^= 0xFFFF
    return bytes([value & 0xFF, value >> 8])


def header(control, destination, source):
    block = bytes([0x05, 0x64, 0x05, control]) + destination.to_bytes(2, "little") + source.to_bytes(2, "little")
    return block + crc(block)


class Serial:
    def __init__(self, path):
        self.fd = os.open(path, os.O_RDWR | os.O_NOCTTY)
        # raw 115200 8N1: no echo, line editing or character translation
        attrs = termios.tcgetattr(self.fd)
        attrs[0] = 0
        attrs[1] = 0
        attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
        attrs[3] = 0
        attrs[4] = attrs[5] = termios.B115200
        attrs[6][termios.VMIN], attrs[6][termios.VTIME] = 0, 1
        termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        termios.tcflush(self.fd, termios.TCIOFLUSH)

    def write(self, data):
        os.write(self.fd, data)

    def read(self):
        return os.read(self.fd, 512)


class Tcp:
    def __init__(self, address):
        host, port = address.rsplit(":", 1)
        self.socket = socket.create_connection((host, int(port)), timeout=5)
        self.socket.settimeout(0.1)

    def write(self, data):
        self.socket.sendall(data)

    def read(self):
        try:
            return self.socket.recv(512)
        except socket.timeout:
            return b""


target = sys.argv[1]
port = Tcp(target) if ":" in target and not target.startswith("/") else Serial(target)

# DIR and PRM set, function 9: from the master to the outstation
port.write(header(0xC9, OUTSTATION, MASTER))
# DIR and PRM clear, function 11: from the outstation to the master. Other traffic can come first:
# the outstation's unsolicited responses and keep-alives, and bytes the ST-LINK held while the
# port was closed
expected = header(0x0B, MASTER, OUTSTATION)
received = b""
deadline = time.time() + 5
while expected not in received and time.time() < deadline:
    received += port.read()
print("received:", received.hex(" ") or "nothing")
found = expected in received
print(f"LINK_STATUS from outstation {OUTSTATION}: " + ("ok" if found else "FAILED, expected " + expected.hex(" ")))
sys.exit(not found)
