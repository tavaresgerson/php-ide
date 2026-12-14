"""Tests of the code-limits ratchet (scripts/code_limits.py) on a small
made-up workspace: the CI runs them before the ratchet itself.

    python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))
import code_limits  # noqa: E402


def lines(n, text="let x = 1;"):
    return "".join(f"    {text}\n" for _ in range(n))


class Workspace:
    """A temporary workspace with crates, a guide and a baseline."""

    def __init__(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name)
        (self.root / "docs").mkdir()
        (self.root / "scripts").mkdir()
        self.patch = mock.patch.multiple(
            code_limits,
            ROOT=self.root,
            GUIDE=self.root / "docs" / "CODE-GUIDE.md",
            BASELINE=self.root / "scripts" / "code-limits-baseline.txt",
        )
        self.patch.start()

    def file(self, rel, text):
        path = self.root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def close(self):
        self.patch.stop()
        self.dir.cleanup()

    def check(self):
        with mock.patch("sys.stdout"):
            return code_limits.main(["--check", "--no-clippy"])

    def update(self):
        with mock.patch("sys.stdout"):
            return code_limits.main(["--update", "--no-clippy"])


def module(body_lines):
    """A production module: its `//!`, then `body_lines` lines in a fn."""
    return "//! A module.\n\nfn f() {\n" + lines(body_lines - 4) + "}\n"


class FileLimits(unittest.TestCase):
    def setUp(self):
        self.ws = Workspace()
        self.ws.file("crates/a/src/lib.rs", module(100))
        self.assertEqual(self.ws.update(), 0)

    def tearDown(self):
        self.ws.close()

    def test_a_file_of_501_lines_fails_the_ratchet(self):
        self.ws.file("crates/a/src/big.rs", module(501))
        self.assertEqual(self.ws.check(), 1)

    def test_a_file_of_500_lines_passes(self):
        self.ws.file("crates/a/src/full.rs", module(500))
        self.assertEqual(self.ws.check(), 0)

    def test_test_modules_do_not_count(self):
        tests = "#[cfg(test)]\nmod tests {\n" + lines(200) + "}\n"
        self.ws.file("crates/a/src/mixed.rs", module(450) + tests)
        found = code_limits.source_metrics(self.ws.root)
        self.assertNotIn("crates/a/src/mixed.rs", found["file-lines"])
        self.assertIn("crates/a/src/mixed.rs", found["inline-tests"])

    def test_a_test_module_in_its_own_file_is_left_out(self):
        self.ws.file("crates/a/src/lib.rs", module(100) + "#[cfg(test)]\nmod tests;\n")
        self.ws.file("crates/a/src/tests.rs", lines(700))
        found = code_limits.source_metrics(self.ws.root)
        self.assertNotIn("crates/a/src/tests.rs", found["file-lines"])
        self.assertNotIn("crates/a/src/tests.rs", found["module-doc"])

    def test_a_case_that_grows_fails_and_one_that_shrinks_asks_for_an_update(self):
        self.ws.file("crates/a/src/big.rs", module(600))
        self.ws.update()  # refused: new case
        self.assertEqual(self.ws.check(), 1)
        # Taken in as it is today, it may only shrink.
        code_limits.write_baseline(code_limits.source_metrics(self.ws.root))
        self.assertEqual(self.ws.check(), 0)
        self.ws.file("crates/a/src/big.rs", module(601))
        self.assertEqual(self.ws.check(), 1)
        self.assertEqual(self.ws.update(), 1, "the baseline does not go up")
        self.ws.file("crates/a/src/big.rs", module(550))
        self.assertEqual(self.ws.check(), 1, "better, but the baseline must follow")
        self.assertEqual(self.ws.update(), 0)
        self.assertEqual(self.ws.check(), 0)

    def test_an_exception_in_the_guide_is_exempt_from_the_size(self):
        self.ws.file("crates/a/src/table.rs", module(900))
        self.ws.file("docs/CODE-GUIDE.md",
                     "# Guide\n\n## Exceptions\n\n- `crates/a/src/table.rs` — a data table.\n\n## Next\n")
        self.assertEqual(self.ws.check(), 0)


class OtherLimits(unittest.TestCase):
    def setUp(self):
        self.ws = Workspace()

    def tearDown(self):
        self.ws.close()

    def test_portuguese_comments_are_found_and_strings_are_not(self):
        path = self.ws.file("crates/a/src/lib.rs", "\n".join([
            "//! A module.",
            "// Abre o arquivo e lê a primeira linha.",
            "/// Configuração",
            "// Opens the file; `não` in code is fine.",
            'const S: &str = "// não é comentário";',
            "/* um bloco",
            "   em português */",
            "",
        ]))
        found = code_limits.source_metrics(self.ws.root)
        self.assertEqual(found["pt-comments"].get(code_limits.rel(path)), 4)

    def test_a_module_without_its_doc_and_a_loose_ui_file(self):
        self.ws.file("crates/phpide-ui/src/main.rs", "//! The app.\nfn main() {}\n")
        self.ws.file("crates/phpide-ui/src/stray.rs", "fn f() {}\n")
        self.ws.file("crates/phpide-ui/src/area/mod.rs", "//! An area.\n")
        found = code_limits.source_metrics(self.ws.root)
        self.assertEqual(list(found["loose"]), ["crates/phpide-ui/src/stray.rs"])
        self.assertEqual(list(found["module-doc"]), ["crates/phpide-ui/src/stray.rs"])

    def test_clippy_messages_become_function_cases(self):
        self.ws.file("crates/a/src/lib.rs", "//! A.\n\npub fn long_one() {\n}\n")

        def message(code, text, line, kind="lib"):
            return json.dumps({
                "reason": "compiler-message",
                "target": {"kind": [kind]},
                "message": {
                    "message": text,
                    "code": {"code": code},
                    "spans": [{"is_primary": True, "file_name": "crates/a/src/lib.rs",
                               "line_start": line, "column_start": 1}],
                },
            })

        stream = [
            message("clippy::too_many_lines", "this function has too many lines (75/60)", 3),
            # The same function seen again (the other feature set).
            message("clippy::too_many_lines", "this function has too many lines (75/60)", 3),
            message("clippy::too_many_arguments", "this function has too many arguments (9/7)", 3),
            message("missing_docs", "missing documentation for a function", 3),
            message("missing_docs", "missing documentation for the crate", 1, kind="bin"),
        ]
        found = code_limits.parse_clippy(stream, self.ws.root)
        self.assertEqual(found["fn-lines"], {"crates/a/src/lib.rs::long_one": [75]})
        self.assertEqual(found["fn-args"], {"crates/a/src/lib.rs::long_one": [9]})
        self.assertEqual(found["missing-docs"], {"crates/a/src/lib.rs": 1})

    def test_two_functions_of_one_name_are_compared_by_size(self):
        before = {"fn-lines": {"x.rs::show": [120, 80]}}
        self.assertEqual(code_limits.compare({"fn-lines": {"x.rs::show": [120, 80]}}, before,
                                             ["fn-lines"]), ([], []))
        worse, _ = code_limits.compare({"fn-lines": {"x.rs::show": [121, 80]}}, before, ["fn-lines"])
        self.assertTrue(worse)
        worse, _ = code_limits.compare({"fn-lines": {"x.rs::show": [120, 80, 61]}}, before,
                                       ["fn-lines"])
        self.assertTrue(worse, "a third one is new")
        worse, better = code_limits.compare({"fn-lines": {"x.rs::show": [120]}}, before,
                                            ["fn-lines"])
        self.assertEqual((worse, len(better)), ([], 1))


if __name__ == "__main__":
    unittest.main()
