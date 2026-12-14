"""Tests of the module boundaries check (`scripts/check-boundaries.py`).

Run by `scripts/check.sh`; on its own: `python3 scripts/test-check-boundaries.py`.
Only the Python standard library is used.
"""

from __future__ import annotations

import importlib.util
import tempfile
import unittest
from pathlib import Path

# The script's name has a dash, so it is loaded from its path.
SCRIPT = Path(__file__).resolve().parent / "check-boundaries.py"
specification = importlib.util.spec_from_file_location("check_boundaries", SCRIPT)
check_boundaries = importlib.util.module_from_spec(specification)
specification.loader.exec_module(check_boundaries)

LIB = """
mod alpha;
mod beta;
mod gamma;
pub use alpha::{Apple, Avocado};
pub use beta::Banana;
"""


def build_crate(files):
    """Writes a tiny crate in a temporary folder and returns its `src`."""
    folder = tempfile.TemporaryDirectory()
    source_dir = Path(folder.name) / "src"
    (source_dir).mkdir()
    (source_dir / "lib.rs").write_text(LIB)
    for relative, text in files.items():
        path = source_dir / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    return folder, source_dir


def uses_of(files):
    folder, source_dir = build_crate(files)
    with folder:
        found = check_boundaries.read_actual_uses(source_dir)
    return {module: set(used) for module, used in found.items()}


class ReadingTheCode(unittest.TestCase):
    def test_a_path_to_another_module_is_a_dependency(self):
        found = uses_of({"alpha.rs": "use crate::beta::Thing;", "beta.rs": "", "gamma.rs": ""})
        self.assertEqual(found["alpha"], {"beta"})

    def test_a_name_re_exported_by_the_root_maps_back_to_its_module(self):
        found = uses_of(
            {
                "alpha.rs": "",
                "beta.rs": "use crate::{Apple, Avocado};",
                "gamma.rs": "fn f() -> crate::Banana { todo!() }",
            }
        )
        self.assertEqual(found["beta"], {"alpha"})
        self.assertEqual(found["gamma"], {"beta"})

    def test_a_module_using_itself_is_not_a_dependency(self):
        found = uses_of({"alpha.rs": "use crate::{Apple};", "beta.rs": "", "gamma.rs": ""})
        self.assertEqual(found["alpha"], set())

    def test_comments_and_doc_links_are_ignored(self):
        found = uses_of(
            {
                "alpha.rs": "/// See [`Banana`](crate::Banana) and crate::beta::X.\n// crate::beta::Y",
                "beta.rs": "",
                "gamma.rs": "",
            }
        )
        self.assertEqual(found["alpha"], set())

    def test_the_test_section_of_a_file_is_ignored(self):
        found = uses_of(
            {
                "alpha.rs": "fn real() {}\n#[cfg(test)]\nmod tests { use crate::beta::X; }",
                "beta.rs": "",
                "gamma.rs": "",
            }
        )
        self.assertEqual(found["alpha"], set())

    def test_files_of_a_folder_count_for_the_folder(self):
        found = uses_of(
            {
                "alpha/mod.rs": "",
                "alpha/inner.rs": "use crate::gamma::X;",
                "beta.rs": "",
                "gamma.rs": "",
            }
        )
        self.assertEqual(found["alpha"], {"gamma"})

    def test_files_named_tests_are_ignored(self):
        found = uses_of(
            {
                "alpha/mod.rs": "",
                "alpha/read_only_tests.rs": "use crate::beta::X;",
                "beta.rs": "",
                "gamma.rs": "",
            }
        )
        self.assertEqual(found["alpha"], set())


class ComparingWithTheTable(unittest.TestCase):
    def test_a_matching_table_has_no_problem(self):
        actual = {"alpha": {"beta": ["alpha.rs"]}, "beta": {}}
        allowed = {"alpha": {"beta"}, "beta": set()}
        self.assertEqual(check_boundaries.check(actual, allowed), [])

    def test_a_new_dependency_is_reported_with_its_file(self):
        actual = {"alpha": {"beta": ["alpha/inner.rs"]}, "beta": {}}
        allowed = {"alpha": set(), "beta": set()}
        problems = check_boundaries.check(actual, allowed)
        self.assertEqual(len(problems), 1)
        self.assertIn("alpha/inner.rs", problems[0])
        self.assertIn("new dependency", problems[0])

    def test_a_dependency_that_disappeared_must_leave_the_table(self):
        actual = {"alpha": {}, "beta": {}}
        allowed = {"alpha": {"beta"}, "beta": set()}
        problems = check_boundaries.check(actual, allowed)
        self.assertEqual(len(problems), 1)
        self.assertIn("no longer uses", problems[0])

    def test_a_module_missing_from_the_table_is_reported(self):
        problems = check_boundaries.check({"alpha": {}}, {})
        self.assertIn("missing from the table", problems[0])

    def test_a_table_line_for_a_module_that_does_not_exist_is_reported(self):
        problems = check_boundaries.check({}, {"ghost": set()})
        self.assertIn("not a module", problems[0])


if __name__ == "__main__":
    unittest.main()
