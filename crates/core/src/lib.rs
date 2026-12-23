//! Domain types and the adapter traits every channel, agent and tunnel implements.

pub mod agent;
pub mod channel;
pub mod sensitive;
#[cfg(feature = "testing")]
pub mod testing;
pub mod tunnel;

/// Declares an opaque string identifier.
macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}
pub(crate) use id;
