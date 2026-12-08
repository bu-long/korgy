//! `gy completion bash|zsh|fish` (SPEC §5.8): the shell code that makes the
//! shell ask `gy` itself for completions (`COMPLETE=<shell> gy -- …`), so
//! they follow the installed version and include current aliases.

use clap_complete::env::{Bash, EnvCompleter, Fish, Zsh};

use crate::cli::Shell;
use crate::error::CliError;

/// The environment variable the shell sets when asking for completions.
pub const VAR: &str = "COMPLETE";

pub fn run(shell: Shell) -> Result<String, CliError> {
    let completer: &dyn EnvCompleter = match shell {
        Shell::Bash => &Bash,
        Shell::Zsh => &Zsh,
        Shell::Fish => &Fish,
    };
    let mut buf = Vec::new();
    completer
        .write_registration(VAR, "gy", "gy", "gy", &mut buf)
        .map_err(|source| korgy::Error::Io {
            path: "<stdout>".into(),
            source,
        })?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripts_call_gy_back() {
        for shell in [Shell::Bash, Shell::Zsh, Shell::Fish] {
            let script = run(shell).unwrap();
            assert!(script.contains("COMPLETE="), "{shell:?}: {script}");
            assert!(script.contains("gy"), "{shell:?}");
        }
    }
}
