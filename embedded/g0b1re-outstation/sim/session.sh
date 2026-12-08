#!/bin/sh
# Runs the firmware in Renode with USART2 on a pseudo-terminal, drives it with the dnp3 example
# master over serial, then prints its peak heap and stack. Set RENODE to the renode executable;
# build the firmware (cargo build --release) and the master (cargo build -p example-master) first.
set -e
cd "$(dirname "$0")/.."
HERE=$(pwd); REPO=$(cd ../.. && pwd); OUT=$HERE/target/sim
ELF=$HERE/target/thumbv6m-none-eabi/release/m0-outstation
NM=$(find "$(rustc --print sysroot)" -name llvm-nm | head -1)
HEAP_PEAK=0x$("$NM" "$ELF" | awk '$3=="HEAP_PEAK"{print $1}')
mkdir -p "$OUT"; rm -f "$OUT/uart"
cat > "$OUT/run.resc" <<RESC
mach create "g0b1re"
machine LoadPlatformDescription @$HERE/sim/nucleo_g0b1re.repl
emulation CreateUartPtyTerminal "term" "$OUT/uart" true
connector Connect sysbus.usart2 term
sysbus LoadELF @$ELF
start
RESC
"${RENODE:?set RENODE to the renode executable}" --disable-gui -P 31234 -e "include @$OUT/run.resc" > "$OUT/renode.log" 2>&1 &
while [ ! -e "$OUT/uart" ]; do sleep 0.5; done
sh ../tools/master_commands.sh | "$REPO/target/debug/example-master" --log-level info serial -p "$OUT/uart" -b 115200 > "$OUT/master.log" 2>&1 || true
sed 's/\x1b\[[0-9;]*m//g' "$OUT/master.log" | grep -E '^[a-z]{2,4}: '
python3 ../tools/read_mem.py 31234 "$HEAP_PEAK" 0x2001C000 0x20024000
