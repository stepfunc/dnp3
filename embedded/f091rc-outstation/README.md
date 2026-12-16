# NUCLEO-F091RC outstation

A `dnp3-core` outstation on a NUCLEO-F091RC (Cortex-M0, `thumbv6m-none-eabi`), in a bare metal loop
with no executor. It's an experiment, not a supported example, and isn't part of the workspace or
CI.

It talks on USART2 (PA2/PA3), which the board wires to the ST-LINK's virtual COM port, so the
ST-LINK's USB Mini-B connector carries both flashing and DNP3: 115200 8N1, outstation 1024, master
1. It uses `dnp3-core` unchanged, with no logging.

Every point is in an event class, and changes go out in unsolicited responses once the master
enables them. Timestamps are milliseconds since boot, marked unsynchronized.

| Point | Source | Class |
|---|---|---|
| Binary input 0 | user button B1 (PC13), 1 while pressed, read every 50 ms | 1 |
| Binary output status 3 | user LED LD2 (PA5), set by CROB latch on and off on index 3, where the `dnp3` example master's `cmd` latches it on | 1 |
| Analog input 0 | die temperature, tenths of a degree C, 0.5 degree deadband | 1 |
| Analog input 1 | supply voltage (VDDA), mV, 20 mV deadband | 2 |
| Analog input 2 | peak heap use, bytes | 3 |
| Analog input 3 | peak stack use, bytes | 3 |
| Analog input 4 | CPU use over the last second, tenths of a percent, 1% deadband | 3 |

The temperature and supply voltage come from the ADC's internal channels and the factory
calibration values in system memory; they are measured once a second. The temperature is the die's,
a few degrees above ambient. Renode has no calibration values, so neither point changes there.

Received bytes go from the USART interrupt into a ring that neither side locks: the F0's USART holds
a single received byte, so masking interrupts for longer than a character time loses data.
Transmitted bytes go out by DMA (DMA1 channel 4, request 9 in `DMA1_CSELR`) while the CPU sleeps.

CPU use is the share of each second the main loop wasn't asleep in `wfi`, timed with TIM2 at the
8 MHz CPU clock. Interrupts are masked from the decision to sleep until the idle time is counted, so
interrupt handlers count as busy. At rest it reads about 3%, most of it the 1 ms SysTick waking the
loop; the ADC's busy wait each second adds about 0.2%.

`RX_OVERRUNS` and `RX_OVERFLOWS` count lost bytes, and `HEAP_PEAK` the peak heap, for a debugger
(`probe-rs read --chip STM32F091RC b32 <address> 1`, with the address from `llvm-nm`).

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
