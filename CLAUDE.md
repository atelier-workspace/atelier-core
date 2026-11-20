@../atelier-docs/CLAUDE.md

# atelier-core specifics

- This repository is the core library. It must never depend on a UI library;
  `scripts/check.sh` enforces it.
- Everything the apps need goes through the public API. Every public item is
  documented (`#![warn(missing_docs)]`).
- When a change here is needed by the app, commit the core first, then the
  app (see ADR 0002 in the docs repository).
