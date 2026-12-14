# Korgy — design

> v0.4. Implements `SPEC.md` v1.0. Every choice marked
> **(proposal)** is open to discussion; the others follow directly from the spec.

## 1. Principles

- **The filesystem is the truth.** Folders and their markers (`.=`, `..=`,
  `.@`, `.#`) are authoritative; the cache is a disposable, per-machine index,
  and the only one (no `by-id`/`by-tag` views).
- **No network, no async.** v1 does local I/O only: plain synchronous Rust,
  with data parallelism (`rayon`) where it pays (scanning).
- **Never lose user data.** Every write is either atomic or recoverable; when
  in doubt, `gy` refuses and explains.
- **Paths are bytes, not strings.** Linux allows non-UTF-8 names; they are
  handled as `OsString`/`PathBuf` end to end and only converted (lossily) for
  display and slugging.

## 2. Workspace layout

```
korgy/
  Cargo.toml              # workspace
  crates/
    korgy/                # library: everything except the command line
      src/
        root.rs           # root discovery, .korgy/ layout, root identity
        id.rs             # identifier generation and parsing
        slug.rs           # §3.3 slug function
        name.rs           # alias/tag validation
        store.rs          # markers in managed folders: read/write
        index/            # cache: schema, queries, scan, change report
        query.rs          # folder search (matching modes)
        fsops/            # cp, mv, ls listing, find expression engine
        error.rs
    korgy-cli/            # binary `gy`: argument parsing, commands, rendering
      src/
        main.rs
        cli/              # clap definitions
        cmd/              # one module per command; returns data, never prints
        render/           # text/wide tables, json, yaml, name
  docs/
  tests/                  # end-to-end CLI tests
```

Future storage backends (e.g. `kdrive-api`) would be sibling crates, unused
by v1.

## 3. Root and configuration

- **Discovery**: walk up from the current directory, stop at the first
  ancestor containing `.korgy/`; stop at the filesystem boundary and at `$HOME`'s
  parent. `--root` and named roots bypass discovery.
- **Root identity**: `gy init` creates `.korgy/` and makes the root folder
  managed: `.=<root id>` and `..=<root id>` (the root is its own parent). The
  cache is keyed by the root identifier, not by path, so moving or remounting
  the root keeps its cache, and two machines know they hold the same root.
- **Configuration files** (TOML):
  - user: `~/.config/korgy/config.toml` (macOS and Linux) — named roots,
    default output, colors, staleness threshold;
  - root: `.korgy/config.toml` — rules shared by everyone using the root
    (e.g. extra excluded names).
  - Precedence: command-line flag > environment (`KORGY_*`) > user config >
    root config > built-in default. Root config cannot override safety rules.

## 4. Identifiers and markers

- **Generation**: 12 characters from `0-9a-z`, drawn from the OS random number
  generator (`getrandom`). Before use, check that the identifier is unknown to
  the cache; regenerate on collision (≈ 62 bits: a collision is practically
  impossible, the check is cheap).
- **Parent**: the identifier of the nearest managed ancestor, found by walking
  up from the folder to the first directory with a `.=` marker; the root
  always has one.
- **Assignment** (`gy tag`/`gy alias` on an unmanaged folder):
  1. create the attribute markers (`.@…`, `.#…`) and `..=<parent>`;
  2. create `.=<id>` with `O_CREAT|O_EXCL`, the commit point: the folder is
     managed from then on;
  3. update the cache.
  If step 2 fails, step 1 is rolled back. A crash between steps leaves
  markers without `.=`, which `gy scan` reports — never a managed folder
  missing its parent.
- **Markers are never written to**: attributes are created with
  `O_CREAT|O_EXCL` (idempotent: "already exists" is success) and removed with
  `unlink`; `..=` changes by `rename(2)`, which is atomic and keeps any
  content.
- **Slug identity**: before creating `.#Client`, `gy` lists the folder and
  compares slugs, so it never creates `.#client` next to `.#Client`. Tags are
  written in lower case (`.#client`), aliases as typed (SPEC §3.1).

### 4.1 Duplicates and the log

Metadata lives in the folders, so nothing can be orphaned: `gy scan --prune`
is gone. What needs care is **duplicates** (SPEC §3.2).

- **Copies come as subtrees.** A copied folder brings its managed descendants,
  each a duplicate of its original. Inside the copy, a descendant's `..=` names
  its parent's (duplicated) identifier, so it looks in place. Duplicates are
  therefore decided **top-down**: only the topmost duplicated folder of each
  copy is compared with its original; its whole managed subtree follows.
