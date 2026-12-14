#!/usr/bin/env python3
"""Measures the code against the limits of docs/CODE-GUIDE.md (step 33.2 of
the stabilization) and keeps a ratchet on them (33.3):

    python3 scripts/code_limits.py            # what is over the limits
    python3 scripts/code_limits.py --check    # against the baseline (CI)
    python3 scripts/code_limits.py --update   # take in what got better

What is measured, in the crates' `src/` folders:

- `file-lines`: files over 500 lines of production code (test modules
  left out);
- `fn-lines`, `fn-args`: functions over 60 lines of code or 7 parameters,
  as Clippy counts them (`too_many_lines` with clippy.toml's threshold,
  `too_many_arguments`), also where an `#[allow]` hides them — Clippy runs
  with and without the `experimental` feature;
- `missing-docs`: public items of the library crates without `///`;
- `module-doc`: production modules that do not start with `//!`;
- `inline-tests`: test modules at the end of a production file instead of
  a file of their own;
- `pt-comments`: comment lines in Portuguese (tests included);
- `loose`: files at the root of `crates/phpide-ui/src` besides `main.rs`.

The baseline (scripts/code-limits-baseline.txt) lists every case of
today. `--check` fails when a case appears or one gets worse, and when one
got better without the baseline following it: the baseline only goes
down. `--update` writes what got better and refuses anything new or worse.
The exceptions — generated code and data tables — are listed, with the
reason, in the "Exceptions" section of docs/CODE-GUIDE.md.
"""

import json
import os
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rust_source  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
BASELINE = ROOT / "scripts" / "code-limits-baseline.txt"
GUIDE = ROOT / "docs" / "CODE-GUIDE.md"
FILE_LIMIT = 500
UI_SRC = Path("crates/phpide-ui/src")

# Metrics kept per function (a list of sizes per file and name: two
# functions can share a name in one file) and per file (one number).
PER_FUNCTION = ("fn-lines", "fn-args")
METRICS = ("file-lines", "fn-lines", "fn-args", "missing-docs", "module-doc",
           "inline-tests", "pt-comments", "loose")
CLIPPY_METRICS = ("fn-lines", "fn-args", "missing-docs")

# Words that only Portuguese uses (whole words, any case). English words
# that Portuguese shares ("a", "do", "e", "de", "no", "as") are left out on
# purpose; a word with a Portuguese accent counts on its own.
PORTUGUESE = re.compile(
    r"(?<![\w.])(?:"
    r"que|para|pra|uma|umas|um|ou|ao|aos|se|em|na|nas|nos|das|numa|pelo|pela|"
    r"pelos|pelas|quando|porque|isso|isto|aqui|onde|depois|ainda|cada|pode|"
    r"podem|deve|devem|fica|ficam|sem|mais|mas|como|esse|essa|este|esta|"
    r"enquanto|sempre|nunca|tudo|nada|outro|outra|mesmo|mesma|foi|ser|ter|"
    r"vem|vez|seu|sua|seus|suas|ele|ela|eles|elas|arquivo|arquivos|projeto|"
    r"janela|lista|linha|linhas|aba|abas|tela|busca|chave|valor|texto|nome|"
    r"caminho|pasta|erro|erros|teste|testes|modo|estado|dados|campo|tipo|fim"
    r")(?![\w])",
    re.IGNORECASE,
)
ACCENTED = re.compile(r"[áâãàéêíóôõúçÁÂÃÀÉÊÍÓÔÕÚÇ]")


def rel(path):
    return Path(path).resolve().relative_to(ROOT).as_posix()


def exceptions():
    """Paths exempt from the size limits, from the guide's "Exceptions"
    section: lines like "- `crates/x/src/y.rs` — why"."""
    if not GUIDE.exists():
        return set()
    text = GUIDE.read_text(encoding="utf-8")
    m = re.search(r"^## Exceptions\s*$(.*?)(?=^## |\Z)", text, flags=re.M | re.S)
    if not m:
        return set()
    return set(re.findall(r"^- `([^`]+)`", m.group(1), flags=re.M))


def is_portuguese(comment):
    """Whether a comment line is in Portuguese (code in backticks and links
    left out)."""
    text = re.sub(r"`[^`]*`", " ", comment)
    text = re.sub(r"https?://\S+", " ", text)
    return bool(PORTUGUESE.search(text) or ACCENTED.search(text))


