#!/bin/sh
# Runs the firmware in Renode with its Ethernet on a TAP interface at 192.168.100.1 and USART3 on
# target/sim/uart, waits until the outstation listens on 192.168.100.2:20000, runs the command given
# (a shell if none), then stops Renode. Run it in a user and network namespace, which can create the
# TAP interface without root; only processes inside it reach the simulated board. For example:
#
#   RENODE=/path/to/renode unshare -rn sim/run.sh python3 ../tools/link_status.py 192.168.100.2:20000
#
# Build the firmware for the simulation (cargo build --release --no-default-features) first;
# CARGO_TARGET_DIR, if set, is where it was built.
set -e
cd "$(dirname "$0")/.."
HERE=$(pwd); OUT=$HERE/target/sim
ELF=${CARGO_TARGET_DIR:-$HERE/target}/thumbv7em-none-eabihf/release/h723zg-embassy
ip link set lo up
ip tuntap add dev renode-tap0 mode tap
ip addr add 192.168.100.1/24 dev renode-tap0
ip link set renode-tap0 up
mkdir -p "$OUT"; rm -f "$OUT/uart"
cat > "$OUT/run.resc" <<RESC
mach create "h723zg"
machine LoadPlatformDescription @$HERE/sim/nucleo_h723zg.repl
emulation CreateUartPtyTerminal "term" "$OUT/uart" true
connector Connect sysbus.usart3 term
emulation CreateTap "renode-tap0" "tap"
emulation CreateSwitch "switch"
connector Connect sysbus.ethernet switch
connector Connect host.tap switch
sysbus LoadELF @$ELF
start
RESC
"${RENODE:?set RENODE to the renode executable}" --disable-gui -e "include @$OUT/run.resc" > "$OUT/renode.log" 2>&1 &
RENODE_PID=$!
trap 'kill $RENODE_PID; wait $RENODE_PID' EXIT
while [ ! -e "$OUT/uart" ]; do sleep 0.5; done
cat "$OUT/uart" > "$OUT/console.log" &
until grep -q listening "$OUT/console.log" 2>/dev/null; do sleep 0.5; done
cat "$OUT/console.log"
[ $# -gt 0 ] || set -- "${SHELL:-sh}"
"$@"
