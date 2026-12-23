//! Wrapper for values that must never reach logs or error messages.

use std::fmt;

/// Holds a secret, a message or an agent reply. `Debug` prints a placeholder
/// and there is no `Display`, so logging one by accident reveals nothing.
#[derive(Clone, PartialEq, Eq)]
pub struct Sensitive<T>(T);

impl<T> Sensitive<T> {
    pub fn new(value: T) -> Self {
        Self(value)
    }

    /// Reads the value. Never pass the result to a log or an error.
    pub fn expose(&self) -> &T {
        &self.0
    }

    pub fn into_exposed(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for Sensitive<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}
