use std::process::ExitCode;

use clap::Parser;
use homepigeon_lib::{cli, data_dir};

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
