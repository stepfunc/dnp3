#!/bin/sh
# Copies ../../dnp3-core to build/dnp3-core with the two changes thumbv6m needs, neither of which
# dnp3-core offers yet: tracing replaced by the no-op crate in tracing-shim, since tracing-core
# needs compare-and-swap atomics, and Rc in place of the master's Arc, for the same reason.
set -e
cd "$(dirname "$0")"
rm -rf build/dnp3-core
mkdir -p build
cp -r ../../dnp3-core build/dnp3-core
rm -rf build/dnp3-core/codegen
cd build/dnp3-core
# leave the dnp3 workspace: no inherited fields or lints, tracing from the shim
sed -i \
    -e 's|^tracing = .*|tracing = { path = "../../tracing-shim" }|' \
    -e 's|^rust-version.workspace = true|rust-version = "1.100"|' \
    -e 's|^edition.workspace = true|edition = "2021"|' \
    -e '/^\(license-file\|homepage\|repository\|keywords\|categories\).workspace = true/d' \
    -e '/^\[lints\]$/,/^workspace = true$/d' \
    Cargo.toml
printf '\n[lints.rust]\nunexpected_cfgs = { level = "warn", check-cfg = ["cfg(dnp3_no_panic)"] }\n' >> Cargo.toml
sed -i 's|use alloc::sync::Arc;|use alloc::rc::Rc as Arc;|' src/master/request.rs
grep -q 'Rc as Arc' src/master/request.rs
echo "prepared build/dnp3-core"
