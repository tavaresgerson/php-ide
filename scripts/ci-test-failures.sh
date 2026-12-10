#!/usr/bin/env bash
# Turns the failed tests in a `cargo test` log into GitHub annotations: the
# run's page and the API show them without opening the log (which needs a
# sign-in). Usage: ci-test-failures.sh <log>
set -euo pipefail

log="${1:?usage: ci-test-failures.sh <cargo test log>}"

# The CI asks cargo for colors (CARGO_TERM_COLOR): without them, the
# "error:" lines can be matched.
clean=$(mktemp)
trap 'rm -f "$clean"' EXIT
sed 's/\x1b\[[0-9;]*[A-Za-z]//g' "$log" > "$clean"

# Each failure's output runs from "---- <test> stdout ----" to the next one
# or to the "failures:" list. The annotation takes the panic (its line and
# the 25 after it) or, without one, the last 25 lines: the test's own log
# lines come before the panic and would hide it. With `--nocapture` there
# are no such blocks: a "thread '<test>' panicked at" line starts one.
failures=$(awk '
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
' "$clean")
if [ -n "$failures" ]; then
  printf '%s\n' "$failures"
fi

# Build errors and the crates whose tests failed.
grep -E '^error(\[E[0-9]+\])?: ' "$clean" | head -n 20 | sed 's/%/%25/g; s/^/::error::/' || true

# A test binary that died (a signal, an abort, a full disk) leaves no
# failure blocks: the end of the log says which tests were running and how
# the process ended.
if [ -z "$failures" ]; then
  tail_text=$(tail -n 40 "$clean" | sed 's/%/%25/g; s/\r/%0D/g' | awk '{ printf "%s%s", (NR > 1 ? "%0A" : ""), $0 }')
  printf '::error title=End of the test log::%s\n' "$tail_text"
fi
