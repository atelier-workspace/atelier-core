# atelier-core

The core of [Atelier](../atelier-docs/README.md), a free, native,
local-first app for pages, databases and whiteboards.

**For whom**: anyone working on Atelier's rules and data. This library has
**no user interface**: the apps (`atelier-desktop` today, iOS and Android
later) call it and only draw the result. To launch Atelier, see
[`atelier-desktop`](../atelier-desktop/README.md); the core itself has no
program to run, only tests.

## What it holds

| Area | Modules |
|---|---|
| Documents: pages and their blocks (simple tables, whiteboard previews), databases, whiteboards (elements, strokes, scenes) | `page/`, `block/`, `text_table.rs`, `database/`, `whiteboard/` |
| The workspace: the index of documents, loading, editing, undo, the Bin, moving, "Collapse to page" | `workspace/` |
| Saving: an encrypted SQLite database (SQLCipher), versioned formats, backups | `storage/` |
| Keys: the recovery phrase, the system keychain | `crypto/` |
| Search (FTS5), export (Markdown, CSV, HTML), import (Notion, Obsidian, AppFlowy, Anytype) | `search/`, `export/`, `import/` |

How the parts work together, with diagrams:
[how the core works](../atelier-docs/architecture/core.md). Every module:
[code layout](../atelier-docs/architecture/code-layout.md). The API:
`cargo doc --no-deps --open`.

## Getting started

### Requirements

- **Rust**, recent stable, installed with [rustup](https://rustup.rs).
- A **C compiler**: SQLCipher (the encrypted SQLite) is compiled from source.
  On macOS, the Command Line Tools (`xcode-select --install`). On Linux,
  also the OpenSSL development files, which SQLCipher uses there:
  `sudo apt install build-essential pkg-config libssl-dev` (Debian, Ubuntu),
  `gcc openssl-devel` (Fedora), `base-devel openssl` (Arch). The tests never
  touch the system keychain: they keep keys in memory or in files.

The repositories are cloned side by side
([setting up a workspace](../atelier-docs/README.md#setting-up-a-workspace)).

### Usage

```bash
cargo test                    # all tests (unit, integration, property, crash, doc)
cargo test trash              # only the tests whose name contains "trash"
cargo doc --no-deps --open    # browse the API documentation
cargo bench                   # speed measurements (criterion)
scripts/check.sh              # everything that must pass before a commit
```

Deeper property testing (random pages and edits, see the
[testing guide](../atelier-docs/guide/testing.md)):

```bash
PROPTEST_CASES=10000 cargo test --release --test properties
```

## Where to find what

- `src/`: the library, one module per object; each file starts with a
  module doc (`//!`).
- `tests/`: integration tests through the public API (`editing.rs`,
  `workspace.rs`, `database.rs`, `storage.rs`, `encryption.rs`,
  `backup.rs`, `export.rs`, `import.rs`), property tests
  (`properties.rs`) and crash tests (`crash.rs`).
- `benches/`: criterion benchmarks.
- `scripts/check.sh`: formatting, lints, tests, and the check that no UI
  library sneaked in.

Specs, roadmap, architecture and decisions live in the
[`atelier-docs`](../atelier-docs/README.md) repository; start with
[where we are](../atelier-docs/roadmap/status.md).

## Branches

- `proto`: day-to-day work during prototyping.
- `main`: releases only, tagged `vX.Y.Z`.
