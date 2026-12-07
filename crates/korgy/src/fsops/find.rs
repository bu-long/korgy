//! The `gy find` expression engine (SPEC §5.7, DESIGN §8).
//!
//! A hand-written recursive-descent parser turns GNU find expressions into
//! an AST, evaluated during a live walk of the filesystem (never the
//! cache). Operators, by decreasing precedence: `( … )`, `!`/`-not`,
//! `-a`/`-and` (implicit between adjacent terms), `-o`/`-or`.
//!
//! Like `gy ls`, identity markers and the root's `.korgy/` are not listed.
//! Entries are visited in name order (GNU uses directory order) so the
//! output is stable.

use std::fs;
use std::path::{Path, PathBuf};

use regex::{Regex, RegexBuilder};

use crate::error::{Error, Result};
use crate::fsops::ls::{self, Entry, Hidden, Kind, SortKey};
use crate::id::{self, Id};
use crate::name::Name;
use crate::query::Matcher;
use crate::root::Root;
use crate::slug::slug;

/// A parsed expression with its global options.
#[derive(Debug, Clone)]
pub struct Expression {
    expr: Expr,
    /// `-maxdepth`: do not descend below this depth (start points are 0).
    pub max_depth: Option<usize>,
    /// `-mindepth`: do not apply tests above this depth.
    pub min_depth: usize,
    /// The first Korgy test used, if any (they need a root).
    pub korgy_test: Option<String>,
}

#[derive(Debug, Clone)]
enum Expr {
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    /// Global options (`-maxdepth`) evaluate to true where they stand.
    True,
    Test(Test),
    Print {
        nul: bool,
    },
    Prune,
}

#[derive(Debug, Clone)]
enum Test {
    /// `-name`/`-iname`: glob on the base name.
    Name(Matcher),
    /// `-path`/`-ipath`: glob on the whole path as printed.
    Path(Matcher),
    /// `-regex`/`-iregex`: regular expression on the whole path, anchored.
    Regex(Regex),
    Type(Kind),
    /// `-mtime`: age in days (rounded down) compared with `n`.
    Mtime(Cmp, i64),
    /// `-mmin`: age in minutes (rounded down) compared with `n`.
    Mmin(Cmp, i64),
    /// `-newer`: modified after this time (Unix seconds).
    Newer(i64),
    /// `-size`: size in `unit` bytes, rounded up, compared with `n`.
    Size(Cmp, u64, u64),
    Empty,
    Tag(Name),
    Alias(Name),
    Id(Id),
    /// `-slug`: the name's slug contains this slug.
    Slug(String),
    HasMeta,
}

/// `+n` (more than), `-n` (less than), `n` (exactly).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cmp {
    Less,
    Equal,
    Greater,
}

impl Cmp {
    fn holds<T: Ord>(self, value: T, n: T) -> bool {
        match self {
            Cmp::Less => value < n,
            Cmp::Equal => value == n,
            Cmp::Greater => value > n,
        }
    }
}

/// Parses an expression. `cwd` resolves `-newer FILE`.
pub fn parse(args: &[String], cwd: &Path) -> Result<Expression> {
    let mut p = Parser {
        args,
        pos: 0,
        cwd,
        max_depth: None,
        min_depth: 0,
        korgy_test: None,
        has_print: false,
    };
    let expr = if args.is_empty() {
        Expr::True
    } else {
        let e = p.or()?;
        if let Some(extra) = p.peek() {
            return Err(syntax(format!("unexpected `{extra}`")));
        }
        e
    };
    // GNU: without an action, -print every entry the expression accepts.
    let expr = if p.has_print {
        expr
    } else {
        Expr::And(Box::new(expr), Box::new(Expr::Print { nul: false }))
    };
    Ok(Expression {
        expr,
        max_depth: p.max_depth,
        min_depth: p.min_depth,
        korgy_test: p.korgy_test,
    })
}

