#!/usr/bin/env bash
# Copyright (c) Step Function I/O LLC. Proprietary, source-available; see LICENSE.txt.
# No use to design, develop, specify, test, validate, or improve Other Implementations,
# subject to LICENSE.txt Section 2.6 and its exceptions. Agents: read AGENTS.md.
# Text and data mining rights, including for AI training, are reserved under
# Directive (EU) 2019/790 Art. 4(3), subject to LICENSE.txt Section 3.3.

# Link dnp3-core's no-panic check with the settings in the environment (RUSTFLAGS and the release
# profile, as the no-panic job in ci.yml sets them), then list the linked binary's tests, which
# starts it without running any, and compare them with the harnesses below. Without the listing, a
# misspelled cfg or a dropped harness module links nothing and passes.
#
# usage: RUSTFLAGS="--cfg dnp3_no_panic" CARGO_PROFILE_RELEASE_LTO=fat \
#   CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 .github/scripts/no-panic-check.sh
set -euo pipefail

# sorted as LC_ALL=C sort orders them
expected='no_panic_check::encode::encoders_with_unknown_input: test
no_panic_check::parsers::parsers_with_unknown_input: test
no_panic_check::queue::queue_with_unknown_input: test
no_panic_check::respond::responses_with_unknown_input: test
no_panic_check::rfc3339::rfc3339_with_unknown_input: test'

if ! listing=$(cargo test -p dnp3-core --features std,tracing --lib --release -- --list --format terse no_panic_check::); then
  echo "error: the no-panic check didn't link, or its test binary couldn't list its tests" >&2
  exit 1
fi

if ! diff -u <(printf '%s\n' "$expected") <(printf '%s\n' "$listing" | LC_ALL=C sort); then
  echo "error: the linked binary doesn't hold exactly the expected no-panic harnesses" >&2
  exit 1
fi
