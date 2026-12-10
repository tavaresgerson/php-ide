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

ROOT = Path(__file__).resolve().parent.parent
BASELINE = ROOT / "scripts" / "unwrap-baseline.txt"
PANICS = re.compile(r"\.unwrap\(\)|\.expect\(")
TEST_MOD = re.compile(r"#\[cfg\(test\)\]\s*(?:pub(?:\([a-z]+\))?\s+)?mod\s+(\w+)\s*([;{])")


def strip_literals(text):
    """The text with strings, chars and comments blanked (same length)."""
    out = list(text)
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end < 0 else end
            for k in range(i, end):
                out[k] = " "
            i = end
        elif text.startswith("/*", i):
            end = text.find("*/", i + 2)
            end = n if end < 0 else end + 2
            for k in range(i, end):
                if out[k] != "\n":
                    out[k] = " "
            i = end
        elif c == "r" and re.match(r'r#*"', text[i:]) and (i == 0 or not text[i - 1].isalnum()):
            hashes = len(re.match(r"r(#*)\"", text[i:]).group(1))
            close = '"' + "#" * hashes
            end = text.find(close, i + 2 + hashes)
            end = n if end < 0 else end + len(close)
            for k in range(i, end):
                if out[k] != "\n":
                    out[k] = " "
            i = end
        elif c == '"':
            k = i + 1
            while k < n and text[k] != '"':
                k += 2 if text[k] == "\\" else 1
            for j in range(i, min(k + 1, n)):
                if out[j] != "\n":
                    out[j] = " "
            i = k + 1
        elif c == "'" and re.match(r"'(\\.|[^\\'])'", text[i:i + 4] if text[i + 1:i + 2] != "\\" else text[i:i + 12]):
            m = re.match(r"'(\\[^']*|[^\\'])'", text[i:])
            if m:
                for j in range(i, i + m.end()):
                    out[j] = " "
                i += m.end()
            else:
                i += 1
        else:
            i += 1
    return "".join(out)


def block_end(code, start):
    """The index after the `}` closing the block that opens at `start`."""
    depth = 0
    for i in range(start, len(code)):
        if code[i] == "{":
            depth += 1
        elif code[i] == "}":
            depth -= 1
            if depth == 0:
                return i + 1
    return len(code)


def child_dir(path):
    """Where the files of `path`'s child modules are."""
    if path.name in ("lib.rs", "main.rs", "mod.rs"):
        return path.parent
    return path.parent / path.stem


def count_crate(src):
    test_files = set()
    counts = 0
    files = sorted(src.rglob("*.rs"))
    # First the files that are test modules, declared `#[cfg(test)] mod x;`.
    for path in files:
        code = strip_literals(path.read_text(encoding="utf-8"))
        for m in TEST_MOD.finditer(code):
            if m.group(2) == ";":
                base = child_dir(path)
                for candidate in (base / f"{m.group(1)}.rs", base / m.group(1) / "mod.rs"):
                    test_files.add(candidate)
                test_files.add(base / m.group(1))
    for path in files:
        if path in test_files or any(parent in test_files for parent in path.parents):
            continue
        code = strip_literals(path.read_text(encoding="utf-8"))
        # Inline test modules out.
        kept, at = [], 0
        for m in TEST_MOD.finditer(code):
            if m.group(2) == "{":
                kept.append(code[at:m.start()])
                at = block_end(code, m.end() - 1)
        kept.append(code[at:])
        counts += sum(len(PANICS.findall(part)) for part in kept)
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
