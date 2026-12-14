"""Reading the workspace's Rust code without a compiler, for the ratchets
(`unwrap-ratchet.py`, `code_limits.py`): literals and comments blanked,
blocks found by their braces, and test code told apart from production
code — modules declared under `#[cfg(test)]`, inline or in their own
files. Only the crates' `src/` folders are read: `tests/`, `benches/`
and `examples/` are test code by where they are.
"""

import re
from pathlib import Path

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


def comments(text):
    """Each line of comment in `text` (strings and chars skipped): its line
    number and the comment's text on that line, markers included."""
    out = []
    i, n, line = 0, len(text), 1

    def skip(end):
        nonlocal i, line
        line += text.count("\n", i, end)
        i = end

    while i < n:
        c = text[i]
        if c == "\n":
            line += 1
            i += 1
        elif text.startswith("//", i):
            end = text.find("\n", i)
            end = n if end < 0 else end
            out.append((line, text[i:end]))
            i = end
        elif text.startswith("/*", i):
            end = text.find("*/", i + 2)
            end = n if end < 0 else end + 2
            for k, part in enumerate(text[i:end].split("\n")):
                out.append((line + k, part))
            skip(end)
        elif c == "r" and re.match(r'r#*"', text[i:]) and (i == 0 or not text[i - 1].isalnum()):
            hashes = len(re.match(r"r(#*)\"", text[i:]).group(1))
            close = '"' + "#" * hashes
            end = text.find(close, i + 2 + hashes)
            skip(n if end < 0 else end + len(close))
        elif c == '"':
            k = i + 1
            while k < n and text[k] != '"':
                k += 2 if text[k] == "\\" else 1
            skip(min(k + 1, n))
        elif c == "'":
            m = re.match(r"'(\\[^']*|[^\\'])'", text[i:])
            i += m.end() if m else 1
        else:
            i += 1
    return out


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


def test_files(files):
    """The files (and folders) of `files` that are test modules, declared
    `#[cfg(test)] mod x;` somewhere in `files`."""
    found = set()
    for path in files:
        code = strip_literals(path.read_text(encoding="utf-8"))
        for m in TEST_MOD.finditer(code):
            if m.group(2) == ";":
                base = child_dir(path)
                found.add(base / f"{m.group(1)}.rs")
                found.add(base / m.group(1) / "mod.rs")
                found.add(base / m.group(1))
    return found


def is_test_file(path, tests):
    """Whether `path` (under a crate's `src/`) is a test module's file;
    `tests` comes from [`test_files`]. The `tests/`, `benches/` and
    `examples/` folders are outside `src/` and never read."""
    return path in tests or any(parent in tests for parent in path.parents)


def inline_tests(code):
    """The (start, end) of each inline `#[cfg(test)] mod x { … }` in `code`
    (with literals blanked)."""
    spans = []
    for m in TEST_MOD.finditer(code):
        if m.group(2) == "{":
            spans.append((m.start(), block_end(code, m.end() - 1)))
    return spans


def production_code(code):
    """`code` (with literals blanked) without its inline test modules."""
    kept, at = [], 0
    for start, end in inline_tests(code):
        kept.append(code[at:start])
        at = end
    kept.append(code[at:])
    return "".join(kept)


def crate_sources(root):
    """Each crate under `root/crates` and its `src/*.rs` files, sorted."""
    for crate in sorted((Path(root) / "crates").iterdir()):
        src = crate / "src"
        if src.is_dir():
            yield crate, sorted(src.rglob("*.rs"))
