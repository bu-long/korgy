//! What `gy cp` and `gy mv` share (SPEC §5.7): where each source goes,
//! what to do with an existing target, and GNU backups.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Resolves GNU `SOURCE... DEST`, `-t DIR SOURCE...` and `-T SOURCE DEST`
/// into `(source, target)` pairs.
///
/// - With `target_dir` (`-t`), every argument is a source, copied into it.
/// - With `no_target_dir` (`-T`), there must be exactly one source and
///   `DEST` is the target itself, even if it is a directory.
/// - Otherwise, the last argument is `DEST`: if it is an existing directory
///   each source goes inside it; else there must be one source, and `DEST`
///   is its target.
pub fn targets(
    args: &[PathBuf],
    target_dir: Option<&Path>,
    no_target_dir: bool,
) -> Result<Vec<(PathBuf, PathBuf)>> {
    let bad = |message: String| Error::BadTarget { message };
    if let Some(dir) = target_dir {
        if !dir.is_dir() {
            return Err(bad(format!(
                "target '{}' is not a directory",
                dir.display()
            )));
        }
        if args.is_empty() {
            return Err(bad("missing file operand".into()));
        }
        return args
            .iter()
            .map(|s| Ok((s.clone(), into(dir, s)?)))
            .collect();
    }
    let (dest, sources) = match args.split_last() {
        Some((dest, sources)) if !sources.is_empty() => (dest, sources),
        Some((only, _)) => {
            return Err(bad(format!(
                "missing destination file operand after '{}'",
                only.display()
            )));
        }
        None => return Err(bad("missing file operand".into())),
    };
    if no_target_dir {
        return match sources {
            [source] => Ok(vec![(source.clone(), dest.clone())]),
            _ => Err(bad(format!("extra operand '{}'", sources[1].display()))),
        };
    }
    if dest.is_dir() {
        return sources
            .iter()
            .map(|s| Ok((s.clone(), into(dest, s)?)))
            .collect();
    }
    match sources {
        [source] => Ok(vec![(source.clone(), dest.clone())]),
        _ => Err(bad(format!(
            "target '{}' is not a directory",
            dest.display()
        ))),
    }
}

/// `dir/<last component of source>`.
fn into(dir: &Path, source: &Path) -> Result<PathBuf> {
    // `a/` and `a/.` name `a`; `..` and `/` have no usable name.
    let name = fs::canonicalize(source)
        .ok()
        .and_then(|p| p.file_name().map(OsString::from))
        .or_else(|| source.file_name().map(OsString::from))
        .ok_or_else(|| Error::BadTarget {
            message: format!("cannot use '{}' as a source name", source.display()),
        })?;
    Ok(dir.join(name))
}

/// What to do when the target exists (`-f`, `-i`, `-n`; the last wins).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Overwrite {
    /// Replace it (the default; `-f` also removes a target that cannot be
    /// opened, for `cp`).
    #[default]
    Replace,
    /// Ask first (`-i`).
    Ask,
    /// Never (`-n`).
    Never,
}

/// GNU `--backup=CONTROL`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupControl {
    /// `numbered`/`t`: always `name.~N~`.
    Numbered,
    /// `existing`/`nil` (and `-b`): numbered if numbered backups exist,
    /// else simple.
    Existing,
    /// `simple`/`never`: always `name<SUFFIX>`.
    Simple,
}

impl BackupControl {
    /// Parses a CONTROL word; `none`/`off` mean no backup (`None`).
    pub fn parse(control: &str) -> Result<Option<Self>> {
        Ok(Some(match control {
            "none" | "off" => return Ok(None),
            "numbered" | "t" => Self::Numbered,
            "existing" | "nil" => Self::Existing,
            "simple" | "never" => Self::Simple,
            other => {
                return Err(Error::BadTarget {
                    message: format!(
                        "invalid backup type '{other}': use none, off, numbered, t, existing, nil, simple or never"
                    ),
                });
            }
        }))
    }
}

/// How to back up a target before replacing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub control: BackupControl,
    /// For simple backups (`-S`, default `~`).
    pub suffix: String,
}

impl Backup {
    /// The backup name for `target`.
    pub fn name(&self, target: &Path) -> PathBuf {
        let numbered = |n: u64| {
            let mut name = target.as_os_str().to_owned();
            name.push(format!(".~{n}~"));
            PathBuf::from(name)
        };
        let highest = highest_numbered(target);
        match (self.control, highest) {
            (BackupControl::Numbered, n) => numbered(n.unwrap_or(0) + 1),
            (BackupControl::Existing, Some(n)) => numbered(n + 1),
            (BackupControl::Existing, None) | (BackupControl::Simple, _) => {
                let mut name = target.as_os_str().to_owned();
                name.push(&self.suffix);
                PathBuf::from(name)
            }
        }
    }

    /// Renames `target` to its backup name and returns that name.
    pub fn make(&self, target: &Path) -> Result<PathBuf> {
        let name = self.name(target);
        fs::rename(target, &name).map_err(|source| Error::Io {
            path: target.to_path_buf(),
            source,
        })?;
        Ok(name)
    }
}

