# Embedded experiments

Two firmware builds of the `dnp3-core` outstation, and Renode simulations that drive each with the
`dnp3` example master. They record the results in
[#982](https://github.com/stepfunc/dnp3/issues/982). They are experiments, not supported examples,
and they aren't part of the workspace or CI.

| Directory | Board | Runtime and transport |
|---|---|---|
| `g0b1re-outstation` | NUCLEO-G0B1RE (Cortex-M0+, `thumbv6m-none-eabi`) | Bare metal loop, serial on USART2 at 115200 baud |
| `h723zg-embassy` | NUCLEO-H723ZG (Cortex-M7, `thumbv7em-none-eabihf`) | Embassy, TCP on port 20000, address by DHCP |

Both run outstation 1024 for master 1, and report changes in unsolicited responses once the master
enables them. The G0B1RE has one analog input that changes every second; the H723ZG's points are on
the board, below. Both record their peak heap in a
`HEAP_PEAK` static and fill unused RAM with a pattern at boot, so the simulations can measure peak
heap and stack.

## Building

The Cortex-M0+ build needs a patched copy of `dnp3-core`, because `tracing` and the master's `Arc`
need compare-and-swap atomics, which `thumbv6m` lacks:

```
cd embedded/g0b1re-outstation
./prepare-core.sh
cargo build --release
```

The Cortex-M7 build uses `dnp3-core` unchanged:

```
cd embedded/h723zg-embassy
cargo build --release
```

It takes its address by DHCP, sending the hostname `nucleo-h723zg`, with a MAC derived from the
chip's unique ID and a network stack seeded from the hardware RNG. It prints its MAC and address on
the ST-LINK's virtual COM port at 115200 baud, and answers ping. Its points:

| Point | Board |
|---|---|
| Binary input 0 | Blue user button B1, reported as soon as it changes |
| Analog input 0 | The chip's temperature in tenths of a degree Celsius (290 is 29.0 degrees), from ADC3, reported past a 0.5 degree dead-band |
| Analog inputs 1 and 2 | Peak heap and stack use in bytes, reported as they grow, so a master can read them over the network |
| Binary outputs 1 to 3 | User LEDs LD1 (green), LD2 (yellow) and LD3 (red), which latch on and off |

Build it with `--no-default-features`, which turns off the `board` feature, for the simulation. It
then uses 192.168.100.2, a fixed MAC, a fixed seed and a fixed temperature of 25 degrees: there's no
DHCP server, Renode's RNG model lacks the conditioning reset the H723's RNG has, and Renode ignores
ADC3's clock select. The simulated board has the button and LEDs.

## Simulating

Install [Renode](https://renode.io) (the portable release needs no root) and build the example
master from the repository root with `cargo build -p example-master`. Build the H723ZG firmware with
`cargo build --release --no-default-features`. Then, from each directory:

```
RENODE=/path/to/renode sim/session.sh             # g0b1re-outstation
RENODE=/path/to/renode unshare -rn sim/session.sh # h723zg-embassy
```

The H723ZG simulation runs in a user and network namespace, where it can create the TAP interface
for the simulated Ethernet without root. Each prints the master's result for every command, then
the firmware's peak heap and stack. Logs go to `target/sim`.

`sim/nucleo_g0b1re.repl` adapts Renode's STM32G0 platform to the G0B1RE's memory and the firmware's
16 MHz clock. `sim/nucleo_h723zg.repl` uses Renode's NUCLEO-H753ZI board, which has the same
Ethernet MAC and PHY, and sets TIM12, which Embassy's time driver uses, to the 64 MHz clock Embassy
expects.

## On hardware

The H723ZG build runs on a NUCLEO-H723ZG: flash it with `probe-rs download --chip STM32H723ZGTx`
and reset the board. Its peak heap and stack there matched the simulation. The G0B1RE build talks
over the ST-LINK's virtual COM port, and hasn't been run on hardware yet.
