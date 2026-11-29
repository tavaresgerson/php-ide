#!/usr/bin/env bash
# Prints the version of a build, which the CI exports as PHPIDE_VERSION
# (compiled into the binary; used by the packaging scripts):
#   - a release tag's own version: v1.2.3 → 1.2.3 (GITHUB_REF_TYPE=tag, or
#     HEAD exactly at a v* tag);
#   - otherwise the last v* tag plus the commits since it:
#     1.2.3+git4.gabc1234 (dpkg sorts it after 1.2.3 and before 1.2.4);
#   - with no v* tag reachable: the crate's version plus the commit.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"

if [ "${GITHUB_REF_TYPE:-}" = tag ] && [[ "${GITHUB_REF_NAME:-}" == v[0-9]* ]]; then
  echo "${GITHUB_REF_NAME#v}"
  exit 0
fi

if described="$(git -C "$ROOT" describe --tags --match 'v[0-9]*' --abbrev=7 2>/dev/null)"; then
  if [[ "$described" =~ ^v(.+)-([0-9]+)-(g[0-9a-f]+)$ ]]; then
    echo "${BASH_REMATCH[1]}+git${BASH_REMATCH[2]}.${BASH_REMATCH[3]}"
  else
    echo "${described#v}"
  fi
  exit 0
fi

crate="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/crates/phpide-ui/Cargo.toml" | head -n1)"
if commit="$(git -C "$ROOT" rev-parse --short=7 HEAD 2>/dev/null)"; then
  echo "${crate}+git.g${commit}"
else
  echo "$crate"
fi