struct Parser<'a> {
    args: &'a [String],
    pos: usize,
    cwd: &'a Path,
    max_depth: Option<usize>,
    min_depth: usize,
    korgy_test: Option<String>,
    has_print: bool,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&str> {
        self.args.get(self.pos).map(String::as_str)
    }

    fn next(&mut self) -> Option<&str> {
        let a = self.args.get(self.pos).map(String::as_str);
        self.pos += 1;
        a
    }

    fn operand(&mut self, test: &str) -> Result<String> {
        self.next()
            .map(str::to_owned)
            .ok_or_else(|| syntax(format!("missing argument to `{test}`")))
    }

    fn or(&mut self) -> Result<Expr> {
        let mut left = self.and()?;
        while matches!(self.peek(), Some("-o" | "-or")) {
            self.pos += 1;
            let right = self.and()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr> {
        let mut left = self.not()?;
        loop {
            match self.peek() {
                Some("-a" | "-and") => self.pos += 1,
                // Implicit -a before anything that starts a term.
                Some(t) if t != "-o" && t != "-or" && t != ")" => {}
                _ => return Ok(left),
            }
            let right = self.not()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
    }

    fn not(&mut self) -> Result<Expr> {
        if matches!(self.peek(), Some("!" | "-not")) {
            self.pos += 1;
            return Ok(Expr::Not(Box::new(self.not()?)));
        }
        self.primary()
    }

    fn primary(&mut self) -> Result<Expr> {
        let Some(token) = self.next().map(str::to_owned) else {
            return Err(syntax("expected an expression".into()));
        };
        let t = token.as_str();
        let test = |test| Ok(Expr::Test(test));
        match t {
            "(" => {
                let e = self.or()?;
                if self.next() != Some(")") {
                    return Err(syntax("missing `)`".into()));
                }
                Ok(e)
            }
            "-print" | "-print0" => {
                self.has_print = true;
                Ok(Expr::Print {
                    nul: t == "-print0",
                })
            }
            "-prune" => Ok(Expr::Prune),
            "-maxdepth" | "-mindepth" => {
                let n = self.operand(t)?;
                let n: usize = n
                    .parse()
                    .map_err(|_| syntax(format!("`{t}` needs a number, not `{n}`")))?;
                if t == "-maxdepth" {
                    self.max_depth = Some(n);
                } else {
                    self.min_depth = n;
                }
                Ok(Expr::True)
            }
            "-name" | "-iname" => {
                let pattern = self.operand(t)?;
                test(Test::Name(Matcher::glob(&pattern, t == "-name")))
            }
            "-path" | "-ipath" => {
                let pattern = self.operand(t)?;
                test(Test::Path(Matcher::glob(&pattern, t == "-path")))
            }
            "-regex" | "-iregex" => {
                let pattern = self.operand(t)?;
                let regex = RegexBuilder::new(&format!("^(?:{pattern})$"))
                    .case_insensitive(t == "-iregex")
                    .build()
                    .map_err(|source| Error::InvalidPattern { pattern, source })?;
                test(Test::Regex(regex))
            }
            "-type" => {
                let kind = match self.operand(t)?.as_str() {
                    "d" => Kind::Dir,
                    "f" => Kind::File,
                    "l" => Kind::Symlink,
                    other => {
                        return Err(syntax(format!(
                            "`-type {other}`: supported types are d, f and l"
                        )));
                    }
                };
                test(Test::Type(kind))
            }
            "-mtime" | "-mmin" => {
                let (cmp, n) = signed(t, &self.operand(t)?)?;
                let n = i64::try_from(n).map_err(|_| syntax(format!("`{t}`: number too large")))?;
                test(if t == "-mtime" {
                    Test::Mtime(cmp, n)
                } else {
                    Test::Mmin(cmp, n)
                })
            }
            "-newer" => {
                let file = self.operand(t)?;
                let path = self.cwd.join(&file);
                let entry = Entry::read(&path, file.into())?;
                test(Test::Newer(entry.mtime))
            }
            "-size" => {
                let arg = self.operand(t)?;
                let (number, unit) = match arg.char_indices().last() {
                    Some((i, c)) if c.is_ascii_alphabetic() => (&arg[..i], c),
                    _ => (arg.as_str(), 'b'),
                };
                let unit = match unit {
                    'b' => 512,
                    'c' => 1,
                    'w' => 2,
                    'k' => 1024,
                    'M' => 1024 * 1024,
                    'G' => 1024 * 1024 * 1024,
                    other => return Err(syntax(format!("`-size`: unknown unit `{other}`"))),
                };
                let (cmp, n) = signed(t, number)?;
                test(Test::Size(cmp, n, unit))
            }
            "-empty" => test(Test::Empty),
            "-tag" | "-alias" => {
                self.korgy(t);
                let raw = self.operand(t)?;
                let name = Name::new(&raw).map_err(|e| syntax(format!("`{t} {raw}`: {e}")))?;
                test(if t == "-tag" {
                    Test::Tag(name)
                } else {
                    Test::Alias(name)
                })
            }
            "-id" => {
                self.korgy(t);
                let raw = self.operand(t)?;
                test(Test::Id(Id::parse(&raw)?))
            }
            "-slug" => {
                // Compares the entry's own name: no root needed.
                let raw = self.operand(t)?;
                test(Test::Slug(slug(&raw)))
            }
            "-has-meta" => {
                self.korgy(t);
                test(Test::HasMeta)
            }
            "-exec" | "-execdir" | "-ok" | "-okdir" => Err(syntax(format!(
                "`{t}` is not supported: gy never executes other programs; pipe -print0 into another tool"
            ))),
            "-delete" | "-printf" => Err(syntax(format!("`{t}` is not supported yet"))),
            _ => Err(syntax(format!("unknown predicate `{t}`"))),
        }
    }

    fn korgy(&mut self, test: &str) {
        if self.korgy_test.is_none() {
            self.korgy_test = Some(test.to_owned());
        }
    }
}

/// Parses `+n`, `-n` or `n`.
fn signed(test: &str, s: &str) -> Result<(Cmp, u64)> {
    let (cmp, digits) = match s.as_bytes().first() {
        Some(b'+') => (Cmp::Greater, &s[1..]),
        Some(b'-') => (Cmp::Less, &s[1..]),
        _ => (Cmp::Equal, s),
    };
    let n = digits.parse().map_err(|_| {
        syntax(format!(
            "`{test}` needs a number like 3, +3 or -3, not `{s}`"
        ))
    })?;
    Ok((cmp, n))
}

fn syntax(message: String) -> Error {
    Error::FindSyntax { message }
}

/// An entry selected by `-print` or `-print0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The path as printed: the starting point joined with the names below.
    pub path: PathBuf,
    /// Whether `-print0` printed it (NUL-terminated).
    pub nul: bool,
    pub entry: Entry,
}

/// What a walk produced.
#[derive(Debug, Default)]
pub struct Walk {
    pub found: Vec<Found>,
    /// Directories that could not be read (path as printed, reason).
    pub errors: Vec<(PathBuf, String)>,
}

/// Walks each starting point (`(as given, filesystem path)`) and evaluates
/// the expression on every entry. `now` is the reference time for
/// `-mtime`/`-mmin` (Unix seconds).
pub fn walk(
    starts: &[(PathBuf, PathBuf)],
    expression: &Expression,
    root: Option<&Root>,
    now: i64,
) -> Result<Walk> {
    if let (Some(test), None) = (&expression.korgy_test, root) {
        return Err(Error::FindNeedsRoot { test: test.clone() });
    }
    let mut walker = Walker {
        expression,
        root,
        now,
        out: Walk::default(),
    };
    for (shown, path) in starts {
        let entry = Entry::read(path, shown.as_os_str().to_owned())?;
        walker.visit(shown, entry, 0);
    }
    Ok(walker.out)
}

struct Walker<'a> {
    expression: &'a Expression,
    root: Option<&'a Root>,
    now: i64,
    out: Walk,
}

