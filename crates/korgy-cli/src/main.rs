//! `gy`: command line for Korgy.

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::{CommandFactory, Parser};

use cli::ColorChoice;
use error::CliError;

mod cli;
mod cmd;
mod complete;
mod config;
mod error;
mod render;

fn main() -> ExitCode {
    // When the shell asks for completions (COMPLETE=<shell>, set by the
    // code `gy completion` prints), answer and exit.
    clap_complete::CompleteEnv::with_factory(cli::Cli::command)
        .var(cmd::completion::VAR)
        .complete();
    let cli = cli::Cli::parse();
    let env = |name: &str| std::env::var(name).ok();

    // The user configuration first: it can set the colors of everything,
    // errors about itself included (which then use the default).
    let config_path = config::path(&env);
    let loaded = config_path
        .as_deref()
        .map_or_else(|| Ok(config::Config::default()), config::load);
    let color = match (&loaded, cli.color) {
        (_, Some(flag)) => Ok(flag),
        (Ok(cfg), None) => color_from_env().map(|c| c.or(cfg.color).unwrap_or(ColorChoice::Auto)),
        (Err(_), None) => Ok(ColorChoice::Auto),
    };
    // Decided per stream: `gy … | less` keeps colored errors on the
    // terminal but sends plain text down the pipe.
    let choice = *color.as_ref().unwrap_or(&ColorChoice::Auto);
    let stdout_color = render::style::enabled(choice, io::stdout().is_terminal(), env);
    let stderr_color = render::style::enabled(choice, io::stderr().is_terminal(), env);

    let result = loaded.and_then(|cfg| {
        color?;
        let mut ctx = cmd::Context::from_env(cli.root, &cfg, config_path)?;
        // Questions go to stderr and answers come from stdin: both must be
        // a terminal, or destructive commands need --yes.
        if io::stdin().is_terminal() && io::stderr().is_terminal() {
            ctx.prompt = Some(render::confirm);
        }
        cmd::run(cli.command, &ctx)
    });
    match result {
        Ok(response) => {
            let mut stderr = io::stderr().lock();
            for w in &response.warnings {
                let _ = render::warning(&mut stderr, w, stderr_color);
            }
            drop(stderr);
            let mut stdout = io::stdout().lock();
            let opts = render::Options::for_stdout(stdout.is_terminal(), stdout_color);
            match render::output(&mut stdout, &response.output, &opts).and_then(|()| stdout.flush())
            {
                // A closed pipe (`gy … | head`) is not an error.
                Err(e) if e.kind() != io::ErrorKind::BrokenPipe => {
                    let _ = writeln!(io::stderr(), "gy: error: cannot write output: {e}");
                    ExitCode::FAILURE
                }
                _ => ExitCode::SUCCESS,
            }
        }
        Err(e) => {
            let _ = render::error(&mut io::stderr().lock(), &e, stderr_color);
            ExitCode::from(error::exit_code(e.kind()))
        }
    }
}

/// `KORGY_COLOR`, if set.
fn color_from_env() -> Result<Option<ColorChoice>, CliError> {
    match std::env::var("KORGY_COLOR").ok().as_deref() {
        None | Some("") => Ok(None),
        Some("auto") => Ok(Some(ColorChoice::Auto)),
        Some("always") => Ok(Some(ColorChoice::Always)),
        Some("never") => Ok(Some(ColorChoice::Never)),
        Some(other) => Err(CliError::Env {
            name: "KORGY_COLOR",
            message: format!("'{other}': use auto, always or never"),
        }),
    }
}
