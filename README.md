# atelier-core

The core of [Atelier](../docs/README.md), a free, native, local-first
alternative to Notion.

This library holds the logic and has **no user interface**: the apps
(`atelier-desktop`, later iOS and Android) call it and only draw the result.

Today it contains the page model and the editing rules (splitting, merging,
Markdown shortcuts, "Turn into…"). Storage, sync and mobile bindings will
come next.

## Usage

```bash
cargo test                    # all tests (unit, integration, property, doc)
cargo doc --no-deps --open    # browse the API documentation
scripts/check.sh              # everything that must pass before a commit
```

Deeper property testing:

```bash
PROPTEST_CASES=10000 cargo test --release --test properties
```

## Branches

- `proto`: day-to-day work during prototyping.
- `main`: releases only, tagged `vX.Y.Z`.

## Documentation

Specs, roadmap, architecture and decisions live in the `atelier-docs`
repository (`../docs` when the repositories are cloned side by side).
