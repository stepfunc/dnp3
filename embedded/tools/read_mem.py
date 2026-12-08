"""Read a firmware's peak heap and stack from a running Renode machine through its monitor.

usage: read_mem.py <monitor port> <HEAP_PEAK address> <paint start> <stack top>

The firmware records its peak heap use in HEAP_PEAK and fills the RAM from <paint start> up to its
initial stack pointer with 0xA5 at boot; the lowest byte that no longer holds the pattern is the
deepest the stack reached. Quits Renode when done.
"""
import re
import socket
import sys
import time

port, heap_peak, base, top = (int(arg, 0) for arg in sys.argv[1:5])
monitor = socket.create_connection(("127.0.0.1", port))
monitor.settimeout(1.5)


def command(text, wait=0.6):
    monitor.sendall((text + "\n").encode())
    time.sleep(wait)
    out = b""
    try:
        while True:
            data = monitor.recv(1 << 22)
            if not data:
                break
            out += data
    except socket.timeout:
        pass
    # drop the echoed command and the terminal's escape sequences
    return re.sub(rb"\x1b\[[0-9;?]*[A-Za-z]", b"", out).decode(errors="replace").split("\n", 1)[-1]


command("mach set 0")
peak = int(re.search(r"0x[0-9A-Fa-f]{8}", command(f"sysbus ReadDoubleWord {heap_peak:#x}")).group(0), 16)
print(f"peak heap: {peak} bytes")
values = [int(v, 16) for v in re.findall(r"0x([0-9A-Fa-f]{2})", command(f"sysbus ReadBytes {base:#x} {top - base}", 5))]
deepest = next(i for i, v in enumerate(values) if v != 0xA5)
print(f"peak stack: {top - (base + deepest)} bytes (deepest address {base + deepest:#x})")
command("quit")
