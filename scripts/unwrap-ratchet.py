#!/usr/bin/env python3
"""Counts `.unwrap()` and `.expect(` outside the tests, per crate (step 32.1
of the stabilization): each is a panic waiting for an input nobody
thought of. The CI runs `--check`, which fails when a crate's count goes
up, and also when it goes down without the baseline following it — the
baseline only goes down.

    python3 scripts/unwrap-ratchet.py            # the counts
    python3 scripts/unwrap-ratchet.py --check    # against the baseline (CI)
    python3 scripts/unwrap-ratchet.py --update   # write the baseline

Test code is left out: modules declared under `#[cfg(test)]` (inline, or
in their own files) and the `tests/`, `benches/` and `examples/` folders.
An invariant that really holds stays as `.expect("why")`: it counts, and
the count says how many of those there are.
"""

import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rust_source  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
BASELINE = ROOT / "scripts" / "unwrap-baseline.txt"
PANICS = re.compile(r"\.unwrap\(\)|\.expect\(")


def count_crate(src):
    files = sorted(src.rglob("*.rs"))
    tests = rust_source.test_files(files)
    counts = 0
    for path in files:
        if rust_source.is_test_file(path, tests):
            continue
        code = rust_source.strip_literals(path.read_text(encoding="utf-8"))
        counts += len(PANICS.findall(rust_source.production_code(code)))
    return counts


def counts():
    result = {}
    for crate in sorted((ROOT / "crates").iterdir()):
        src = crate / "src"
        if src.is_dir():
            result[crate.name] = count_crate(src)
    return result


def read_baseline():
    if not BASELINE.exists():
        return {}
    baseline = {}
    for line in BASELINE.read_text().splitlines():
        if line.strip() and not line.startswith("#"):
            name, count = line.split()
            baseline[name] = int(count)
    return baseline


def main():
    now = counts()
    if "--update" in sys.argv:
        lines = ["# .unwrap() and .expect( outside the tests, per crate (scripts/unwrap-ratchet.py)."]
        lines += [f"{name} {count}" for name, count in now.items()]
        BASELINE.write_text("\n".join(lines) + "\n")
        print(f"baseline written: {sum(now.values())} in {len(now)} crates")
        return 0
    baseline = read_baseline()
    if "--check" not in sys.argv:
        for name, count in now.items():
            print(f"{name:20} {count:5}  (baseline {baseline.get(name, '-')})")
        print(f"{'total':20} {sum(now.values()):5}")
        return 0
    failed = False
    for name, count in now.items():
        before = baseline.get(name, 0)
        if count > before:
            print(f"{name}: {count} .unwrap()/.expect( outside the tests, {count - before} more "
                  f"than the baseline: handle the error, or say why it cannot happen "
                  f"with .expect(\"…\") and raise the baseline in the same change")
            failed = True
        elif count < before:
            print(f"{name}: {before - count} fewer than the baseline — good; run "
                  f"`python3 scripts/unwrap-ratchet.py --update` so they stay out")
            failed = True
    if not failed:
        print(f"unwrap ratchet: {sum(now.values())} in {len(now)} crates, as in the baseline")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
