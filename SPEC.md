# Korgy — specification (requirements)

> Draft v0.9. Project **Korgy**, repository `korgy`, command `gy`.
> This document states *what* `gy` does. Architecture and implementation
> choices belong to a separate design document.

## 1. Purpose and scope

`gy` searches and organizes folders inside a **local root folder** (e.g. a
directory kept in sync with a cloud drive by rclone). It is storage-neutral: it
only sees an ordinary filesystem, and all the metadata it manages is stored as
ordinary files inside that tree, so it travels with any sync tool.

v1 scope: folders — search, aliases, tags, stable identifiers, inspection.

**`gy` never executes other programs**: no command runs a host binary, a
shell, or a hook, whatever its options.

### 1.1 Root

A root is a directory containing a **`.korgy/` directory**. `gy` finds its root
by walking up from the current directory to the nearest ancestor containing
`.korgy/` (as `git` finds `.git/`). `--root <PATH>` and named roots in the user
configuration override discovery, so `gy` also works from outside the tree.
`gy init [PATH]` creates `.korgy/`.

`.korgy/` holds settings shared by everyone using the root (e.g. naming rules)
and is synchronized like any other folder. It **never** holds the local cache
(§6), which lives in the user's cache directory.

Non-goals (v1): synchronization, network access, cloud-provider features
(sharing, versions, trash), anything about individual files (not yet
specified), marker kinds other than aliases and tags.

## 2. Platforms

macOS and Linux. Single binary, no runtime dependencies.

## 3. Metadata conventions

### 3.1 Identity marker

The only Korgy file inside a user folder is its **identity marker**:

| Marker | Meaning | Example |
|---|---|---|
| `.=<id>` | The folder's stable identifier. | `Clients/ACME/.=k3f9x2m7q8ab` |

- Identifiers let metadata refer to a folder independently of its path, so
  renames and moves done outside `gy` do not break references.
- Format: 12 characters from `0-9a-z` (≈ 62 bits). Lower case only, because
  macOS and Windows filesystems are case-insensitive and identifiers are used
  as directory names under `.korgy/`.
- `gy` assigns an identifier to a folder when it first stores metadata about it
  (not to every folder).
- At most one `.=` marker per folder; several is an error reported by `gy scan`.
- The marker file is empty; `gy` preserves any content it finds.
- **Duplicates** — the same identifier in two folders, typically after a copy
  made outside `gy` — are detected by `gy scan`, never resolved silently: `gy`
  asks which folder keeps the identifier (or follows `--keep <REF>`) and
  assigns a new one to the other, copying the metadata or not (`--copy-meta`).
- An identifier whose folder has disappeared leaves its metadata **orphaned**;
  `gy scan` reports it and `gy scan --prune` removes it after confirmation.

### 3.2 Metadata store

Metadata lives under the root's `.korgy/` directory, **one directory per
folder identifier**, holding one attribute file per value:

```
.korgy/
  byid/
    k3f9x2m7q8ab/
      @acme          # alias
      #client        # tag
      #archived      # tag
  log/               # deletions made by `gy scan --prune` (§5.6)
    20261204T101500Z-0uqbvw76n5mf.json
```

| Attribute file | Meaning |
|---|---|
| `@<alias>` | The folder is also known as `<alias>`. |
| `#<tag>` | The folder carries tag `<tag>`. |

Rules:
- One file per value, so concurrent edits from several machines or people
  touch different files and sync without conflicts.
- Attribute files are **empty** in v1; their content is reserved for future
  use and must be preserved.
- Alias and tag identity is their **slug** (§3.3): `#Client`, `#client` and
  `#CLIENT` are the same tag; `@Équipe Rouge` and `@equipe-rouge` are the same
  alias. `gy` writes **tags in lower case** (`gy tag folder x Client` creates
  `#client`) and aliases as the user typed them. Tags are always shown in
  lower case, including tag files created by hand with capitals.
- Allowed names: non-empty; no `/`, NUL or control characters; no leading or
  trailing whitespace. `gy` refuses `:` and the characters forbidden on
  Windows (`\ * ? " < > |`) so the tree stays portable.
- Aliases should be unique (by slug) within a root; `gy` detects and reports
  duplicates (§5.5) and never picks one silently.
- Attribute files created by hand are valid
  (`touch '.korgy/byid/k3f9x2m7q8ab/#client'` — note the quotes: an unquoted
  word starting with `#` is a shell comment).
- `gy` never writes outside `.korgy/` except to create or remove `.=` markers.

### 3.3 Slugs

Names, aliases, tags and queries are compared through their **slug** by
default. The slug of a string is computed as follows:

1. Unicode NFKD decomposition, then removal of combining marks
   (`é` → `e`, `ç` → `c`); this also absorbs the NFD/NFC difference between
   macOS and other systems.
2. Full case folding (`É` → `é` → `e`, `ß` → `ss`).
3. Fixed transliteration of letters that do not decompose:
   `œ` → `oe`, `æ` → `ae`, `ø` → `o`, `ł` → `l`, `đ` → `d`, `þ` → `th`.
   Other scripts are **kept as they are** (no transliteration of Greek,
   Cyrillic, CJK…).
