#!/usr/bin/env bash
# Turns the failed tests in a `cargo test` log into GitHub annotations: the
# run's page and the API show them without opening the log (which needs a
# sign-in). Usage: ci-test-failures.sh <log>
set -euo pipefail

log="${1:?usage: ci-test-failures.sh <cargo test log>}"

# Each failure's output: "---- <test> stdout ----" up to the next one or the
# "failures:" list. The first 20 lines go into the annotation.
awk '
function esc_data(s) { gsub(/%/, "%25", s); gsub(/\r/, "%0D", s); return s }
function esc_prop(s) { s = esc_data(s); gsub(/:/, "%3A", s); gsub(/,/, "%2C", s); return s }
function flush() {
  if (name != "") printf "::error title=%s::%s\n", esc_prop(name), body
  name = ""; body = ""; n = 0
}
/^---- .* (stdout|stderr) ----$/ { flush(); name = $2; next }
/^failures:$/ { flush(); next }
name != "" && n < 20 { body = body (n ? "%0A" : "") esc_data($0); n++ }
END { flush() }
' "$log"

# Build errors and the crates whose tests failed.
grep -E '^error(\[E[0-9]+\])?: ' "$log" | head -n 20 | sed 's/%/%25/g; s/^/::error::/' || true