- **Which is the copy**, for the topmost pair: a folder is *in place* when its
  `..=` names its actual nearest managed ancestor. The original is the one in
  place and, if the cache knows the identifier, at its last recorded path. If
  both or neither are in place, or the cache disagrees, `gy` cannot decide:
  `--keep <REF>` designates the original.
- **Guard**: `--resolve` acts only on duplicates the previous scan already saw
  at the same paths (a sync-delivered move resolves itself meanwhile).
- **Resolution of a copy**, pre-order over its managed subtree: draw a new
  identifier; rename `..=` to the new identifier of its parent in the copy
  (for the top, its actual nearest managed ancestor); remove the aliases;
  rename `.=` last. A crash leaves a folder still duplicated or already
  resolved, never half-identified: running `--resolve` again finishes.
- **Log**: `.korgy/log/`, inside the root so it travels with it and every
  machine sees what was changed. One file per entry,
  `<YYYYMMDDTHHMMSSZ>-<random id>.json`: names sort chronologically and two
  machines never write the same file, so synchronization never conflicts.
  One entry per resolved folder:
  ```json
  {"time":"2026-12-14T10:15:00Z","action":"resolve","path":"Clients/ACME copy","id":"k3f9x2m7q8ab","new_id":"p0uqbvw76n5m","removed":[".@acme"]}
  ```
- **Order**: change, then log. If the log entry cannot be written, the change
  stands and `gy` warns.

## 5. Slug implementation

1. NFKD (`unicode-normalization`), drop characters of general category `Mn`.
2. Full case folding (`caseless` or ICU4X `icu_casemap` — to evaluate for
   size and correctness).
3. Fixed transliteration table (`œ æ ø ł đ þ` and upper-case forms).
4. Map runs of non-`char::is_alphanumeric` characters to `-`, trim.

Properties checked by tests: idempotence (`slug(slug(x)) == slug(x)`),
output contains only lowercase letters, digits and `-`, NFC and NFD inputs
give the same slug.

## 6. Cache

- **Engine**: SQLite through `rusqlite` with the `bundled` feature
  (no system dependency), WAL mode. One database per root:
  `<cache dir>/korgy/<root id>/index.db`, where the cache dir is
  `~/Library/Caches` (macOS) or `$XDG_CACHE_HOME` / `~/.cache` (Linux).
- **Schema** (sketch):
  ```sql
  folder(rowid INTEGER PRIMARY KEY, path BLOB UNIQUE, parent INTEGER,
         name TEXT, name_slug TEXT, mtime INTEGER,
         id TEXT, parent_id TEXT)   -- the .= and ..= markers; nullable
  attr(folder INTEGER, kind TEXT CHECK (kind IN ('alias','tag')),
       value TEXT, slug TEXT, PRIMARY KEY (folder, kind, slug))
       -- by folder row: duplicated identifiers keep their own attributes
  meta(key TEXT PRIMARY KEY, value TEXT)   -- schema version, last scan time
  ```
  Every folder is indexed (search covers names, not only tagged folders).
- **Search**: substring match on precomputed slugs with
  `instr(name_slug, ?)` or an escaped `LIKE`. Estimated well under the
  200 ms target for 100 000 folders; if not, add an FTS5 trigram index.
  Glob and regex modes filter in Rust over the candidate rows.
- **Schema versioning**: `meta.schema_version`; on mismatch, `gy` rebuilds
  the cache (it is disposable) instead of migrating.
- **Locking**: one writer at a time via an advisory lock file next to the
  database; readers never block.

## 7. Scanning

- Parallel directory walk (`jwalk` or `ignore::WalkParallel` — proposal:
  `jwalk`, simpler and directory-oriented). Only directories are recorded;
  each directory listing yields its markers (`.=`, `..=`, `.@`, `.#`) in the
  same pass: there is nothing else to read.
- Never follows symlinks; stays on the root's filesystem; skips `.korgy/`,
  and names excluded by configuration.
- **Change report**: the new snapshot is built in a temporary table, then
  compared by identifier with the previous one:
  same id, new path → moved/renamed; `..=` not naming the nearest managed
  ancestor → moved outside `gy` (corrected when the identifier is unique,
  **(proposal)**); id missing → deleted; id seen twice → duplicate (§4.1);
  differences in `attr` → metadata changed. The swap happens in one
  transaction.
