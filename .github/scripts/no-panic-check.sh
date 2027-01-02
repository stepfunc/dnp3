#!/usr/bin/env bash
# Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
# No use to design, develop, specify, test, validate, or improve Other Implementations,
# subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
# Text and data mining rights, including for AI training, are reserved under
# Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

# Link dnp3-core's no-panic check with the settings in the environment (RUSTFLAGS and the release
# profile, as the no-panic job in ci.yml sets them), then list the linked binary's tests, which
# starts it without running any, and compare them with the harnesses below. Without the listing, a
# misspelled cfg or a dropped harness module links nothing and passes. Then link the canary
# (dnp3-core/tests/no_panic_canary.rs) the same way, which must fail on its known panic: if it
# links, the check no longer detects panics and the harnesses' clean link proves nothing.
#
# usage: RUSTFLAGS="--cfg dnp3_no_panic" CARGO_PROFILE_RELEASE_LTO=fat \
#   CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 .github/scripts/no-panic-check.sh
set -euo pipefail

# link a test binary of the crate with the arguments after the first, and check that it holds
# exactly the harnesses in $1. A diff means it doesn't; pipefail fails on cargo or sort too
check() {
  local harnesses=$1
  shift
  cargo test -p dnp3-core --release "$@" -- --list --format terse |
    LC_ALL=C sort |
    diff -u <(printf '%s\n' "$harnesses" | LC_ALL=C sort) -
}

# as dnp3 ships it
harnesses='no_panic_check::control::control_echo_with_unknown_input: test
no_panic_check::encode::encoders_with_unknown_input: test
no_panic_check::parsers::parsers_with_unknown_input: test
no_panic_check::queue::queue_with_unknown_input: test
no_panic_check::respond::responses_with_unknown_input: test
no_panic_check::rfc3339::rfc3339_with_unknown_input: test'
check "$harnesses" --lib --features std,tracing no_panic_check::

# without logging, which the check can't see into, what a master makes of the responses to its
# requests too
check "$harnesses
no_panic_check::responses::responses_to_the_master_with_unknown_input: test" --lib --features std no_panic_check::

# a master's sessions: all but the async `handle` with every default feature, then all of it with
# plain callbacks. File transfer allocates in `handle`, so that build leaves it out
session='no_panic_master_sessions_with_unknown_input: test'
check "$session" --test no_panic_master
check "$session" --test no_panic_master --no-default-features --features master,blocking,device-attributes

# an outstation's sessions: all but the async `handle` with every default feature, then all of it
# with plain callbacks. Storing a device attribute that a master wrote allocates, so with them the
# harness's application refuses every one: that checks all but the storing
session='no_panic_outstation_sessions_with_unknown_input: test'
check "$session" --test no_panic_outstation
plain=(--test no_panic_outstation --no-default-features --features)
check "$session" "${plain[@]}" outstation,blocking,double-bit-inputs,file-transfer,frozen-counters
check "$session" "${plain[@]}" outstation,blocking,double-bit-inputs,file-transfer,frozen-counters,device-attributes

# the canary must fail to link, and on its own panic rather than for some other reason
log=$(mktemp)
if cargo test -p dnp3-core --features std,tracing --release --test no_panic_canary --no-run \
  >"$log" 2>&1; then
  echo "the no-panic canary linked, so the check no longer detects panics" >&2
  exit 1
fi
if ! grep -q 'detected panic in function `canary`' "$log"; then
  cat "$log" >&2
  echo "the no-panic canary failed to link for a reason other than its panic" >&2
  exit 1
fi
