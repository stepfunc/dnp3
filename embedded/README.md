# Embedded examples

Two firmware builds of the `dnp3-core` outstation on STM32 Nucleo boards, with
[Embassy](https://embassy.dev). They aren't part of the workspace or CI: each is a crate of its own,
built for its board's target.

| Directory | Board | Transport |
|---|---|---|
| [`f091rc-embassy`](f091rc-embassy) | NUCLEO-F091RC (Cortex-M0, 256 KB flash, 32 KB RAM) | Serial on the ST-LINK's virtual COM port |
| [`h723zg-embassy`](h723zg-embassy) | NUCLEO-H723ZG (Cortex-M7, 1 MB flash, 564 KB RAM) | TCP on the on-board Ethernet, port 20000 |

Both use `dnp3-core` unchanged, with no logging, and have the same shape. The main task builds the
outstation and runs its session: it polls the session and does the one thing each poll returns,
writing a frame, handling an input, or waiting, which races a read against the core's deadline and
the board's inputs. Only the transport and the board's peripherals differ.

Both run outstation 1024 for master 1. Every point is in an event class, and changes go out in
unsolicited responses once the master enables them. Binary input 0 is the user button B1 on both,
and binary output 0 a user LED, latched on and off by CROB; each board's README lists its points.
Timestamps are milliseconds since boot, marked unsynchronized.

## Memory

| | F091RC | H723ZG |
|---|---|---|
| Flash (code and read-only data) | 138,752 bytes | 160,560 bytes |
| Statics | 2,828 bytes | 20,796 bytes |
| Heap, high-water mark | 8,876 of 14,336 bytes | not yet measured on the board |
| Stack, deepest | 5,156 bytes | not yet measured on the board |

Each firmware puts its heap where the statics end, and builds `cortex-m-rt` with its `paint-stack`
feature, which fills the RAM from there to the top of the stack with a pattern before `main`. The
firmware itself measures nothing: `tools/memory_usage.py` reads that RAM through probe-rs while it
runs. The heap allocates upward and writes a free-block header past its highest block, so the highest
word in the heap that lost the pattern is its high-water mark, fragmentation included; the lowest
word above the heap that lost it is the deepest the stack reached. Both cover only the paths that
ran. The F091RC figures are after a master's startup sequence, a CROB and 1,000 Aegis application
layer cases.

## Tools

- `tools/link_status.py <serial device | host:port>` sends REQUEST_LINK_STATUS from master 1 and
  checks the LINK_STATUS reply, over serial at 115200 8N1 or TCP.
- `tools/memory_usage.py <probe-rs chip> <ELF> <heap size>` reports a running board's heap
  high-water mark and deepest stack, for example
  `python3 tools/memory_usage.py STM32F091RC f091rc-embassy/target/thumbv6m-none-eabi/release/f091rc-embassy 14336`.
- `f091rc-embassy/sim/run.sh` runs the F091RC firmware in [Renode](https://renode.io), runs a
  command you give it, then stops Renode. The portable Renode release needs no root.