- **Staleness**: `meta.last_scan`; read commands warn when older than the
  configured threshold, and scan first when no cache exists.
- Directory mtimes are stored to allow a later incremental mode (re-list only
  directories whose mtime changed); v1 always lists every directory.

## 8. Command line

- **Parsing**: `clap` (derive) for everything except `find` expressions.
  - kubectl verbs as subcommands, resources as a value enum with aliases
    (`folder | folders | fo`).
  - Global options: `-o/--output`, `--root`, `--color`, `-v/--verbose`,
    `-q/--quiet`, `--no-headers`.
  - `ls`, `cp`, `mv`, `find` disable clap's `-h` help flag (GNU `-h` wins);
    `--help` stays.
- **`find` expressions**: a small hand-written recursive-descent parser
  (operators `!`, `-a`, `-o`, parentheses, implicit `-a`) producing an AST,
  evaluated during a live walk — `find` reads the filesystem, not the cache,
  and reads each folder's markers as it lists it.
- **References**: `@alias` resolved through the cache, then checked against
  the folder's markers; if the alias is unknown or the folder has moved, `gy`
  rescans before failing (aliases live in the tree, so there is nothing
  smaller to read). Paths resolve relative to the current directory first,
  then to the root.

## 9. File operations

- `cp`/`mv` implement a documented **subset** of GNU behavior, tested
  against GNU coreutils in CI on Linux for the supported options.
- `mv` within a filesystem uses `rename(2)`; across filesystems, copy then
  delete, and only delete after the copy is verified.
- Metadata rules (SPEC §5.7) are applied after the data operation succeeds;
  if they fail, the data operation is not undone but the error says exactly
  what metadata is missing and `gy scan` can repair it.
- `cp` copies data without markers, then gives each copied managed folder its
  markers (new identifier, `..=`, tags) top-down. `mv` renames, then renames
  the moved folder's `..=`; across filesystems, the exact copy keeps every
  marker.
- Not in v1: extended attributes and ACLs (`-a` preserves mode, owner where
  permitted, and timestamps only); documented as a deviation.

## 10. Output

- Commands return typed values (`FolderList`, `FolderDetail`, …) implementing
  `serde::Serialize`; the render layer turns them into:
  - `text`/`wide`: tables (`comfy-table`), terminal-width aware;
  - `json`: `serde_json`, pretty when on a TTY;
  - `yaml`: a maintained `serde` YAML crate (`serde_yaml` is archived;
    choose among its successors at implementation time);
  - `name`: one root-relative path per line.
- Envelope: `apiVersion: korgy/v1alpha1`, `kind`, `items`.
- Colors: `anstream`/`anstyle` (honors `NO_COLOR`, `CLICOLOR_FORCE`, and
  strips colors when not a TTY); one palette module defines the meaning of
  each color.

## 11. Errors and exit codes

- Library: one `korgy::Error` enum (`thiserror`) with a `kind()` used for the
  exit code (SPEC §7).
- Binary: `miette` for rendering — summary, cause chain, hint.
- No panics on user input; `unwrap`/`expect` only where provably safe.

## 12. Testing

- Unit tests per module; table-driven slug tests; `proptest` for slug
  properties and identifier format.
- Filesystem tests on temporary directories (`tempfile`, `assert_fs`),
  including NFD names and, on Linux, non-UTF-8 names.
- CLI tests with `assert_cmd`; output snapshots with `insta`.
- CI matrix: macOS (latest) and Ubuntu (latest), stable Rust and the MSRV.

## 13. Decisions

- Two crates: `korgy` (library) and `korgy-cli` (binary `gy`).
- SQLite (`rusqlite`, bundled) for the cache.
- Metadata lives in the managed folders as empty markers (`.=`, `..=`, `.@`,
  `.#`), not under `.korgy/`; the root is managed and its own parent
  (owner's decision, 2026-12-14).
- The cache is the only index: no `by-id`/`by-tag` views (owner's decision,
  2026-12-14).
- Tags stored and shown in lower case (owner's decision, 2026-12-04).
- Duplicates are resolved by `gy scan --resolve` after confirmation, top-down,
  and each resolution is recorded in `.korgy/log/` (§4.1). `--prune` is gone:
  metadata can no longer be orphaned.
- MSRV: latest stable Rust minus two releases.
- License: BSD-2-Clause, for the project; dependencies must use compatible
  permissive licenses (checked with `cargo deny`).