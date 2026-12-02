# CLAUDE.md

Instructions for Claude Code working in this repository.

## Project

Korgy (command `gy`) is a Rust CLI that searches and organizes folders in a
local root folder. Folders carry a `.=<id>` identity marker; their metadata
(aliases, tags) lives under the root's `.korgy/byid/<id>/`.
The requirements are in `SPEC.md`; read it before any task. Design decisions go
in `DESIGN.md` once it exists — do not invent architecture that is not there:
propose it in a PR or ask.

## Workflow

- Never commit to `main`. One branch per task (`feat/…`, `fix/…`, `chore/…`),
  then open a pull request with `gh pr create`. The owner reviews and merges.
- Small, focused commits with Conventional Commit messages.
- Before every commit: `cargo fmt --all`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test --all`. Do not commit if any of them fails.
- Ask before adding a dependency; justify it in the PR description.

## Rules

- Tests work on temporary directories only. Never read or modify the user's
  real root folder (e.g. `~/kdrive`) from tests or while developing.
- The filesystem is the source of truth; the cache must always be rebuildable.
- Outside `.korgy/`, write only `.=` markers. Never delete or rewrite a marker
  or attribute file's content unless the command explicitly does so; preserve
  unknown content.
- Commands return data; only the rendering layer prints. Every listing supports
  `-o text|wide|json|yaml|name`.
- `gy` never executes other programs: no `std::process::Command` (or
  equivalent) in `crates/`. Tests may use it only to run `gy` itself.
- No `unwrap()`/`expect()` outside tests and proven-infallible cases (comment why).