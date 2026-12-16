# NUCLEO-F091RC outstation

A `dnp3-core` outstation on a NUCLEO-F091RC (Cortex-M0, `thumbv6m-none-eabi`) with
[Embassy](https://embassy.dev), on serial. See [the overview](../README.md) for what both board
examples share.

It talks on USART2 (PA2/PA3), which the board wires to the ST-LINK's virtual COM port, so the
ST-LINK's USB Mini-B connector carries both flashing and DNP3: 115200 8N1, outstation 1024, master
1. The UART sends and receives by DMA: received bytes land in a ring the read takes them from, so
there is no interrupt per byte.

| Point | Source | Class |
|---|---|---|
| Binary input 0 | user button B1 (PC13), 1 while pressed | 1 |
| Binary output 0 | user LED LD2 (PA5), latched on and off by CROB | 1 |
| Analog input 0 | die temperature, tenths of a degree C, 0.5 degree deadband | 2 |
| Analog input 1 | peak heap use, bytes | 3 |
| Analog input 2 | peak stack use, bytes | 3 |
| Analog input 3 | supply voltage (VDDA), mV, 20 mV deadband | 2 |

The temperature and supply voltage come from the ADC's internal channels and the factory
calibration values in system memory. The temperature is the die's, a few degrees above ambient.

The outstation uses the smallest buffers the standard allows (249 bytes) and 10 events per class,
so it fits the chip's 32 KB of SRAM: a 14 KB heap, of which it uses about 9 KB, and about 5 KB of
stack. `RX_ERRORS` counts receive errors for a debugger.

## Building and flashing

```
cd embedded/f091rc-embassy
cargo run --release
```

builds the firmware, flashes it with `probe-rs run` and starts it; Ctrl-C detaches, and the board
keeps running. Don't start it with `probe-rs reset` instead: when probe-rs attaches to an STM32F0 it
read-modifies-writes `RCC_APB2ENR` to clock the debug unit, and if the firmware enables the ADC
between the read and the write, the write turns the ADC's clock back off and the first measurement
never completes. A board that powers up on its own is unaffected.

The virtual COM port shows up as `/dev/ttyACM*`. Point a master at it at 115200 baud, or check the
link with `python3 ../tools/link_status.py /dev/ttyACM0`. On Linux, probe-rs needs a udev rule that
gives you access to the ST-LINK V2-1 (USB ID `0483:374b`).

## In Renode

```
RENODE=/path/to/renode sim/run.sh python3 ../tools/link_status.py target/sim/uart
```

runs the firmware with USART2 on the pseudo-terminal `target/sim/uart`, runs the command (a shell if
there is none, from which a master can use the pseudo-terminal), then stops Renode.
`sim/nucleo_f091rc.repl` gives Renode's STM32F0 platform the F091RC's flash and RAM, its 8 MHz clock
on SysTick and TIM3 (Embassy's time driver), and memory where PWR is, which the platform doesn't
model. The firmware leaves the 48 MHz oscillator off, which only USB needs and whose ready bit
Renode never sets. Renode has no calibration values, so the temperature and supply voltage aren't
reported there.
