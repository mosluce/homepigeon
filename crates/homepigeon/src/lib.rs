//! What `homepigeon` and `homepigeon-app` share. The first is the broker and its
//! commands, the second shows an icon and looks after the first.

pub mod app;
pub mod cli;
pub mod data_dir;
#[cfg(any(test, target_os = "macos", windows))]
mod icon;
pub mod keeper;
mod logging;
mod open;
mod shell_path;