/// The highest `N` among `target.~N~` siblings.
fn highest_numbered(target: &Path) -> Option<u64> {
    let base = target.file_name()?.to_str()?;
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::read_dir(dir)
        .ok()?
        .filter_map(|e| {
            let name = e.ok()?.file_name();
            let n = name
                .to_str()?
                .strip_prefix(base)?
                .strip_prefix(".~")?
                .strip_suffix('~')?;
            n.parse::<u64>().ok()
        })
        .max()
}

/// Whether `a` and `b` are the same file (device and inode).
pub fn same_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::metadata(a), fs::metadata(b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
    }
}

/// Whether `target` is `source` or lies inside it (copying or moving a
/// directory into itself).
pub fn inside(source: &Path, target: &Path) -> bool {
    let Ok(source) = fs::canonicalize(source) else {
        return false;
    };
    // The target may not exist yet: canonicalize its nearest existing
    // ancestor and append the rest.
    let mut existing = target.to_path_buf();
    let mut rest = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(OsString::from) else {
            return false;
        };
        rest.push(name);
        if !existing.pop() {
            return false;
        }
    }
    let Ok(mut target) = fs::canonicalize(&existing) else {
        return false;
    };
    for name in rest.iter().rev() {
        target.push(name);
    }
    target.starts_with(&source)
}

pub(crate) fn io_err(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |source| Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn target_resolution() {
        let tmp = TempDir::new().unwrap();
        let t = |s: &str| tmp.path().join(s);
        fs::create_dir(t("dir")).unwrap();
        fs::write(t("a"), "").unwrap();
        fs::write(t("b"), "").unwrap();

        // Into an existing directory.
        assert_eq!(
            targets(&[t("a"), t("b"), t("dir")], None, false).unwrap(),
            [(t("a"), t("dir/a")), (t("b"), t("dir/b"))]
        );
        // To a new name.
        assert_eq!(
            targets(&[t("a"), t("new")], None, false).unwrap(),
            [(t("a"), t("new"))]
        );
        // -t DIR: every argument is a source.
        assert_eq!(
            targets(&[t("a")], Some(&t("dir")), false).unwrap(),
            [(t("a"), t("dir/a"))]
        );
        // -T: the directory itself is the target.
        assert_eq!(
            targets(&[t("a"), t("dir")], None, true).unwrap(),
            [(t("a"), t("dir"))]
        );

        let msg = |r: Result<Vec<(PathBuf, PathBuf)>>| r.unwrap_err().to_string();
        assert!(
            msg(targets(&[t("a"), t("b"), t("new")], None, false)).contains("is not a directory")
        );
        assert!(msg(targets(&[t("a")], None, false)).contains("missing destination"));
        assert!(msg(targets(&[], None, false)).contains("missing file operand"));
        assert!(msg(targets(&[t("a"), t("b"), t("dir")], None, true)).contains("extra operand"));
        assert!(msg(targets(&[t("a")], Some(&t("a")), false)).contains("is not a directory"));
        // `dir/` names `dir`.
        assert_eq!(
            targets(
                &[p(&format!("{}/", t("dir").display())), t("new")],
                None,
                false
            )
            .unwrap()[0]
                .1,
            t("new")
        );
    }

    #[test]
    fn backups() {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("f");
        let simple = Backup {
            control: BackupControl::Simple,
            suffix: "~".into(),
        };
        let numbered = Backup {
            control: BackupControl::Numbered,
            suffix: "~".into(),
        };
        let existing = Backup {
            control: BackupControl::Existing,
            suffix: ".bak".into(),
        };
        let name = |b: &Backup| {
            b.name(&target)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(name(&simple), "f~");
        assert_eq!(name(&numbered), "f.~1~");
        // No numbered backup yet: existing behaves as simple.
        assert_eq!(name(&existing), "f.bak");
        fs::write(tmp.path().join("f.~1~"), "").unwrap();
        fs::write(tmp.path().join("f.~7~"), "").unwrap();
        assert_eq!(name(&numbered), "f.~8~");
        assert_eq!(name(&existing), "f.~8~");

        fs::write(&target, "old").unwrap();
        let made = simple.make(&target).unwrap();
        assert!(!target.exists());
        assert_eq!(fs::read_to_string(made).unwrap(), "old");
    }

    #[test]
    fn backup_controls() {
        assert_eq!(
            BackupControl::parse("t").unwrap(),
            Some(BackupControl::Numbered)
        );
        assert_eq!(
            BackupControl::parse("nil").unwrap(),
            Some(BackupControl::Existing)
        );
        assert_eq!(
            BackupControl::parse("never").unwrap(),
            Some(BackupControl::Simple)
        );
        assert_eq!(BackupControl::parse("off").unwrap(), None);
        assert!(BackupControl::parse("sometimes").is_err());
    }

    #[test]
    fn same_and_inside() {
        let tmp = TempDir::new().unwrap();
        let d = tmp.path().join("d");
        fs::create_dir_all(d.join("sub")).unwrap();
        fs::write(tmp.path().join("f"), "").unwrap();
        assert!(same_file(&tmp.path().join("f"), &tmp.path().join("./f")));
        assert!(!same_file(&tmp.path().join("f"), &d));
        assert!(inside(&d, &d.join("sub/new/deeper")));
        assert!(inside(&d, &d));
        assert!(!inside(&d.join("sub"), &d.join("other")));
        assert!(!inside(&d, &tmp.path().join("d2")));
    }
}
