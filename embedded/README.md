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
writing a frame, handling an input, or waiting, which races a read against the core's deadline, the
next measurement and the button. Only the transport and the board's peripherals differ.

Both run outstation 1024 for master 1. Every point is in an event class, and changes go out in
unsolicited responses once the master enables them. The points both boards have are at the same
indices:

| Point | Source | Class |
|---|---|---|
| Binary input 0 | user button B1, 1 while pressed | 1 |
| Binary output 0 | a user LED, latched on and off by CROB | 1 |
| Analog input 0 | die temperature, tenths of a degree C, 0.5 degree deadband | 2 |
| Analog input 1 | peak heap use, bytes | 3 |
| Analog input 2 | peak stack use, bytes | 3 |

Each board's README lists its own points after these. Timestamps are milliseconds since boot,
marked unsynchronized. The peak stack is measured by filling the free RAM below the stack with a
pattern at boot and finding the deepest word that lost it, so it's a lower bound covering the paths
that ran.

## Tools

- `tools/link_status.py <serial device | host:port>` sends REQUEST_LINK_STATUS from master 1 and
  checks the LINK_STATUS reply, over serial at 115200 8N1 or TCP.
- Each board's `sim/run.sh` runs its firmware in [Renode](https://renode.io), runs a command you
  give it, then stops Renode. The portable Renode release needs no root.