4. Every run of characters that are not Unicode letters or digits becomes a
   single `-`; leading and trailing `-` are removed.

Examples: `Rapport Q3 (final)` → `rapport-q3-final`;
`Cœur d'Équipe` → `coeur-d-equipe`; `client_ACME` → `client-acme`.

An empty slug (e.g. a name made only of punctuation) never matches.

## 4. Command-line grammar

Modelled on `kubectl`: `gy <verb> <resource> [ARGS] [FLAGS]`.

- Resources: `folder` (also `folders`, short `fo`), `tag`/`tags`,
  `alias`/`aliases`.
- Folder references (`<REF>`) accepted wherever a folder is expected:
  - a path relative to the root (`Clients/ACME`) or absolute inside it;
  - an alias prefixed with `@` (`@acme`) — error if ambiguous.
- Tags are **never** written with a leading `#` on the command line: in POSIX
  shells a word starting with `#` begins a comment. Tags are passed as plain
  words or with `-t/--tag`.

### 4.1 Output: `-o, --output`

| Format | Content |
|---|---|
| `text` (default) | Table with the essential columns. |
| `wide` | `text` plus additional columns. |
| `json`, `yaml` | Structured, stable, versioned schema (`apiVersion`, `kind`, `items`). |
| `name` | One root-relative path per line, for scripting (`cd "$gyroot/$(gy get folder acme -o name)"`). |

Common flags: `--no-headers`, `--sort-by <column>`, `--color auto|always|never`.

## 5. Commands

### 5.1 `gy get folder [QUERY]` — the main search command

Lists folders whose **name, any alias or any tag** matches `QUERY`. Without
`QUERY`, lists all folders (subject to filters).

Matching, by default:
- **slugged**: the slug of `QUERY` is compared with the slugs of the name,
  aliases and tags (§3.3) — so `gy get folder "equipe rouge"` finds
  `Équipe_Rouge/`;
- **substring**: the query slug may occur anywhere in the target slug;
- **literal**: no metacharacters are interpreted.

