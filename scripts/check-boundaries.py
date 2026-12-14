#!/usr/bin/env python3
"""Checks which top-level module of atelier-core uses which other module.

`scripts/module-boundaries.txt` lists, for every module, the modules it may
use. This script reads the code, finds the modules each one really uses, and
fails when:

  * a module uses a module that is not in its list (a NEW dependency), or
  * a list names a module that is no longer used (the table must shrink as
    the code is untangled, so it always says what is true).

The table starts from what the code did on the day it was written, so it
forbids new dependencies without asking to fix old ones first. Cycles that
already existed are noted in the table's comments.

How it reads the code (plain text, no Rust parser):

  * a use of another module is `crate::module::…`;
  * the crate root re-exports most types (`pub use block::{Block, …}` in
    `lib.rs`), so `crate::{Block, Page}` and `crate::encode_page` are mapped
    back to the module that defines the name;
  * comments (and so doc links) are ignored;
  * everything from the first `#[cfg(test)]` of a file to its end is ignored,
    and so are files named `*tests.rs`: the table is about the code that
    ships, and the tests may use anything.

Usage, from anywhere:

    scripts/check-boundaries.py            check (what check.sh runs)
    scripts/check-boundaries.py --print    print the modules actually used,
                                           in the table's format
"""

import re
import sys
from pathlib import Path

CORE_ROOT = Path(__file__).resolve().parent.parent
SOURCE_DIR = CORE_ROOT / "src"
TABLE_FILE = CORE_ROOT / "scripts" / "module-boundaries.txt"

# Modules that exist only for tests: anything may use them, and they are not
# part of the table.
TEST_ONLY_MODULES = {"test_support"}


def list_modules(source_dir):
    """The top-level modules: a folder, or a `.rs` file other than `lib.rs`."""
    modules = set()
    for entry in source_dir.iterdir():
        if entry.is_dir():
            modules.add(entry.name)
        elif entry.suffix == ".rs" and entry.name != "lib.rs":
            modules.add(entry.stem)
    return modules - TEST_ONLY_MODULES


def read_root_names(lib_text, modules):
    """Maps each name `lib.rs` re-exports to the module that defines it."""
    owner_of_name = {}
    for match in re.finditer(r"^pub use (\w+)::(\{[^}]*\}|\w+);", lib_text, re.M):
        module, names = match.group(1), match.group(2)
        if module not in modules:
            continue
        for name in re.split(r"[{},\s]+", names):
            if name:
                owner_of_name[name] = module
    return owner_of_name


def strip_comments_and_tests(text):
    """Keeps the shipped code: drops comment lines and the test section."""
    shipped_lines = []
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("#[cfg(test)]"):
            break
        if stripped.startswith("//"):
            continue
        shipped_lines.append(line)
    return "\n".join(shipped_lines)


def modules_used_by(code, own_module, modules, owner_of_name):
    """The other modules a file's shipped code uses."""
    used = set()

    # crate::module::something
    for match in re.finditer(r"\bcrate::(\w+)::", code):
        if match.group(1) in modules:
            used.add(match.group(1))

    # crate::{Name, Other} (names re-exported by the root)
    for match in re.finditer(r"\bcrate::\{([^}]*)\}", code):
        for name in re.split(r"[,\s]+", match.group(1)):
            if name in owner_of_name:
                used.add(owner_of_name[name])

    # crate::Name (a single re-exported name)
    for match in re.finditer(r"\bcrate::(\w+)\b(?!::)", code):
        name = match.group(1)
        if name not in modules and name in owner_of_name:
            used.add(owner_of_name[name])

    used.discard(own_module)
    return used


def read_actual_uses(source_dir):
    """module -> {used module -> [files that use it]}."""
    modules = list_modules(source_dir)
    owner_of_name = read_root_names((source_dir / "lib.rs").read_text(), modules)
    actual_uses = {module: {} for module in modules}
    for path in sorted(source_dir.rglob("*.rs")):
        relative = path.relative_to(source_dir)
        own_module = relative.parts[0].removesuffix(".rs")
        if own_module not in modules or path.name.endswith("tests.rs"):
            continue
        code = strip_comments_and_tests(path.read_text())
        for used in modules_used_by(code, own_module, modules, owner_of_name):
            actual_uses[own_module].setdefault(used, []).append(str(relative))
    return actual_uses


def read_table(table_file):
    """module -> set of modules it may use, from `module: a b c` lines."""
    allowed = {}
    for line_number, line in enumerate(table_file.read_text().splitlines(), 1):
        line = line.split("#", 1)[0].strip()
        if not line:
            continue
        if ":" not in line:
            sys.exit(f"{table_file.name}:{line_number}: expected `module: a b c`")
        module, used = line.split(":", 1)
        allowed[module.strip()] = set(used.split())
    return allowed


def format_table(actual_uses):
    lines = []
    for module in sorted(actual_uses):
        used = " ".join(sorted(actual_uses[module]))
        lines.append(f"{module}: {used}".rstrip())
    return "\n".join(lines)


def check(actual_uses, allowed):
    """Returns the list of problems (empty when the table is exact)."""
    problems = []
    for module in sorted(actual_uses):
        if module not in allowed:
            problems.append(f"module `{module}` is missing from the table")
            continue
        for used in sorted(set(actual_uses[module]) - allowed[module]):
            files = ", ".join(actual_uses[module][used])
            problems.append(
                f"`{module}` now uses `{used}` (in {files}): a new dependency. "
                f"Avoid it, or add `{used}` to `{module}` in the table and say why."
            )
        for unused in sorted(allowed[module] - set(actual_uses[module])):
            problems.append(
                f"`{module}` no longer uses `{unused}`: remove it from its line in "
                f"the table, so the table stays true."
            )
    for module in sorted(set(allowed) - set(actual_uses)):
        problems.append(f"the table names `{module}`, which is not a module")
    return problems


def main():
    actual_uses = read_actual_uses(SOURCE_DIR)
    if "--print" in sys.argv:
        print(format_table(actual_uses))
        return 0
    problems = check(actual_uses, read_table(TABLE_FILE))
    if problems:
        print("error: the modules of atelier-core use each other differently from the table.")
        for problem in problems:
            print(f"  - {problem}")
        print(f"The table is {TABLE_FILE.relative_to(CORE_ROOT)}.")
        return 1
    print(f"ok: {len(actual_uses)} modules match the table")
    return 0


if __name__ == "__main__":
    sys.exit(main())
