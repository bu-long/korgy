//! `gy config view | set | unset | get-roots | use-root` (SPEC §5.8).

use std::fs;
use std::path::PathBuf;

use korgy::root::Root;

use super::{Context, Output};
use crate::cli::{ColorChoice, ConfigAction, OutputFormat};
use crate::config::{self, Config, check_name, parse_duration};
use crate::error::CliError;

#[derive(Debug)]
pub enum ConfigOutput {
    /// The file as it is.
    View { path: PathBuf, text: String },
    /// What changed, in words.
    Done(String),
    /// The named roots.
    Roots {
        rows: Vec<RootRow>,
        format: OutputFormat,
        no_headers: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct RootRow {
    pub name: String,
    pub path: PathBuf,
    pub current: bool,
}

/// Settings `gy config set` knows.
const KEYS: &str = "color, stale-after, current-root, roots.NAME";

pub fn run(ctx: &Context, action: ConfigAction) -> Result<Output, CliError> {
    let path = ctx.config_path.clone().ok_or_else(|| {
        CliError::ConfigUsage("cannot find the configuration: HOME is not set".into())
    })?;
    let mut cfg = config::load(&path)?;
    let usage = |m: String| CliError::ConfigUsage(m);

    let done = match action {
        ConfigAction::View => {
            let text = fs::read_to_string(&path).unwrap_or_default();
            return Ok(Output::Config(ConfigOutput::View { path, text }));
        }
        ConfigAction::GetRoots(list) => {
            let rows = cfg
                .roots
                .iter()
                .map(|(name, p)| RootRow {
                    name: name.clone(),
                    path: p.clone(),
                    current: cfg.current_root.as_deref() == Some(name),
                })
                .collect();
            return Ok(Output::Config(ConfigOutput::Roots {
                rows,
                format: list.output,
                no_headers: list.no_headers,
            }));
        }
        ConfigAction::UseRoot { name } => {
            if !cfg.roots.contains_key(&name) {
                return Err(usage(format!(
                    "no root named '{name}'; add it with `gy config set roots.{name} PATH`"
                )));
            }
            cfg.current_root = Some(name.clone());
            format!("now using root '{name}'")
        }
        ConfigAction::Set { key, value } => set(ctx, &mut cfg, &key, &value)?,
        ConfigAction::Unset { key } => unset(&mut cfg, &key)?,
    };
    config::save(&path, &cfg)?;
    Ok(Output::Config(ConfigOutput::Done(done)))
}

fn set(ctx: &Context, cfg: &mut Config, key: &str, value: &str) -> Result<String, CliError> {
    let usage = |m: String| CliError::ConfigUsage(m);
    match key {
        "color" => {
            let choice = match value {
                "auto" => ColorChoice::Auto,
                "always" => ColorChoice::Always,
                "never" => ColorChoice::Never,
                _ => {
                    return Err(usage(format!(
                        "invalid color '{value}': use auto, always or never"
                    )));
                }
            };
            cfg.color = Some(choice);
        }
        "stale-after" => {
            parse_duration(value).map_err(usage)?;
            cfg.stale_after = Some(value.to_owned());
        }
        "current-root" => {
            if !cfg.roots.contains_key(value) {
                return Err(usage(format!("no root named '{value}'")));
            }
            cfg.current_root = Some(value.to_owned());
        }
        _ => {
            let Some(name) = key.strip_prefix("roots.") else {
                return Err(usage(format!("unknown setting '{key}': use {KEYS}")));
            };
            check_name(name).map_err(usage)?;
            // Stored absolute and resolved, and it must be a Korgy root.
            let root = Root::open(&ctx.cwd.join(value))?;
            cfg.roots.insert(name.to_owned(), root.path().to_path_buf());
            return Ok(format!("root '{name}' is {}", root.path().display()));
        }
    }
    Ok(format!("{key} set to {value}"))
}

fn unset(cfg: &mut Config, key: &str) -> Result<String, CliError> {
    let usage = |m: String| CliError::ConfigUsage(m);
    match key {
        "color" => cfg.color = None,
        "stale-after" => cfg.stale_after = None,
        "current-root" => cfg.current_root = None,
        _ => {
            let Some(name) = key.strip_prefix("roots.") else {
                return Err(usage(format!("unknown setting '{key}': use {KEYS}")));
            };
            if cfg.roots.remove(name).is_none() {
                return Err(usage(format!("no root named '{name}'")));
            }
            // The current root cannot point to nothing.
            if cfg.current_root.as_deref() == Some(name) {
                cfg.current_root = None;
                return Ok(format!("root '{name}' removed; no current root any more"));
            }
            return Ok(format!("root '{name}' removed"));
        }
    }
    Ok(format!("{key} unset"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::ListArgs;
    use crate::cmd::STALE_AFTER;
    use korgy::ErrorKind;
    use tempfile::TempDir;

    struct Fixture {
        _tmp: TempDir,
        ctx: Context,
        base: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = TempDir::new().unwrap();
        let base = fs::canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(base.join("work")).unwrap();
        Root::init(&base.join("work")).unwrap();
        fs::create_dir_all(base.join("plain")).unwrap();
        let ctx = Context {
            cwd: base.clone(),
            home: Some(base.clone()),
            root: None,
            named_root: None,
            config_path: Some(base.join("config/korgy/config.toml")),
            cache_home: None,
            stale_after: STALE_AFTER,
            prompt: None,
        };
        Fixture {
            _tmp: tmp,
            ctx,
            base,
        }
    }

    impl Fixture {
        fn run(&self, action: ConfigAction) -> Result<ConfigOutput, CliError> {
            match run(&self.ctx, action)? {
                Output::Config(c) => Ok(c),
                other => panic!("unexpected output {other:?}"),
            }
        }

        fn set(&self, key: &str, value: &str) -> Result<ConfigOutput, CliError> {
            self.run(ConfigAction::Set {
                key: key.into(),
                value: value.into(),
            })
        }

        fn config(&self) -> Config {
            config::load(self.ctx.config_path.as_ref().unwrap()).unwrap()
        }
    }

    fn done(o: ConfigOutput) -> String {
        match o {
            ConfigOutput::Done(m) => m,
            other => panic!("not done: {other:?}"),
        }
    }

    #[test]
    fn named_roots() {
        let fx = fixture();
        let msg = done(fx.set("roots.work", "work").unwrap());
        assert_eq!(
            msg,
            format!("root 'work' is {}", fx.base.join("work").display())
        );
        assert_eq!(
            done(
                fx.run(ConfigAction::UseRoot {
                    name: "work".into()
                })
                .unwrap()
            ),
            "now using root 'work'"
        );
        let cfg = fx.config();
        assert_eq!(cfg.current_root.as_deref(), Some("work"));
        assert_eq!(
            cfg.current_root_path(),
            Some(fx.base.join("work").as_path())
        );

        let roots = fx
            .run(ConfigAction::GetRoots(ListArgs {
                output: OutputFormat::Text,
                no_headers: false,
            }))
            .unwrap();
        assert!(
            matches!(&roots, ConfigOutput::Roots { rows, .. } if rows == &[RootRow {
                name: "work".into(),
                path: fx.base.join("work"),
                current: true,
            }])
        );

        // Only Korgy roots, only valid names, only known roots.
        assert!(fx.set("roots.plain", "plain").is_err());
        assert_eq!(
            fx.set("roots.a b", "work").unwrap_err().kind(),
            ErrorKind::Usage
        );
        assert!(
            fx.run(ConfigAction::UseRoot {
                name: "nope".into()
            })
            .is_err()
        );

        // Removing the current root clears current-root.
        let msg = done(
            fx.run(ConfigAction::Unset {
                key: "roots.work".into(),
            })
            .unwrap(),
        );
        assert!(msg.contains("no current root any more"), "{msg}");
        assert_eq!(fx.config(), Config::default());
    }

    #[test]
    fn settings() {
        let fx = fixture();
        done(fx.set("color", "never").unwrap());
        done(fx.set("stale-after", "7d").unwrap());
        let cfg = fx.config();
        assert_eq!(cfg.color, Some(ColorChoice::Never));
        assert_eq!(cfg.stale_after.as_deref(), Some("7d"));
        assert!(fx.set("color", "sometimes").is_err());
        assert!(fx.set("stale-after", "soon").is_err());
        let err = fx.set("editor", "vi").unwrap_err().to_string();
        assert!(err.contains("unknown setting 'editor'"), "{err}");

        done(
            fx.run(ConfigAction::Unset {
                key: "color".into(),
            })
            .unwrap(),
        );
        assert_eq!(fx.config().color, None);
        match fx.run(ConfigAction::View).unwrap() {
            ConfigOutput::View { text, .. } => assert_eq!(text, "stale-after = \"7d\"\n"),
            other => panic!("{other:?}"),
        }
    }
}
