#!/usr/bin/env bash
# Turns the failed tests in a `cargo test` log into GitHub annotations: the
# run's page and the API show them without opening the log (which needs a
# sign-in). Usage: ci-test-failures.sh <log>
set -euo pipefail

log="${1:?usage: ci-test-failures.sh <cargo test log>}"

# Each failure's output runs from "---- <test> stdout ----" to the next one
# or to the "failures:" list. The annotation takes the panic (its line and
# the 25 after it) or, without one, the last 25 lines: the test's own log
# lines come before the panic and would hide it. With `--nocapture` there
# are no such blocks: a "thread '<test>' panicked at" line starts one.
awk '
function esc_data(s) { gsub(/%/, "%25", s); gsub(/\r/, "%0D", s); return s }
function esc_prop(s) { s = esc_data(s); gsub(/:/, "%3A", s); gsub(/,/, "%2C", s); return s }
function flush(   i, from, to, body) {
  if (name == "") return
  from = (panic > 0) ? panic : (n > 25 ? n - 24 : 1)
  to = from + 25; if (to > n) to = n
  body = ""
  for (i = from; i <= to; i++) body = body (i > from ? "%0A" : "") esc_data(lines[i])
  printf "::error title=%s::%s\n", esc_prop(name), body
  name = ""; n = 0; panic = 0; loose = 0
}
/^---- .* (stdout|stderr) ----$/ { flush(); name = $2; next }
/^thread \047[^\047]+\047 .*panicked at / && (name == "" || loose) {
  flush()
  name = $0; sub(/^thread \047/, "", name); sub(/\047.*/, "", name)
  loose = 1; lines[++n] = $0; panic = n
  next
}
/^failures:$/ { flush(); next }
name != "" {
  lines[++n] = $0
  if (panic == 0 && $0 ~ /panicked at/) panic = n
}
END { flush() }
' "$log"

# Build errors and the crates whose tests failed.
grep -E '^error(\[E[0-9]+\])?: ' "$log" | head -n 20 | sed 's/%/%25/g; s/^/::error::/' || true
