# Korgy — specification (requirements)

> Draft v1.0. Project **Korgy**, repository `korgy`, command `gy`.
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

The root folder is itself managed (§3.1): it carries its own identifier, the
**root identifier**, and is its own parent. `.korgy/` holds settings shared by
everyone using the root (`.korgy/config.toml`) and the log of corrections made
by `gy scan` (`.korgy/log/`); it is synchronized like any other folder. It
**never** holds the local cache (§6), which lives in the user's cache directory.

Non-goals (v1): synchronization, network access, cloud-provider features
(sharing, versions, trash), anything about individual files (not yet
specified), marker kinds other than aliases and tags.

## 2. Platforms

macOS and Linux. Single binary, no runtime dependencies.

## 3. Metadata conventions

### 3.1 Markers

A **managed folder** carries its metadata itself, as empty hidden files whose
**names** hold the values:

| Marker | Meaning | Example |
|---|---|---|
| `.=<id>` | The folder's stable identifier. | `.=k3f9x2m7q8ab` |
| `..=<id>` | The identifier of its parent: its nearest managed ancestor. | `..=0uqbvw76n5mf` |
| `.@<alias>` | The folder is also known as `<alias>`. | `.@acme` |
| `.#<tag>` | The folder carries tag `<tag>`. | `.#client` |

```
kdrive/                   # the root
  .korgy/                 # shared settings, log
  .=0uqbvw76n5mf          # the root identifier
  ..=0uqbvw76n5mf         # the root is its own parent
  Clients/                # not managed: no marker
    ACME/
      .=k3f9x2m7q8ab
      ..=0uqbvw76n5mf     # nearest managed ancestor: the root
      .@acme
      .#client
      2026/
        .=p2x8q5n1m4ab
        ..=k3f9x2m7q8ab   # nearest managed ancestor: ACME
        .#archived
```

Identifiers:
- Identifiers let references and the cache follow a folder independently of
  its path, so renames and moves done outside `gy` do not break them.
- Format: 12 characters from `0-9a-z` (≈ 62 bits). Lower case only, because
  macOS and Windows filesystems are case-insensitive.
- A folder is **managed** when it has a `.=` marker. `gy` makes a folder managed
  when it first stores metadata about it (not every folder), writing `.=` and
  `..=`; `gy init` makes the root managed.
- At most one `.=` and one `..=` per managed folder; several is an error
  reported by `gy scan`.
- `..=` names the **nearest managed ancestor**; unmanaged folders in between do
  not count. Moving a folder changes only its own `..=`: its children's parent
  keeps its identifier. `..=` is what lets `gy` tell a copy from a move made
  outside it, on any machine, without the cache (§3.2).

Attributes:
- One file per value, so concurrent edits from several machines or people
  touch different files and sync without conflicts.
- Alias and tag identity is their **slug** (§3.3): `.#Client`, `.#client` and
  `.#CLIENT` are the same tag; `.@Équipe Rouge` and `.@equipe-rouge` are the
  same alias. `gy` writes **tags in lower case** (`gy tag folder x Client`
  creates `.#client`) and aliases as the user typed them. Tags are always shown
  in lower case, including tag files created by hand with capitals.
- Allowed names: non-empty; no `/`, NUL or control characters; no leading or
  trailing whitespace. `gy` refuses `:` and the characters forbidden on
  Windows (`\ * ? " < > |`) so the tree stays portable.
- Aliases should be unique (by slug) within a root; `gy` detects and reports
  duplicates (§5.5) and never picks one silently.
- Markers created by hand are valid (`touch '.#client'` — note the quotes: an
  unquoted word starting with `#` is a shell comment).

All markers:
- Markers are **empty**: their value is in their name, so `gy` creates,
  renames or removes them and **never writes content** into them. Content found
  in a marker is reserved for future use and preserved.
- A marker is a **regular file**: a symbolic link or directory named like one
  (such as an editor's `.#file` lock link) is not a marker. Markers are never
  listed by `gy ls` or `gy find`, even with `-a`.
- In user folders, `gy` writes only these markers (and the data `gy cp` and
  `gy mv` are asked to copy or move).

### 3.2 Moves, copies and duplicates

- **Moves keep identity:** the markers travel with the folder, whatever moves
  it (Finder, a sync tool, `gy mv`). After a move made outside `gy`, the
  folder's `..=` may name its old parent; `gy scan` corrects it (§5.6).
- **Copies made outside `gy`** (Finder, `cp -R`, a sync tool) carry the same
  markers: the copied folder and every managed folder inside it now share
  their identifiers with the originals (**duplicates**), and the aliases are
  duplicated too.
- **Telling the copy from the original:** the original is the folder whose
  `..=` names its actual nearest managed ancestor and, when the local cache
  knows the identifier, the one at the path it last recorded; the other is the
  copy. When these disagree or cannot decide, the user designates the
  original.
- **Resolving a duplicate** gives the copy a new identifier, and so does every
  managed folder inside it, each `..=` naming its new parent; the copy keeps
  its tags and loses its aliases, which would no longer be unique *(proposal:
  as `gy cp`)*.
- **Never silently:** `gy scan` reports duplicates and which folder looks like
  the copy; `gy scan --resolve` resolves them after confirmation (§5.6). A
  move delivered by a sync tool can look like a copy for a moment (the new
  location arrives before the old one is deleted), so `--resolve` acts only on
  duplicates already present at the previous scan. Each resolution is recorded
  in `.korgy/log/`.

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
- **moved or renamed** folders (a known identifier found at a new path, or a
  `..=` that no longer names the folder's nearest managed ancestor);
- **deleted** folders (a known identifier no longer found);
- **copied** folders (duplicate identifiers, §3.2), with the folder that looks
  like the copy;
- **new** or removed markers, alias conflicts, marker problems (several `.=`
  or `..=`, invalid identifiers).

`gy scan` corrects the `..=` of a folder moved outside `gy` when its identifier
is not duplicated (a rename of that marker, reported) *(proposal)*.
`--full` rebuilds the cache from scratch (no change report);
`--resolve` resolves duplicates (§3.2) after confirmation (`--yes` skips it,
and is required without a terminal), only those already present at the
previous scan; `--keep <REF>` designates the original when `gy` cannot decide.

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
Korgy behavior: a copied managed folder gets a **new identifier**, and so does
every managed folder inside it, each `..=` naming its new parent; tags are
copied, aliases are **not** (they would no longer be unique).
`--no-meta` copies no markers at all; `--copy-aliases` copies aliases with a
suffix or fails on conflict.

#### `gy mv [OPTION]... SOURCE... DEST`
GNU options: `-i`, `-n`, `-f`, `-u`, `-v`, `-t DIR`, `-T`,
`--backup[=CONTROL]`, `-b`, `-S SUFFIX`.
Korgy behavior: the markers move with the folder, so metadata is unaffected;
`gy mv` renames the folder's `..=` to name its new nearest managed ancestor.
Across roots, aliases are checked against the destination root first (a
conflict refuses the move). Moved out of every root, the folder keeps its
markers, so its metadata comes back if it returns to a root.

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
- Metadata lives in the managed folders (§3.1), not under `.korgy/`: it
  travels with every move and copy, whatever tool makes it (owner's decision,
  2026-12-14).
- The local cache is the only index; no `by-id`/`by-tag` views (owner's
  decision, 2026-12-14).

## 10. Open questions

1. Individual files: not yet discussed.
2. Other marker kinds (description, favorite, archived…): later.