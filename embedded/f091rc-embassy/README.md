# NUCLEO-F091RC outstation on Embassy

A `dnp3-core` outstation on a NUCLEO-F091RC (Cortex-M0, `thumbv6m-none-eabi`) with
[Embassy](https://embassy.dev). It's an experiment, not a supported example, and isn't part of the
workspace or CI.

It talks on USART2 (PA2/PA3), which the board wires to the ST-LINK's virtual COM port, so the
ST-LINK's USB Mini-B connector carries both flashing and DNP3: 115200 8N1, outstation 1024, master
1. It uses `dnp3-core` unchanged, with no logging.

Every point is in an event class, and changes go out in unsolicited responses once the master
enables them. Timestamps are milliseconds since boot, marked unsynchronized.

| Point | Source | Class |
|---|---|---|
| Binary input 0 | user button B1 (PC13), 1 while pressed, read 20 ms after an edge | 1 |
| Binary output status 3 | user LED LD2 (PA5), set by CROB latch on and off on index 3, where the `dnp3` example master's `cmd` latches it on | 1 |
| Analog input 0 | die temperature, tenths of a degree C, 0.5 degree deadband | 1 |
| Analog input 1 | supply voltage (VDDA), mV, 20 mV deadband | 2 |
| Analog input 2 | peak heap use, bytes | 3 |
| Analog input 3 | peak stack use, bytes | 3 |
| Analog input 4 | CPU use over the last second, tenths of a percent, 1% deadband | 3 |

The temperature and supply voltage come from the ADC's internal channels and the factory
calibration values in system memory; they are measured once a second. The temperature is the die's,
a few degrees above ambient.

## How it runs

One task runs the outstation. It polls the session and does the one thing each poll returns:
writes a frame, handles an input, or waits, racing a read against the core's deadline, the next
measurement and the button. The UART sends by DMA, and receives by DMA into a ring that the read
takes bytes from, so the CPU sleeps while bytes move and there is no interrupt per byte.

`main` runs Embassy's raw executor in its own loop rather than `#[embassy_executor::main]`, to
measure CPU use: it times each sleep (`wfe`, with interrupts masked and SEVONPEND set, so interrupt
handlers count as busy) against Embassy's clock.

`RX_ERRORS` counts receive errors, and `HEAP_PEAK` the peak heap, for a debugger
(`probe-rs read --chip STM32F091RC b32 <address> 1`, with the address from `llvm-nm`).

## Building

```
cd embedded/f091rc-embassy
cargo build --release
```

The heap is 14 KB of the chip's 32 KB of SRAM; the stack gets most of the rest.

## On hardware

```
probe-rs download --chip STM32F091RC target/thumbv6m-none-eabi/release/f091rc-embassy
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
and RAM, its 8 MHz clock on SysTick and TIM3 (Embassy's time driver), and memory where PWR is,
which the platform doesn't model. Renode has no calibration values, so the temperature and supply
voltage don't change there.
