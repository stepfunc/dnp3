"""Report a running board's peak heap and stack use, read through probe-rs.

usage: python3 memory_usage.py <probe-rs chip> <firmware ELF> <heap size in bytes>

The firmware puts its heap at the end of the statics (`__sheap`) and builds `cortex-m-rt` with the
`paint-stack` feature, which fills everything from there to the top of RAM (`_stack_start`) with
0xCCCCCCCC before `main`. The heap allocates upward from its start and writes a free-block header
past the highest block in use, so the highest word in the heap that lost the paint is the heap's
high-water mark, fragmentation included. The stack grows down from the top of RAM, so the lowest
word above the heap that lost the paint is the deepest the stack reached. Both are lower bounds that
cover only the paths that ran. Reading doesn't stop the firmware.
"""
import glob
import os
import subprocess
import sys

PAINT = 0xCCCCCCCC


def llvm_nm():
    sysroot = subprocess.run(["rustc", "--print", "sysroot"], capture_output=True, text=True, check=True).stdout.strip()
    found = glob.glob(os.path.join(sysroot, "lib", "rustlib", "*", "bin", "llvm-nm"))
    if not found:
        sys.exit("llvm-nm not found: rustup component add llvm-tools")
    return found[0]


def symbol(elf, name):
    out = subprocess.run([llvm_nm(), elf], capture_output=True, text=True, check=True).stdout
    for line in out.splitlines():
        fields = line.split()
        if len(fields) == 3 and fields[2] == name:
            return int(fields[0], 16)
    sys.exit(f"{name} not found in {elf}")


def read_words(chip, address, count):
    out = subprocess.run(
        ["probe-rs", "read", "--chip", chip, "b32", hex(address), str(count)],
        capture_output=True, text=True, check=True,
    ).stdout
    words = []
    for line in out.splitlines():
        fields = line.split()
        if fields and fields[0].endswith(":"):
            words += [int(word, 16) for word in fields[1:]]
    return words


chip, elf, heap_size = sys.argv[1], sys.argv[2], int(sys.argv[3], 0)
heap_start = symbol(elf, "__sheap")
top = symbol(elf, "_stack_start")
words = read_words(chip, heap_start, (top - heap_start) // 4)
heap_words = heap_size // 4

heap_used = max((i + 1 for i in range(heap_words) if words[i] != PAINT), default=0) * 4
deepest = next((i for i in range(heap_words, len(words)) if words[i] != PAINT), len(words))
stack_used = (len(words) - deepest) * 4
print(f"heap:  {heap_used} of {heap_size} bytes (high-water mark, from {heap_start:#x})")
print(f"stack: {stack_used} of {top - heap_start - heap_size} bytes (deepest {heap_start + deepest * 4:#x})")
