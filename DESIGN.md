# Korgy — design

> v0.3. Implements `SPEC.md` v0.9. Every choice marked
> **(proposal)** is open to discussion; the others follow directly from the spec.

## 1. Principles

- **The filesystem is the truth.** Folders, `.=` markers and `.korgy/byid/`
  are authoritative; the cache is a disposable, per-machine index.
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
        store.rs          # .korgy/byid/ read/write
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
- **Root identity**: `gy init` writes `.korgy/root` containing a
  root identifier (same format as folder identifiers). The cache is keyed by
  this identifier, not by path, so moving or remounting the root keeps its
  cache, and two machines know they hold the same root.
- **Configuration files** (TOML):
  - user: `~/.config/korgy/config.toml` (macOS and Linux) — named roots,
    default output, colors, staleness threshold;
  - root: `.korgy/config.toml` — rules shared by everyone using the root
    (e.g. extra excluded names).
  - Precedence: command-line flag > environment (`KORGY_*`) > user config >
    root config > built-in default. Root config cannot override safety rules.

## 4. Identifiers and the metadata store

- **Generation**: 12 characters from `0-9a-z`, drawn from the OS random number
  generator (`getrandom`). Before use, check that the identifier is unknown to
  the cache and absent from `.korgy/byid/`; regenerate on collision.
- **Assignment** (`gy tag`/`gy alias` on a folder without identifier):
  1. create `.korgy/byid/<id>/` and the attribute files;
  2. create `<folder>/.=<id>` with `O_CREAT|O_EXCL`;
  3. update the cache.
  If step 2 fails, step 1 is rolled back. A crash between steps leaves an
  orphan directory that `gy scan` reports — never a folder pointing to nothing.
- **Attribute files** are created with `O_CREAT|O_EXCL` (idempotent: "already
  exists" is success) and removed with `unlink`. They are never rewritten.
- **Slug identity**: before creating `#Client`, `gy` lists the directory and
  compares slugs, so it never creates `#client` next to `#Client`. Tags are
  written in lower case (`#client`), aliases as typed (SPEC §3.2).

### 4.1 Pruning and the log

- **Pruning** (`gy scan --prune`): after a scan, the identifiers with a
  `.korgy/byid/<id>/` directory but no folder carrying them are orphans.
  With confirmation on a terminal, or `--yes` (required without one), `gy`
  deletes each orphan's **whole metadata directory**, then records it.
  Never automatic: metadata often looks orphaned only because the sync
  tool has not delivered the folder's marker yet.
- **Log**: `.korgy/log/`, inside the root so it travels with it and every
  machine sees what was deleted. One file per entry,
  `<YYYYMMDDTHHMMSSZ>-<random id>.json`: names sort chronologically and two
  machines never write the same file, so synchronization never conflicts.
  Each file holds one JSON object:
  ```json
  {"time":"2026-12-04T10:15:00Z","action":"prune","id":"k3f9x2m7q8ab","removed":["#client","@acme"]}
  ```
  `action` is `prune` for now; other destructive actions will add values.
- **Order**: delete, then log. If the log entry cannot be written, the
  deletion stands and `gy` warns; the cache forgets the identifier's
  attributes either way.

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
         name TEXT, name_slug TEXT, mtime INTEGER, id TEXT)  -- id nullable
  attr(id TEXT, kind TEXT CHECK (kind IN ('alias','tag')),
       value TEXT, slug TEXT, PRIMARY KEY (id, kind, slug))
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
  each directory listing is checked for `.=` entries.
- Never follows symlinks; stays on the root's filesystem; skips `.korgy/`
  (read separately), and names excluded by configuration.
- **Change report**: the new snapshot is built in a temporary table, then
  compared by identifier with the previous one:
  same id, new path → moved/renamed; id missing → deleted (orphaned
  metadata); id seen twice → duplicate; differences in `attr` → metadata
  changed. The swap happens in one transaction.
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
  and looks up metadata in `.korgy/byid/` as needed.
- **References**: `@alias` resolved through the cache (refresh-on-miss: if the
  alias is unknown, rescan the store before failing); paths resolved relative
  to the current directory first, then to the root.

## 9. File operations

- `cp`/`mv` implement a documented **subset** of GNU behavior, tested
  against GNU coreutils in CI on Linux for the supported options.
- `mv` within a filesystem uses `rename(2)`; across filesystems, copy then
  delete, and only delete after the copy is verified.
- Metadata rules (SPEC §5.7) are applied after the data operation succeeds;
  if they fail, the data operation is not undone but the error says exactly
  what metadata is missing and `gy scan` can repair it.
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
- Root identity stored in `.korgy/root`.
- Tags stored and shown in lower case (owner's decision, 2026-12-04).
- `gy scan --prune` deletes orphaned metadata directories after
  confirmation and records each deletion in `.korgy/log/` (owner's
  decision, 2026-12-04; §4.1).
- MSRV: latest stable Rust minus two releases.
- License: BSD-2-Clause, for the project; dependencies must use compatible
  permissive licenses (checked with `cargo deny`).