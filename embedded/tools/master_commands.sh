#!/bin/sh
# The commands both simulations send the dnp3 example master, with time for each to finish
w() { sleep "$1"; }
echo enable; echo dlv; w 8
for c in rao rmo rco; do echo $c; w 2; done
echo cmd; w 3; echo evt; w 2; echo lts; w 2
echo rda; w 3; echo ral; w 2; echo wda; w 2
echo crt; w 3; echo lsr; w 4
echo x
