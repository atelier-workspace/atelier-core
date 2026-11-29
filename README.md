# atelier-core

The core of [Atelier](../atelier-docs/README.md), a free, native, local-first
alternative to Notion.

This library holds the logic and has **no user interface**: the apps
(`atelier-desktop`, later iOS and Android) call it and only draw the result.
It holds the page model and its editing rules (blocks nested in blocks,
Markdown shortcuts, "Turn into…", groups of selected blocks), the workspace
(the tree of pages, undo and redo, the trash, databases), and storage
(pages saved in an encrypted SQLite database, keys in the system keychain).

**To launch Atelier**, see `atelier-desktop` (`../atelier-desktop/README.md`): every
launch option is listed there. The core itself has no program to run, only
tests.

## Requirements

- **Rust**, recent stable, installed with [rustup](https://rustup.rs).
- A **C compiler**: SQLCipher (the encrypted SQLite) is compiled from source.
  On macOS, the Command Line Tools (`xcode-select --install`). On Linux,
  also the OpenSSL development files, which SQLCipher uses there:
  `sudo apt install build-essential pkg-config libssl-dev` (Debian, Ubuntu),
  `gcc openssl-devel` (Fedora), `base-devel openssl` (Arch). The tests never
  touch the system keychain: they keep keys in memory or in files.

## Usage

```bash
cargo test                    # all tests (unit, integration, property, doc)
cargo test trash              # only the tests whose name contains "trash"
cargo doc --no-deps --open    # browse the API documentation
scripts/check.sh              # everything that must pass before a commit
```

Deeper property testing (random pages and edits, see the docs' testing
guide):

```bash
PROPTEST_CASES=10000 cargo test --release --test properties
```

## Branches

- `proto`: day-to-day work during prototyping.
- `main`: releases only, tagged `vX.Y.Z`.

## Documentation

Specs, roadmap, architecture and decisions live in the `atelier-docs`
repository (`../atelier-docs` when the repositories are cloned side by side).
