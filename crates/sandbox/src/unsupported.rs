//! There is nothing on Windows that limits what other programs can read
//! without changing them or the permissions of the owner's files.

use std::path::Path;

use tokio::process::Command;

use crate::{Error, Limits};

pub enum Sandbox {}

impl Sandbox {
    pub fn new(_: &Limits) -> Result<Self, Error> {
        Err(Error::Unsupported)
    }

    pub fn command(&self, _: &Path) -> Command {
        match *self {}
    }
}
