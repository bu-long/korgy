//! The user configuration (SPEC §5.8, DESIGN §3):
//! `$XDG_CONFIG_HOME/korgy/config.toml`, else `~/.config/korgy/config.toml`
//! (macOS included, as DESIGN §3 says).
//!
//! ```toml
//! current-root = "work"
//! color = "auto"
//! stale-after = "24h"
//!
//! [roots]
//! work = "/Users/me/kdrive/Work"
//! ```
//!
//! Precedence, for each setting: command-line flag, then `KORGY_*`
//! environment variable, then this file, then the built-in default.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::cli::ColorChoice;
use crate::error::CliError;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Config {
    /// The named root used when no `--root` is given (`gy config
    /// use-root`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_root: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<ColorChoice>,
    /// Age after which answers from the cache warn, e.g. `24h`, `7d`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_after: Option<String>,
    /// Named roots: name → absolute path.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roots: BTreeMap<String, PathBuf>,
}

/// Where the user configuration lives, from the environment.
pub fn path(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    env("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|dir| dir.join("korgy").join("config.toml"))
}

/// Reads the configuration; a missing file is an empty configuration.
pub fn load(path: &Path) -> Result<Config, CliError> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(source) => {
            return Err(korgy::Error::Io {
                path: path.to_path_buf(),
                source,
            }
            .into());
        }
    };
    let config: Config = toml::from_str(&text).map_err(|e| CliError::Config {
        path: path.to_path_buf(),
        message: e.message().to_owned(),
    })?;
    config.validate().map_err(|message| CliError::Config {
        path: path.to_path_buf(),
        message,
    })?;
    Ok(config)
}

/// Writes the configuration atomically (a temporary file renamed over
/// the old one), so a crash never leaves it half-written.
pub fn save(path: &Path, config: &Config) -> Result<(), CliError> {
    let io = |source| korgy::Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir).map_err(io)?;
    let text = toml::to_string(config).map_err(|e| CliError::Config {
        path: path.to_path_buf(),
        message: e.to_string(),
    })?;
    let tmp = path.with_extension("toml.tmp");
    let mut file = fs::File::create(&tmp).map_err(io)?;
    file.write_all(text.as_bytes()).map_err(io)?;
    file.sync_all().map_err(io)?;
    fs::rename(&tmp, path).map_err(io)?;
    Ok(())
}

impl Config {
    /// Checks what serde cannot: durations and the current root.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(s) = &self.stale_after {
            parse_duration(s)?;
        }
        for name in self.roots.keys() {
            check_name(name)?;
        }
        if let Some(name) = &self.current_root
            && !self.roots.contains_key(name)
        {
            return Err(format!("current-root '{name}' is not one of [roots]"));
        }
        Ok(())
    }

    /// The path of the current named root, if any.
    pub fn current_root_path(&self) -> Option<&Path> {
        self.current_root
            .as_ref()
            .and_then(|n| self.roots.get(n))
            .map(PathBuf::as_path)
    }

    /// The staleness threshold, if set.
    pub fn stale_after(&self) -> Option<Duration> {
        self.stale_after
            .as_deref()
            .and_then(|s| parse_duration(s).ok())
    }
}

/// Root names: letters, digits, `-` and `_`, as for kubectl contexts.
pub fn check_name(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Ok(())
    } else {
        Err(format!(
            "invalid root name '{name}': use letters, digits, '-' and '_'"
        ))
    }
}

/// `90`, `90s`, `15m`, `24h`, `7d`.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let bad = || format!("invalid duration '{s}': use a number with s, m, h or d, like 24h");
    let (number, unit) = match s.char_indices().last() {
        Some((i, c)) if c.is_ascii_alphabetic() => (&s[..i], c),
        _ => (s, 's'),
    };
    let n: u64 = number.parse().map_err(|_| bad())?;
    let secs = match unit {
        's' => n,
        'm' => n * 60,
        'h' => n * 3600,
        'd' => n * 86_400,
        _ => return Err(bad()),
    };
    Ok(Duration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn location() {
        let env = |vars: &'static [(&'static str, &'static str)]| {
            move |n: &str| {
                vars.iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        assert_eq!(
            path(&env(&[("HOME", "/h")])),
            Some(PathBuf::from("/h/.config/korgy/config.toml"))
        );
        assert_eq!(
            path(&env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "/x")])),
            Some(PathBuf::from("/x/korgy/config.toml"))
        );
        // A relative XDG_CONFIG_HOME is ignored, as the spec says.
        assert_eq!(
            path(&env(&[("HOME", "/h"), ("XDG_CONFIG_HOME", "rel")])),
            Some(PathBuf::from("/h/.config/korgy/config.toml"))
        );
        assert_eq!(path(&env(&[])), None);
    }

    #[test]
    fn round_trip() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("korgy/config.toml");
        assert_eq!(load(&file).unwrap(), Config::default());
        let config = Config {
            current_root: Some("work".into()),
            color: Some(ColorChoice::Never),
            stale_after: Some("7d".into()),
            roots: BTreeMap::from([("work".into(), PathBuf::from("/w"))]),
        };
        save(&file, &config).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "current-root = \"work\"\ncolor = \"never\"\nstale-after = \"7d\"\n\n[roots]\nwork = \"/w\"\n"
        );
        assert_eq!(load(&file).unwrap(), config);
        assert_eq!(config.current_root_path(), Some(Path::new("/w")));
        assert_eq!(config.stale_after(), Some(Duration::from_secs(7 * 86_400)));
    }

    #[test]
    fn invalid_files_are_reported() {
        let tmp = TempDir::new().unwrap();
        let file = tmp.path().join("config.toml");
        for (content, expected) in [
            ("color = \"sometimes\"", "unknown variant"),
            ("stale-after = \"soon\"", "invalid duration"),
            ("current-root = \"x\"", "not one of [roots]"),
            ("[roots]\n\"a b\" = \"/x\"", "invalid root name"),
            ("not toml", ""),
        ] {
            fs::write(&file, content).unwrap();
            let err = load(&file).unwrap_err().to_string();
            assert!(
                err.contains("config.toml") && err.contains(expected),
                "{content}: {err}"
            );
        }
    }

    #[test]
    fn durations() {
        for (s, secs) in [
            ("90", 90),
            ("90s", 90),
            ("15m", 900),
            ("24h", 86_400),
            ("7d", 604_800),
        ] {
            assert_eq!(parse_duration(s), Ok(Duration::from_secs(secs)), "{s}");
        }
        for s in ["", "h", "5w", "-1h", "1.5h"] {
            assert!(parse_duration(s).is_err(), "{s}");
        }
    }
}