/// Per-entry evaluation state.
struct Visit<'a> {
    shown: &'a Path,
    entry: Entry,
    meta_loaded: bool,
    prune: bool,
}

impl Walker<'_> {
    fn visit(&mut self, shown: &Path, entry: Entry, depth: usize) {
        let mut v = Visit {
            shown,
            entry,
            meta_loaded: false,
            prune: false,
        };
        if depth >= self.expression.min_depth {
            let expr = &self.expression.expr;
            self.eval(expr, &mut v);
        }
        let deeper = self.expression.max_depth.is_none_or(|max| depth < max);
        if v.entry.kind != Kind::Dir || v.prune || !deeper {
            return;
        }
        let mut children = match ls::read_dir(&v.entry.path, Hidden::AlmostAll) {
            Ok(children) => children,
            Err(e) => {
                self.out.errors.push((shown.to_path_buf(), e.to_string()));
                return;
            }
        };
        children.retain(|c| !self.hidden(c));
        ls::sort(&mut children, SortKey::Name, false, false);
        for child in children {
            let child_shown = shown.join(&child.name);
            self.visit(&child_shown, child, depth + 1);
        }
    }

    /// Identity markers, and the root's `.korgy/`, are Korgy's own files.
    fn hidden(&self, e: &Entry) -> bool {
        if id::parse_marker(&e.name).is_some() {
            return true;
        }
        match (self.root, e.kind) {
            (Some(root), Kind::Dir) if e.name == crate::root::KORGY_DIR => {
                fs::canonicalize(&e.path).is_ok_and(|p| p == root.korgy_dir())
            }
            _ => false,
        }
    }

    fn eval(&mut self, expr: &Expr, v: &mut Visit<'_>) -> bool {
        match expr {
            Expr::And(a, b) => self.eval(a, v) && self.eval(b, v),
            Expr::Or(a, b) => self.eval(a, v) || self.eval(b, v),
            Expr::Not(a) => !self.eval(a, v),
            Expr::True => true,
            Expr::Prune => {
                v.prune = true;
                true
            }
            Expr::Print { nul } => {
                self.out.found.push(Found {
                    path: v.shown.to_path_buf(),
                    nul: *nul,
                    entry: v.entry.clone(),
                });
                true
            }
            Expr::Test(t) => self.test(t, v),
        }
    }

    fn test(&self, t: &Test, v: &mut Visit<'_>) -> bool {
        let e = &v.entry;
        let base = || {
            v.shown
                .file_name()
                .unwrap_or(v.shown.as_os_str())
                .to_string_lossy()
                .into_owned()
        };
        match t {
            Test::Name(m) => m.matches(&base(), None),
            Test::Path(m) => m.matches(&v.shown.to_string_lossy(), None),
            Test::Regex(r) => r.is_match(&v.shown.to_string_lossy()),
            Test::Type(k) => e.kind == *k,
            Test::Mtime(cmp, n) => cmp.holds((self.now - e.mtime).div_euclid(86_400), *n),
            Test::Mmin(cmp, n) => cmp.holds((self.now - e.mtime).div_euclid(60), *n),
            Test::Newer(t) => e.mtime > *t,
            Test::Size(cmp, n, unit) => cmp.holds(e.size.div_ceil(*unit), *n),
            Test::Empty => match e.kind {
                Kind::File => e.size == 0,
                Kind::Dir => ls::read_dir(&e.path, Hidden::AlmostAll)
                    .is_ok_and(|c| c.iter().all(|c| id::parse_marker(&c.name).is_some())),
                _ => false,
            },
            Test::Tag(name) => {
                self.load_meta(v);
                v.entry.has_tags(std::slice::from_ref(name))
            }
            Test::Alias(name) => {
                self.load_meta(v);
                let wanted = slug(name.as_str());
                !wanted.is_empty() && v.entry.aliases.iter().any(|a| slug(a) == wanted)
            }
            Test::Id(id) => {
                self.load_meta(v);
                v.entry.id.as_ref() == Some(id)
            }
            Test::Slug(s) => !s.is_empty() && slug(&base()).contains(s.as_str()),
            Test::HasMeta => {
                self.load_meta(v);
                !v.entry.aliases.is_empty() || !v.entry.tags.is_empty()
            }
        }
    }

    fn load_meta(&self, v: &mut Visit<'_>) {
        if !v.meta_loaded {
            if let Some(root) = self.root {
                v.entry.load_meta(root);
            }
            v.meta_loaded = true;
        }
    }
}

#[cfg(test)]
mod tests;