Flags:
- `--exact`, `--prefix`, `--suffix` — change the match position (mutually exclusive);
- `--glob`, `--regex` — interpret `QUERY` as a pattern, matched against the
  raw names after NFC normalization, case-insensitively unless `-I`
  (slugging would destroy the pattern's metacharacters); mutually exclusive
  with each other and with the position flags;
- `--no-slug` — compare the raw names after Unicode NFC normalization only;
- `-I, --case-sensitive` — implies `--no-slug`;
- `--match-on name,alias,tag` — restrict what `QUERY` is compared with
  (default: all three);
- `-t, --tag TAG` — only folders carrying `TAG` themselves (slug equality,
  not substring; tags are **not inherited** by descendants); repeatable, all
  must match;
- `--under <REF>` — restrict the search to a subtree;
- `--max-depth N`.

Columns — `text`: NAME, PATH, ALIASES, TAGS. `wide` adds MODIFIED, ITEMS
(direct children), MATCHED (`name`, `alias` or `tag`, and which value).

### 5.2 `gy describe folder <REF>`
Detail view: root-relative and absolute path, aliases, tags, direct
sub-folders and file counts, last modification, alias conflicts if any.

### 5.3 `gy tag folder <REF> TAG... [TAG-...]`
Adds tags; a trailing `-` removes one (`gy tag folder @acme client archived-`),
as `kubectl label`. Idempotent. `--dry-run` shows the marker files that would
be created or removed.

### 5.4 `gy alias folder <REF> ALIAS... [ALIAS-...]`
Same as `tag`, for aliases. Refuses an alias whose slug is already used
elsewhere in the root unless `--force`.

### 5.5 `gy get tags`, `gy get aliases`
List every tag (with folder count) or alias (with its folder). `gy get aliases`
flags duplicates. `-o` applies.

### 5.6 `gy scan`
Compares the filesystem with the local cache (§6) and updates the cache.
Reports changes made outside Korgy:
- **moved or renamed** folders (a known identifier found at a new path);
- **deleted** folders (a known identifier no longer found → orphaned metadata);
- **copied** folders (duplicate identifiers, §3.1);
- **new** or removed attribute files in `.korgy/byid/`, alias conflicts.

`--full` rebuilds the cache from scratch (no change report);
`--prune` deletes orphaned metadata (the whole `.korgy/byid/<id>/` directory
of each identifier no folder carries) after confirmation (`--yes` skips it,
and is required without a terminal), and records each deletion in
`.korgy/log/`, one file per entry.

### 5.7 File-system commands: `gy ls`, `gy cp`, `gy mv`, `gy find`

Familiar commands that understand Korgy metadata. Their options follow GNU
coreutils / findutils, so muscle memory carries over.

**Option rule.** In these four commands, short options keep their **GNU
meaning**; Korgy-specific options are long-only. Consequences:
`gy ls -t` sorts by time (tags: `--tag`), `gy cp -t DIR` is the target
directory, `gy ls -h` means human-readable sizes (help: `--help`), and GNU's
`ls -o`/`-g` are not supported — `-o` is the Korgy output format (§4.1) in
every command.

Folder references (`@alias`, root-relative paths) work wherever a path is
expected. Files are listed and handled, but carry no Korgy metadata in v1.

#### `gy ls [OPTION]... [REF]...`
GNU options: `-a`, `-A`, `-d`, `-l`, `-h`, `--si`, `-R`, `-r`, `-t`, `-S`,
`-X`, `-v`, `-1`, `-F`/`--classify`, `--group-directories-first`,
`--color`, `--time-style`.
Korgy: `--tag TAG` (filter), `--show-meta` (alias and tag columns; implied by
`-l`), `--id` (identifier column).

#### `gy cp [OPTION]... SOURCE... DEST`
GNU options: `-r`/`-R`, `-a`, `-p`/`--preserve`, `-i`, `-n`, `-f`, `-u`,
`-v`, `-t DIR`, `-T`, `--backup[=CONTROL]`, `-b`, `-S SUFFIX`.
Korgy behavior: a copied folder gets a **new identifier**; its tags are
copied, its aliases are **not** (they would no longer be unique).
`--no-meta` copies no metadata; `--copy-aliases` copies aliases with a suffix
or fails on conflict.

#### `gy mv [OPTION]... SOURCE... DEST`
GNU options: `-i`, `-n`, `-f`, `-u`, `-v`, `-t DIR`, `-T`,
`--backup[=CONTROL]`, `-b`, `-S SUFFIX`.
Korgy behavior: within a root, the identifier moves with the folder, so
metadata is unaffected. Across roots, `gy mv` moves the metadata into the
destination root's `.korgy/` (checking alias conflicts there). Moving a folder
out of every root warns that its metadata stays behind, orphaned.

#### `gy find [STARTING-POINT]... [EXPRESSION]`
GNU tests and actions: `-name`, `-iname`, `-path`, `-ipath`, `-regex`,
`-iregex`, `-type d|f|l`, `-maxdepth`, `-mindepth`, `-mtime`, `-mmin`,
`-newer`, `-size`, `-empty`, `-prune`, operators `!`/`-not`, `-a`, `-o`,
`( … )`, actions `-print`, `-print0`.
Korgy tests: `-tag TAG`, `-alias ALIAS`, `-id ID`, `-slug TEXT` (slug
substring, §3.3), `-has-meta`.
Not in v1: `-delete`, `-printf`. Never: `-exec`, `-execdir`, `-ok`, `-okdir`
(see §1). To act on results, pipe `-print0` into another tool.

`gy get folder` remains the search command for everyday use (slug matching,
tables, `-o`); `gy find` is the precise, scriptable tool.

### 5.8 Utilities
- `gy config view | set <key> <value> | get-roots | use-root <NAME>` — named
  roots, `kubectl config`-style.
- `gy init [PATH]` — create `.korgy/` and make `PATH` a root.
- `gy completion zsh|bash|fish` — completions, including folder references and
  aliases.
- `gy version`.

## 6. Local cache

- `gy` may maintain a local cache database to answer queries quickly on large
  trees. The **filesystem is the source of truth**; the cache is disposable
  and rebuildable with `gy scan --full`.
- Changes made through `gy` update the filesystem and the cache together.
- The cache records, for each identifier, the last path where it was seen.
  This per-machine snapshot is what lets `gy scan` detect changes made
  elsewhere (Finder, a colleague, the sync tool, `touch`). It is **not** stored
  under `.korgy/`: a synchronized snapshot would carry one machine's view to
  every other machine. If the cache is missing, `gy` scans before answering; if it is
  older than a configurable age, `gy` answers and warns that results may be
  stale.
- Performance target: `gy get folder` answers in under 200 ms on a cached
  tree of 100 000 folders.

## 7. Output and UX

- Colors by default on a TTY; consistent meaning (folders, aliases, tags,
  matches highlighted in results, warnings, errors); never the only carrier
  of meaning. Respect `NO_COLOR` and `CLICOLOR_FORCE`.
- Tables adapt to terminal width (truncate long cells with an ellipsis,
  never wrap rows).
- Structured output on stdout, diagnostics on stderr.
- Errors: one-line summary, cause, hint when known.
- Exit codes: 0 success, 1 error, 2 usage error, 3 not found,
  4 ambiguous reference, 5 conflict.
- Destructive or bulk changes ask for confirmation on a TTY; `--yes` skips it.

## 8. Quality

- Tests for slugging (table-driven, including French, German and non-Latin
  names), matching semantics (substring, positions, glob, regex, `--no-slug`), marker parsing and validation, reference resolution, output
  formats (snapshot tests).
- Formatting, linting and tests in CI on macOS and Linux.
- License: BSD-2-Clause.

## 9. Decisions

- Tags apply only to the folder that holds the marker; they are not inherited.
  Selecting descendants is the job of display and action commands.
- Short resource name for folders: `fo`.
- No shell integration (no `gy cd`).

## 10. Open questions

1. Individual files: not yet discussed.
2. Other marker kinds (description, favorite, archived…): later.