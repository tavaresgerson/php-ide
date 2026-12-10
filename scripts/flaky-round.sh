#!/usr/bin/env bash
# Looks for flaky interface tests (step 32.6 of the stabilization): the
# phpide-ui test binaries, plain and with the experimental features, run
# COPIES at a time, ROUNDS times, and the tests that failed in any run are
# listed. Running copies side by side loads the machine on purpose: that is
# when a test that leans on timing breaks.
#
#   scripts/flaky-round.sh [copies] [rounds]      (defaults: 4 and 3)
#
# The database tests run only with the servers' URLs set
# (scripts/db-test-servers.sh); two copies would share their tables, so
# leave the URLs unset here. Logs go to target/flaky/; the failures, with
# how many runs each failed, to target/flaky/failures.txt. Exits with 1
# when a test failed. In GitHub Actions each failure is also an annotation.
set -euo pipefail

copies="${1:-4}"
rounds="${2:-3}"
out=target/flaky
rm -rf "$out"
mkdir -p "$out"

# The test executables cargo builds, plain and experimental.
binaries=()
for features in "" experimental; do
  args=(test -p phpide-ui --locked --no-run --message-format=json)
  if [ -n "$features" ]; then
    args+=(--features "$features")
  fi
  while IFS= read -r exe; do
    binaries+=("$exe")
  done < <(cargo "${args[@]}" | python3 -c '
import json, sys
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    if message.get("reason") == "compiler-artifact" and message.get("executable") \
            and message.get("profile", {}).get("test"):
        print(message["executable"])
')
done
if [ "${#binaries[@]}" -eq 0 ]; then
  echo "no test binaries were built" >&2
  exit 2
fi

runs=0
for round in $(seq "$rounds"); do
  for index in "${!binaries[@]}"; do
    binary="${binaries[$index]}"
    for copy in $(seq "$copies"); do
      log="$out/round$round-binary$index-copy$copy.log"
      (
        status=0
        "$binary" >"$log" 2>&1 || status=$?
        echo "$status" >"$log.status"
      ) &
      runs=$((runs + 1))
    done
    wait
  done
  echo "round $round of $rounds done"
done

# A failed test prints "test <name> ... FAILED"; a binary that died (a
# signal, an abort) prints no such line but exits with a status.
grep -h -E '^test .* \.\.\. FAILED$' "$out"/*.log \
  | sed -E 's/^test (.*) \.\.\. FAILED$/\1/' \
  | sort | uniq -c | sort -rn >"$out/failures.txt" || true
for status in "$out"/*.status; do
  log="${status%.status}"
  if [ "$(cat "$status")" != 0 ] && ! grep -q -E '^test .* \.\.\. FAILED$' "$log"; then
    echo "      1 (the binary died: $(basename "$log"))" >>"$out/failures.txt"
  fi
done

if [ ! -s "$out/failures.txt" ]; then
  echo "no flaky test in $runs runs"
  exit 0
fi
echo "failures in $runs runs:"
cat "$out/failures.txt"
if [ -n "${GITHUB_ACTIONS:-}" ]; then
  for status in "$out"/*.status; do
    if [ "$(cat "$status")" != 0 ]; then
      bash scripts/ci-test-failures.sh "${status%.status}"
    fi
  done
  {
    echo "### Flaky tests ($runs runs)"
    echo
    echo '```'
    cat "$out/failures.txt"
    echo '```'
  } >>"$GITHUB_STEP_SUMMARY"
fi
exit 1
