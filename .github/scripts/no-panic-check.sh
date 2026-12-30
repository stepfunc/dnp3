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

# link the library's tests with the features in $1, and check that the binary holds exactly the
# harnesses in $2. A diff means it doesn't; pipefail fails on cargo or sort too
check() {
  cargo test -p dnp3-core --features "$1" --lib --release \
    -- --list --format terse no_panic_check:: |
    LC_ALL=C sort |
    diff -u <(printf '%s\n' "$2" | LC_ALL=C sort) -
}

# as dnp3 ships it
harnesses='no_panic_check::control::control_echo_with_unknown_input: test
no_panic_check::encode::encoders_with_unknown_input: test
no_panic_check::parsers::parsers_with_unknown_input: test
no_panic_check::queue::queue_with_unknown_input: test
no_panic_check::respond::responses_with_unknown_input: test
no_panic_check::rfc3339::rfc3339_with_unknown_input: test'
check std,tracing "$harnesses"

# without logging, which the check can't see into, the sessions of both roles too
check std "$harnesses
no_panic_check::master_session::master_sessions_with_unknown_input: test
no_panic_check::session::outstation_sessions_with_unknown_input: test"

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
