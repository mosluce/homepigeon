mod cli;
mod data_dir;
mod logging;
mod open;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    match cli::Cli::parse().execute() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("homepigeon: {error:#}");
            match error.downcast_ref::<data_dir::LockError>() {
                Some(data_dir::LockError::AlreadyRunning) => ExitCode::from(3),
                _ => ExitCode::FAILURE,
            }
        }
    }
}
