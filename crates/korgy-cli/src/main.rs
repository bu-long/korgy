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
    let result = cmd::Context::from_env(cli.root).and_then(|ctx| cmd::run(cli.command, &ctx));
    match result {
        Ok(response) => {
            let mut stderr = io::stderr().lock();
            for w in &response.warnings {
                let _ = render::warning(&mut stderr, w);
            }
            drop(stderr);
            let mut stdout = io::stdout().lock();
            let opts = render::Options::for_stdout(stdout.is_terminal());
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
            let _ = render::error(&mut io::stderr().lock(), &e);
            ExitCode::from(error::exit_code(e.kind()))
        }
    }
}
