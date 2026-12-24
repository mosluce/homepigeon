//! Finding, starting and ending other programs.

mod locate;
mod output;
mod tree;

pub use locate::find_program;
pub use output::{parse_version, read_tail, succeeds};
pub use tree::ProcessTree;
