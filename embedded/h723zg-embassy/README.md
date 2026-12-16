# NUCLEO-H723ZG outstation

A `dnp3-core` outstation on a NUCLEO-H723ZG (Cortex-M7, `thumbv7em-none-eabihf`) with
[Embassy](https://embassy.dev), on TCP. See [the overview](../README.md) for what both board
examples share.

It listens on port 20000 over the on-board Ethernet, one master at a time, as outstation 1024 for
master 1. It takes its address by DHCP, sending the hostname `nucleo-h723zg`, with a MAC derived
from the chip's unique ID and a network stack seeded from the hardware RNG, and answers ping. Status
lines, including its MAC, address and each session's end, go to USART3, the ST-LINK's virtual COM
port, at 115200 8N1.

| Point | Source | Class |
|---|---|---|
| Binary input 0 | user button B1 (PC13), 1 while pressed | 1 |
| Binary outputs 0 to 2 | user LEDs LD1 (green), LD2 (yellow) and LD3 (red), latched on and off by CROB | 1 |
| Analog input 0 | die temperature, tenths of a degree C, from ADC3, 0.5 degree deadband | 2 |
| Analog input 1 | peak heap use, bytes | 3 |
| Analog input 2 | peak stack use, bytes | 3 |

The outstation uses the default 2048-byte buffers and 100 events per class, in a 192 KB heap.

embassy-stm32 0.6 reads the H72x/H73x temperature sensor on the wrong ADC3 channel, so the firmware
starts the conversion on channel 17 itself. Embassy's main branch has the fix, and the workaround
goes once a release includes it.

## Building and flashing

```
cd embedded/h723zg-embassy
cargo run --release
```

builds the firmware, flashes it with `probe-rs run` and starts it; Ctrl-C detaches, and the board
keeps running. Watch the virtual COM port for the address, then point a master at it on port 20000,
or check the link with `python3 ../tools/link_status.py <address>:20000`.

## In Renode

Build for the simulation with `cargo build --release --no-default-features`, which turns off the
`board` feature: the firmware then uses 192.168.100.2, a fixed MAC, a fixed seed and a fixed
temperature of 25 degrees, since there's no DHCP server, Renode's RNG model lacks the conditioning
reset the H723's RNG has, and Renode ignores ADC3's clock select. Then

```
RENODE=/path/to/renode unshare -rn sim/run.sh python3 ../tools/link_status.py 192.168.100.2:20000
```

runs the firmware with its Ethernet on a TAP interface at 192.168.100.1, waits until the outstation
listens, runs the command (a shell if there is none), then stops Renode. It runs in a user and
network namespace, which can create the TAP interface without root, so only processes inside it
reach the simulated board: run a master as the command, or from the shell. `sim/nucleo_h723zg.repl`
uses Renode's NUCLEO-H753ZI board, which has the same Ethernet MAC and PHY, and sets TIM12, which
Embassy's time driver uses, to the 64 MHz clock Embassy expects.
