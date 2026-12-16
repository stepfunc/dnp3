"""Send the outstation a REQUEST_LINK_STATUS from master 1 and check it answers LINK_STATUS.

usage: python3 link_status.py <serial device>
"""
import os
import sys
import termios
import time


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


fd = os.open(sys.argv[1], os.O_RDWR | os.O_NOCTTY)
# raw 115200 8N1: no echo, line editing or character translation
attrs = termios.tcgetattr(fd)
attrs[0] = 0
attrs[1] = 0
attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL
attrs[3] = 0
attrs[4] = attrs[5] = termios.B115200
attrs[6][termios.VMIN], attrs[6][termios.VTIME] = 0, 1
termios.tcsetattr(fd, termios.TCSANOW, attrs)
termios.tcflush(fd, termios.TCIOFLUSH)

# DIR and PRM set, function 9: from master 1 to outstation 1024
os.write(fd, header(0xC9, 1024, 1))
# DIR and PRM clear, function 11: from outstation 1024 to master 1. Other traffic can come first:
# the outstation's unsolicited responses and keep-alives, and bytes the ST-LINK held while the
# port was closed
expected = header(0x0B, 1, 1024)
received = b""
deadline = time.time() + 5
while expected not in received and time.time() < deadline:
    received += os.read(fd, 512)
print("received:", received.hex(" ") or "nothing")
found = expected in received
print("LINK_STATUS from outstation 1024: " + ("ok" if found else "FAILED, expected " + expected.hex(" ")))
sys.exit(not found)
