#!/bin/sh
# Runs the firmware in Renode with USART2 on a pseudo-terminal, target/sim/uart, until Renode is
# stopped. Set RENODE to the renode executable and build the firmware (cargo build --release)
# first; CARGO_TARGET_DIR, if set, is where it was built.
set -e
cd "$(dirname "$0")/.."
HERE=$(pwd); OUT=$HERE/target/sim
ELF=${CARGO_TARGET_DIR:-$HERE/target}/thumbv6m-none-eabi/release/f091rc-outstation
mkdir -p "$OUT"; rm -f "$OUT/uart"
cat > "$OUT/run.resc" <<RESC
mach create "f091rc"
machine LoadPlatformDescription @$HERE/sim/nucleo_f091rc.repl
emulation CreateUartPtyTerminal "term" "$OUT/uart" true
connector Connect sysbus.usart2 term
sysbus LoadELF @$ELF
start
RESC
echo "USART2 is on $OUT/uart"
exec "${RENODE:?set RENODE to the renode executable}" --disable-gui -e "include @$OUT/run.resc"
