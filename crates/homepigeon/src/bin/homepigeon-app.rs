//! The desktop app. Has no console window on Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

use clap::Parser;
use homepigeon_lib::app::App;

fn main() -> ExitCode {
    match App::parse().run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("homepigeon-app: {error:#}");
            ExitCode::FAILURE
        }
    }
}
