# NUCLEO-F091RC outstation

A `dnp3-core` outstation on a NUCLEO-F091RC (Cortex-M0, `thumbv6m-none-eabi`), in a bare metal loop
with no executor. It's an experiment, not a supported example, and isn't part of the workspace or
CI.

It talks on USART2 (PA2/PA3), which the board wires to the ST-LINK's virtual COM port, so the
ST-LINK's USB Mini-B connector carries both flashing and DNP3: 115200 8N1, outstation 1024, master
1. Analog input 0 changes every second and goes out in an unsolicited response once the master
enables them. It uses `dnp3-core` unchanged, with no logging.

## Building

```
cd embedded/f091rc-outstation
cargo build --release
```

The heap is 14 KB of the chip's 32 KB of SRAM; the stack gets most of the rest.

## On hardware

```
probe-rs download --chip STM32F091RC target/thumbv6m-none-eabi/release/f091rc-outstation
probe-rs reset --chip STM32F091RC
```

The virtual COM port shows up as `/dev/ttyACM*`. Point a master at it at 115200 baud, or check
the link with `python3 sim/link_status.py /dev/ttyACM0`. On Linux, probe-rs needs a udev rule
that gives you access to the ST-LINK V2-1 (USB ID `0483:374b`).

## In Renode

```
RENODE=/path/to/renode sim/run.sh
```

puts USART2 on the pseudo-terminal `target/sim/uart`. `python3 sim/link_status.py target/sim/uart`
sends a REQUEST_LINK_STATUS from master 1 and checks the LINK_STATUS reply. A master can use the
same pseudo-terminal. `sim/nucleo_f091rc.repl` gives Renode's STM32F0 platform the F091RC's flash
and RAM and its 8 MHz reset clock.
