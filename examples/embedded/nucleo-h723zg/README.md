# NUCLEO-H723ZG outstation

A `dnp3-core` outstation on a NUCLEO-H723ZG (Cortex-M7, `thumbv7em-none-eabihf`) with
[Embassy](https://embassy.dev), on TCP. See [the overview](../README.md) for what both board
examples share.

It listens on port 20000 over the on-board Ethernet, one master at a time, as outstation 1024 for
master 1. It takes its address by DHCP, sending the hostname `nucleo-h723zg`, with a MAC derived
from the chip's unique ID and a network stack seeded from the hardware RNG, and answers ping. It
prints its address on USART3, the ST-LINK's virtual COM port, at 115200 8N1, each time it starts
listening for a master.

| Point | Source | Class |
|---|---|---|
| Binary input 0 | user button B1 (PC13), 1 while pressed | 1 |
| Binary outputs 0 to 2 | user LEDs LD1 (green), LD2 (yellow) and LD3 (red), latched on and off by CROB | 1 |

The outstation uses the default 2048-byte buffers and 100 events per class, in a 192 KB heap above
the statics in the 320 KB AXI SRAM, with the stack above it (see [Memory](../README.md#memory)).

It has no temperature point yet: embassy-stm32 0.6 reads the H72x/H73x die temperature sensor on
the wrong ADC3 channel (18, which is VREFINT on these chips). Embassy's main branch has the fix; once
a release includes it, the temperature goes in as analog input 0, as on the F091RC.

## Building and flashing

```
cd examples/embedded/nucleo-h723zg
cargo run --release
```

builds the firmware, flashes it with `probe-rs run` and starts it; Ctrl-C detaches, and the board
keeps running. Watch the virtual COM port for the address, then point a master at it on port 20000,
or check the link with `python3 ../tools/link_status.py <address>:20000`.
