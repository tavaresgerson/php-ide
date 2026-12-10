#!/usr/bin/env bash
# The corpus of real projects (step 32.4 of the stabilization): each project
# is cloned at a fixed tag (shallow, kept in a cache) and the IDE runs on it
# without a screen, in release (crates/phpide-ui/src/corpus.rs): open it,
# wait for PHPantom's index, complete, go to a definition, find usages,
# preview a rename, open the largest file and page through it. The MEASURE
# lines say how long each step took, the memory of the IDE and of the
# server, and the frame times. A project fails on a panic, an error in the
# IDE's log, a step that finds nothing, or a budget exceeded.
#
#   scripts/corpus.sh [name…]     (default: every project)
#
# PHPIDE_CORPUS_CACHE is where the clones are kept (~/.cache/phpide-corpus).
# PHPantom must be there (scripts/fetch-phpantom.sh). Exits with 1 when a
# project failed; in GitHub Actions the measures go to the run's summary.
set -euo pipefail

# name | repository | tag | the file the steps run in | budgets (ready in
# seconds, memory of the IDE and of the server in MB, 95th percentile
# frame in ms)
PROJECTS=(
  "laravel|https://github.com/laravel/framework.git|v13.46.0|src/Illuminate/Foundation/Application.php|ready=240 ide=1500 server=3000 frame=16.6"
  "symfony|https://github.com/symfony/symfony.git|v8.2.1|src/Symfony/Component/HttpKernel/Kernel.php|ready=420 ide=2000 server=5000 frame=16.6"
  "wordpress|https://github.com/WordPress/WordPress.git|7.2|wp-includes/class-wp-query.php|ready=240 ide=1500 server=3000 frame=16.6"
  "magento|https://github.com/magento/magento2.git|2.4.9|app/code/Magento/Catalog/Model/Product.php|ready=1200 ide=3000 server=10000 frame=16.6"
)

cache="${PHPIDE_CORPUS_CACHE:-$HOME/.cache/phpide-corpus}"
mkdir -p "$cache" target/corpus
wanted=" $* "

cargo test --release -p phpide-ui --locked --no-run >/dev/null 2>&1 \
  || cargo test --release -p phpide-ui --locked --no-run

failed=()
for entry in "${PROJECTS[@]}"; do
  IFS='|' read -r name repo tag probe budgets <<<"$entry"
  if [ "$wanted" != "  " ] && [[ "$wanted" != *" $name "* ]]; then
    continue
  fi
  dir="$cache/$name-$tag"
  if [ ! -d "$dir/.git" ]; then
    rm -rf "$dir"
    git -c advice.detachedHead=false clone --quiet --depth 1 --branch "$tag" "$repo" "$dir"
  fi
  # Every run starts from the clone as it was (the IDE keeps its own
  # files in .phpide/).
  git -C "$dir" checkout --quiet -- .
  git -C "$dir" clean -fdxq
  log="target/corpus/$name.log"
  echo "== $name ($tag)"
  status=0
  PHPIDE_CORPUS_ROOT="$dir" PHPIDE_CORPUS_PROBE="$probe" PHPIDE_CORPUS_BUDGETS="$budgets" \
    cargo test --release -p phpide-ui --locked -- --ignored --nocapture --exact corpus::corpus_project \
    >"$log" 2>&1 || status=$?
  grep -E '^MEASURE' "$log" || true
  if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
    {
      echo "### Corpus: $name ($tag)"
      echo
      echo '```'
      grep -E '^MEASURE' "$log" || true
      echo '```'
    } >>"$GITHUB_STEP_SUMMARY"
  fi
  # The numbers as a notice too: the run's page shows them to anyone.
  if [ -n "${GITHUB_ACTIONS:-}" ]; then
    measures=$(grep -E '^MEASURE' "$log" | sed 's/%/%25/g' \
      | awk '{ printf "%s%s", (NR > 1 ? "%0A" : ""), $0 }' || true)
    if [ -n "$measures" ]; then
      echo "::notice title=Corpus $name $tag::$measures"
    fi
  fi
  if [ "$status" != 0 ]; then
    failed+=("$name")
    echo "$name FAILED (log: $log)"
    if [ -n "${GITHUB_ACTIONS:-}" ]; then
      bash scripts/ci-test-failures.sh "$log"
    else
      grep -E -A12 'panicked at' "$log" | head -40 || true
    fi
  fi
done

if [ "${#failed[@]}" -gt 0 ]; then
  echo "corpus failed: ${failed[*]}"
  exit 1
fi
