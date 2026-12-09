#!/bin/sh
# Runs the firmware in Renode with its Ethernet on a TAP interface at 192.168.100.1, drives it with
# the dnp3 example master over TCP, then prints its peak heap and stack. Run it in a user and network
# namespace, which can create the TAP interface without root:
#
#   RENODE=/path/to/renode unshare -rn sim/session.sh
#
# Build the firmware without DHCP (cargo build --release --no-default-features) and the master
# (cargo build -p example-master) first.
set -e
cd "$(dirname "$0")/.."
HERE=$(pwd); REPO=$(cd ../.. && pwd); OUT=$HERE/target/sim
ELF=$HERE/target/thumbv7em-none-eabihf/release/h7-outstation
NM=$(find "$(rustc --print sysroot)" -name llvm-nm | head -1)
HEAP_PEAK=0x$("$NM" "$ELF" | awk '$3=="HEAP_PEAK"{print $1}')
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
"${RENODE:?set RENODE to the renode executable}" --disable-gui -P 31235 -e "include @$OUT/run.resc" > "$OUT/renode.log" 2>&1 &
while [ ! -e "$OUT/uart" ]; do sleep 0.5; done
cat "$OUT/uart" > "$OUT/console.log" &
until grep -q listening "$OUT/console.log" 2>/dev/null; do sleep 0.5; done
sh ../tools/master_commands.sh | "$REPO/target/debug/example-master" --log-level info tcp-client -e 192.168.100.2:20000 > "$OUT/master.log" 2>&1 || true
sleep 2
sed 's/\x1b\[[0-9;]*m//g' "$OUT/master.log" | grep -E '^[a-z]{2,4}: '
cat "$OUT/console.log"
python3 ../tools/read_mem.py 31235 "$HEAP_PEAK" 0x24040000 0x24050000