def source_metrics(root=None):
    """The metrics read from the sources: {metric: {key: value}}."""
    root = root or ROOT
    found = {metric: {} for metric in METRICS}
    exempt = exceptions()
    for crate, files in rust_source.crate_sources(root):
        tests = rust_source.test_files(files)
        for path in files:
            key = Path(path).relative_to(root).as_posix()
            text = path.read_text(encoding="utf-8")
            pt = sum(1 for _, c in rust_source.comments(text) if is_portuguese(c))
            if pt:
                found["pt-comments"][key] = pt
            # Tests too: an area's gates go to its own tests folder.
            if Path(key).parent == UI_SRC and path.name != "main.rs":
                found["loose"][key] = 1
            if rust_source.is_test_file(path, tests):
                continue
            code = rust_source.strip_literals(text)
            spans = rust_source.inline_tests(code)
            test_lines = sum(code[a:b].count("\n") + 1 for a, b in spans)
            if spans:
                found["inline-tests"][key] = test_lines
            lines = text.count("\n") + (0 if text.endswith("\n") else 1)
            production = lines - test_lines
            if production > FILE_LIMIT and key not in exempt:
                found["file-lines"][key] = production
            first = next((l.strip() for l in text.split("\n") if l.strip()), "")
            if not first.startswith("//!") and not first.startswith("/*!"):
                found["module-doc"][key] = 1
    return found


LINES = re.compile(r"too many lines \((\d+)/\d+\)")
ARGS = re.compile(r"too many arguments \((\d+)/\d+\)")


def parse_clippy(stream, root=None):
    """The Clippy metrics from `cargo clippy --message-format=json` output:
    {metric: {key: [values]}}, each function once (a function seen in
    both builds is the same span)."""
    root = root or ROOT
    seen = set()
    found = {metric: defaultdict(list) for metric in CLIPPY_METRICS}
    exempt = exceptions()
    for line in stream:
        if not line.startswith("{"):
            continue
        message = json.loads(line)
        if message.get("reason") != "compiler-message":
            continue
        diagnostic = message["message"]
        code = (diagnostic.get("code") or {}).get("code")
        spans = [s for s in diagnostic.get("spans", []) if s.get("is_primary")]
        if not spans or code not in ("clippy::too_many_lines", "clippy::too_many_arguments",
                                     "missing_docs"):
            continue
        span = spans[0]
        file = span["file_name"]
        where = (code, file, span["line_start"], span["column_start"])
        if where in seen:
            continue
        seen.add(where)
        if code == "missing_docs":
            if "lib" in message.get("target", {}).get("kind", []):
                found["missing-docs"][file].append(1)
            continue
        if file in exempt:
            continue
        name = function_name(root / file, span["line_start"])
        pattern = LINES if code == "clippy::too_many_lines" else ARGS
        m = pattern.search(diagnostic["message"])
        if m:
            metric = "fn-lines" if code == "clippy::too_many_lines" else "fn-args"
            found[metric][f"{file}::{name}"].append(int(m.group(1)))
    result = {metric: {} for metric in CLIPPY_METRICS}
    for metric, by_key in found.items():
        for key, values in by_key.items():
            if metric == "missing-docs":
                result[metric][key] = len(values)
            else:
                result[metric][key] = sorted(values, reverse=True)
    return result


def function_name(path, line):
    """The name of the function whose signature starts around `line`."""
    try:
        lines = path.read_text(encoding="utf-8").split("\n")
    except OSError:
        return "?"
    for text in lines[line - 1:line + 4]:
        m = re.search(r"\bfn\s+(\w+)", text)
        if m:
            return m.group(1)
    return "?"


def clippy_metrics():
    """Runs Clippy on the production code, with and without the frozen
    features, and reads its counts."""
    lints = ["--force-warn", "clippy::too_many_lines", "--force-warn",
             "clippy::too_many_arguments", "--force-warn", "missing_docs"]
    output = []
    for features in ([], ["--features", "phpide-ui/experimental"]):
        run = subprocess.run(
            ["cargo", "clippy", "--workspace", "--lib", "--bins", "--locked",
             "--message-format=json", *features, "--", *lints],
            cwd=ROOT, capture_output=True, text=True)
        if run.returncode != 0:
            sys.stderr.write(run.stderr[-4000:])
            raise SystemExit("code limits: cargo clippy failed")
        output.extend(run.stdout.splitlines())
    return parse_clippy(output)


def measure(with_clippy=True):
    found = source_metrics()
    if with_clippy:
        found.update(clippy_metrics())
    return found


def read_baseline(path=None):
    """{metric: {key: value}} from the baseline (per-function metrics hold a
    sorted list)."""
    path = path or BASELINE
    baseline = {metric: {} for metric in METRICS}
    if not path.exists():
        return None
    for line in path.read_text(encoding="utf-8").splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        metric, key, value = line.split()
        if metric in PER_FUNCTION:
            baseline[metric].setdefault(key, []).append(int(value))
        else:
            baseline[metric][key] = int(value)
    for metric in PER_FUNCTION:
        for key in baseline[metric]:
            baseline[metric][key].sort(reverse=True)
    return baseline


