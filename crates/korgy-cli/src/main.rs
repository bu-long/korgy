//! `gy`: command line for Korgy.

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;

use clap::Parser;

mod cli;
mod cmd;
mod error;
mod render;

fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    // Decided per stream: `gy … | less` keeps colored errors on the
    // terminal but sends plain text down the pipe.
    let env = |name: &str| std::env::var(name).ok();
    let stdout_color = render::style::enabled(cli.color, io::stdout().is_terminal(), env);
    let stderr_color = render::style::enabled(cli.color, io::stderr().is_terminal(), env);
    let result = cmd::Context::from_env(cli.root).and_then(|mut ctx| {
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
