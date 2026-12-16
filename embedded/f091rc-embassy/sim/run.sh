#!/bin/sh
# Runs the firmware in Renode with USART2 on the pseudo-terminal target/sim/uart, runs the command
# given (a shell if none), then stops Renode. For example:
#
#   RENODE=/path/to/renode sim/run.sh python3 ../tools/link_status.py target/sim/uart
#
# Build the firmware (cargo build --release) first; CARGO_TARGET_DIR, if set, is where it was built.
set -e
cd "$(dirname "$0")/.."
HERE=$(pwd); OUT=$HERE/target/sim
ELF=${CARGO_TARGET_DIR:-$HERE/target}/thumbv6m-none-eabi/release/f091rc-embassy
mkdir -p "$OUT"; rm -f "$OUT/uart"
cat > "$OUT/run.resc" <<RESC
mach create "f091rc"
machine LoadPlatformDescription @$HERE/sim/nucleo_f091rc.repl
emulation CreateUartPtyTerminal "term" "$OUT/uart" true
connector Connect sysbus.usart2 term
sysbus LoadELF @$ELF
start
RESC
"${RENODE:?set RENODE to the renode executable}" --disable-gui -e "include @$OUT/run.resc" > "$OUT/renode.log" 2>&1 &
RENODE_PID=$!
trap 'kill $RENODE_PID; wait $RENODE_PID' EXIT
while [ ! -e "$OUT/uart" ]; do sleep 0.5; done
echo "USART2 is on $OUT/uart"
[ $# -gt 0 ] || set -- "${SHELL:-sh}"
"$@"