def write_baseline(found, path=None):
    path = path or BASELINE
    lines = ["# Cases over the limits of docs/CODE-GUIDE.md (scripts/code_limits.py).",
             "# It only goes down: `--update` takes in what got better."]
    for metric in METRICS:
        for key in sorted(found.get(metric, {})):
            value = found[metric][key]
            for v in (value if isinstance(value, list) else [value]):
                lines.append(f"{metric} {key} {v}")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def compare(now, baseline, metrics):
    """(worse, better): what is new or grew, and what shrank or went away."""
    worse, better = [], []
    for metric in metrics:
        before, after = baseline.get(metric, {}), now.get(metric, {})
        for key in sorted(set(before) | set(after)):
            old, new = before.get(key), after.get(key)
            if metric in PER_FUNCTION:
                old, new = old or [], new or []
                if len(new) > len(old) or any(n > o for n, o in zip(new, old)):
                    worse.append((metric, key, old, new))
                elif len(new) < len(old) or any(n < o for n, o in zip(new, old)):
                    better.append((metric, key, old, new))
            elif old is None:
                worse.append((metric, key, None, new))
            elif new is None or new < old:
                better.append((metric, key, old, new))
            elif new > old:
                worse.append((metric, key, old, new))
    return worse, better


ADVICE = {
    "file-lines": f"split it by responsibility: production files stay within {FILE_LIMIT} lines",
    "fn-lines": "split it: functions stay within 60 lines (clippy.toml)",
    "fn-args": "group the parameters in a struct: functions take up to 7",
    "missing-docs": "a `///` on each public item says what it does",
    "module-doc": "start the module with `//!`, saying what it is responsible for",
    "inline-tests": "tests go to a file of their own (foo/tests.rs)",
    "pt-comments": "comments are in English (D35)",
    "loose": "the file goes to the folder of its area (crates/phpide-ui/src/<area>/)",
}


def describe(metric, key, old, new):
    if old in (None, []):
        return f"{metric} {key}: {fmt(new)} — new; {ADVICE[metric]}"
    if new in (None, []):
        return f"{metric} {key}: gone (was {fmt(old)})"
    return f"{metric} {key}: {fmt(old)} → {fmt(new)}"


def fmt(value):
    if isinstance(value, list):
        return ", ".join(map(str, value))
    return str(value)


def summary(found):
    files = found["file-lines"]
    fns = [v for vs in found.get("fn-lines", {}).values() for v in vs]
    args = [v for vs in found.get("fn-args", {}).values() for v in vs]
    pt = found["pt-comments"]
    rows = [
        (f"files over {FILE_LIMIT} lines", len(files)),
        ("files over 2,000 lines", sum(1 for v in files.values() if v > 2000)),
        ("functions over 60 lines", len(fns)),
        ("functions over 100 lines", sum(1 for v in fns if v > 100)),
        ("functions over 7 parameters", len(args)),
        ("public items without docs (libraries)", sum(found.get("missing-docs", {}).values())),
        ("modules without //!", len(found["module-doc"])),
        ("files with inline tests", len(found["inline-tests"])),
        ("comment lines in Portuguese", sum(pt.values())),
        ("files with comments in Portuguese", len(pt)),
        ("loose files in crates/phpide-ui/src", len(found["loose"])),
    ]
    for label, value in rows:
        print(f"{label:40} {value:6}")


def report(line):
    """A failing case: an annotation on the CI (its log needs a sign-in),
    a line elsewhere."""
    if os.environ.get("GITHUB_ACTIONS"):
        print(f"::error title=Code limits::{line.replace('%', '%25')}")
    else:
        print(line)


def main(argv):
    with_clippy = "--no-clippy" not in argv
    metrics = METRICS if with_clippy else tuple(m for m in METRICS if m not in CLIPPY_METRICS)
    now = measure(with_clippy)
    baseline = read_baseline()
    if "--update" in argv:
        if baseline is None:
            write_baseline(now)
            print("code limits: baseline written")
            return 0
        worse, better = compare(now, baseline, metrics)
        if worse:
            for case in worse:
                print(describe(*case))
            print("code limits: the baseline only goes down — fix the cases above first")
            return 1
        for metric in metrics:
            baseline[metric] = now[metric]
        write_baseline(baseline)
        print(f"code limits: {len(better)} cases better, baseline updated")
        return 0
    if "--check" not in argv:
        summary(now)
        return 0
    if baseline is None:
        print("code limits: no baseline — run with --update")
        return 1
    worse, better = compare(now, baseline, metrics)
    for case in worse:
        report(describe(*case))
    for case in better:
        report(describe(*case) + " — good; run `python3 scripts/code_limits.py --update`")
    if worse or better:
        return 1
    print(f"code limits: as in the baseline ({sum(len(v) for v in baseline.values())} cases)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
