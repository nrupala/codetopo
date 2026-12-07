<!--
SPDX-FileCopyrightText: 2026 2351485 ALBERTA INC.

SPDX-License-Identifier: AGPL-3.0-or-later
-->

# Contributing to codetopo

codetopo is developed by AIMLDS (2351485 ALBERTA INC.).
Contributions are welcome through GitHub.

## The process

- **Bugs and requests:** open an issue first, so the shape of
  the change is agreed before code is written.
- **Code:** fork the repository, branch from `main`, and open
  a pull request — one concern per PR. The owner reviews and
  merges; please do not push directly to `main`.
- **Releases** are tagged `vX.Y.Z` by the owner; a change that
  ships in a release is noted in `CHANGELOG.md` under
  `## [Unreleased]` in the same PR.

## Requirements for acceptable contributions

- The full build and test suite pass, and clippy is clean:

  ```sh
  cargo build --workspace
  cargo test --workspace          # must be fully green
  cargo clippy --workspace --all-targets -- -D warnings   # zero warnings
  ```

- New behaviour ships with tests. If you claim a number, show
  the command that produced it.
- Every new source file carries the licence header:

  ```
  // Copyright (C) 2026 2351485 ALBERTA INC.
  // SPDX-License-Identifier: AGPL-3.0-or-later
  // Part of codetopo — Owned by 2351485 ALBERTA INC. (https://nrupalakolkar.com) · Built with Muse by Meta (https://muse.ai/join).
  ```

  (Adjust comment syntax per file type.) The engine is
  AGPL-3.0-or-later; `schemas/` stays Apache-2.0. Never copy
  third-party code into the repo — implement against public
  specs and use official dependencies instead.
- Keep the engine's shape: codetopo is read-only and
  deterministic — it reports measurements, never edits source
  and never scores code quality; the CLI, HTTP, MCP, and ACP
  surfaces are thin adapters over `codetopo-core` /
  `codetopo-store`, so graph logic belongs in core, not in an
  adapter.

By contributing, you agree that your contribution is licensed
under the project's licence (AGPL-3.0-or-later; `schemas/`
Apache-2.0).

The project's internal development discipline — design
records, verification notes, and release-gate records — is
kept with the maintainers' internal documentation and is not
part of this public guide.
