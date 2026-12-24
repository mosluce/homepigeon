//! Credentials for channels and tunnels, kept out of the database.

use homepigeon_core::{channel::ChannelId, sensitive::Sensitive};
use keyring::Entry;

use crate::LEGACY_ACCOUNT;

const SERVICE: &str = "homepigeon";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretName {
    LineChannelSecret(ChannelId),
    LineAccessToken(ChannelId),
    TunnelToken,
}

impl SecretName {
    /// The name it is stored under.
    pub fn key(&self) -> String {
        let (name, account) = match self {
            Self::LineChannelSecret(account) => ("line-channel-secret", account),
            Self::LineAccessToken(account) => ("line-access-token", account),
            Self::TunnelToken => return "tunnel-token".into(),
        };
        // Stored before there were several.
        if account.as_str() == LEGACY_ACCOUNT {
            name.into()
        } else {
            format!("{name}-{}", account.as_str())
        }
    }
}

/// Never carries the underlying error, because some keychain errors include
/// the stored bytes.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum SecretError {
    /// Nothing can be stored here, for example Linux without a Secret Service.
    #[error("the system keychain is not available: {0}")]
    Unavailable(&'static str),
    #[error("the system keychain failed: {0}")]
    Keychain(&'static str),
    #[error("the secrets file failed: {0}")]
    File(String),
}

pub trait SecretStore: Send + Sync {
    fn get(&self, name: &SecretName) -> Result<Option<Sensitive<String>>, SecretError>;
    fn set(&self, name: &SecretName, value: &Sensitive<String>) -> Result<(), SecretError>;
    /// Succeeds if there was nothing to delete.
    fn delete(&self, name: &SecretName) -> Result<(), SecretError>;
}

/// macOS Keychain, Windows Credential Manager or the Linux Secret Service.
pub struct SystemKeychain {
    installation_id: String,
}

impl SystemKeychain {
    /// Checks that the keychain works by storing, reading and deleting a
    /// throwaway value. `installation_id` comes from `Store::installation_id`.
    pub fn open(installation_id: &str) -> Result<Self, SecretError> {
        const PROBE: &str = "probe";
        let keychain = Self {
            installation_id: installation_id.to_string(),
        };
        let entry = keychain.entry(PROBE)?;
        entry.set_password(PROBE).map_err(convert)?;
        let read = entry.get_password().map_err(convert);
        entry.delete_credential().map_err(convert)?;
        if read? == PROBE {
            Ok(keychain)
        } else {
            Err(SecretError::Keychain("it returned a different value"))
        }
    }

    fn entry(&self, name: &str) -> Result<Entry, SecretError> {
        Entry::new(SERVICE, &format!("{}/{name}", self.installation_id)).map_err(convert)
    }
}

impl SecretStore for SystemKeychain {
    fn get(&self, name: &SecretName) -> Result<Option<Sensitive<String>>, SecretError> {
        match self.entry(&name.key())?.get_password() {
            Ok(value) => Ok(Some(Sensitive::new(value))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(convert(error)),
        }
    }

    fn set(&self, name: &SecretName, value: &Sensitive<String>) -> Result<(), SecretError> {
        self.entry(&name.key())?
            .set_password(value.expose())
            .map_err(convert)
    }

    fn delete(&self, name: &SecretName) -> Result<(), SecretError> {
        match self.entry(&name.key())?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(convert(error)),
        }
    }
}

fn convert(error: keyring::Error) -> SecretError {
    use keyring::Error;
    match error {
        Error::NoDefaultStore => SecretError::Unavailable("no keychain service was found"),
        Error::NoStorageAccess(_) => SecretError::Unavailable("access was refused or it is locked"),
        Error::NoEntry => SecretError::Keychain("the entry disappeared"),
        Error::TooLong(..) => SecretError::Keychain("the value is too long"),
        Error::PlatformFailure(_) => {
            SecretError::Keychain("the operating system reported an error")
        }
        _ => SecretError::Keychain("the stored entry is not usable"),
    }
}

/// Proof that the owner was told the risk and agreed to a plain file.
#[cfg(any(target_os = "linux", all(test, unix)))]
pub struct OwnerConsent;

/// Fallback for Linux without a Secret Service: a file only the user can read.
/// Its contents are not encrypted.
#[cfg(any(target_os = "linux", all(test, unix)))]
pub struct SecretFile {
    path: std::path::PathBuf,
    /// Serialises read-modify-write.
    lock: std::sync::Mutex<()>,
}

#[cfg(any(target_os = "linux", all(test, unix)))]
mod file {
    use std::{
        collections::BTreeMap,
        fs::{self, File},
        io::{self, Write},
        os::unix::fs::PermissionsExt,
        path::Path,
        sync::{Mutex, PoisonError},
    };

    use super::{OwnerConsent, SecretError, SecretFile, SecretName, SecretStore, Sensitive};

    type Values = BTreeMap<String, String>;

    fn failed(error: &io::Error) -> SecretError {
        SecretError::File(error.to_string())
    }

    impl SecretFile {
        pub fn new(dir: &Path, _: OwnerConsent) -> Self {
            Self {
                path: dir.join("secrets.json"),
                lock: Mutex::new(()),
            }
        }

        fn read(&self) -> Result<Values, SecretError> {
            let mode = match fs::metadata(&self.path) {
                Ok(file) => file.permissions().mode(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Values::new()),
                Err(error) => return Err(failed(&error)),
            };
            if mode & 0o077 != 0 {
                return Err(SecretError::File(format!(
                    "other users can access it (mode {:o}); run chmod 600",
                    mode & 0o777
                )));
            }
            let bytes = fs::read(&self.path).map_err(|e| failed(&e))?;
            // The parser's message could quote the contents.
            serde_json::from_slice(&bytes)
                .map_err(|_| SecretError::File("it is not valid JSON".into()))
        }

        /// Replaces the file in one step, so a crash leaves the old or the new
        /// one. The temporary file is created with mode 0600.
        fn write(&self, values: &Values) -> Result<(), SecretError> {
            let dir = self.path.parent().expect("built with a parent");
            let write = || {
                let mut file = tempfile::NamedTempFile::new_in(dir)?;
                file.write_all(&serde_json::to_vec(values)?)?;
                file.as_file().sync_all()?;
                file.persist(&self.path).map_err(|e| e.error)?;
                File::open(dir)?.sync_all()
            };
            write().map_err(|e| failed(&e))
        }

        fn update(&self, change: impl FnOnce(&mut Values)) -> Result<(), SecretError> {
            let _lock = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
            let mut values = self.read()?;
            change(&mut values);
            self.write(&values)
        }
    }

    impl SecretStore for SecretFile {
        fn get(&self, name: &SecretName) -> Result<Option<Sensitive<String>>, SecretError> {
            Ok(self.read()?.remove(&name.key()).map(Sensitive::new))
        }

        fn set(&self, name: &SecretName, value: &Sensitive<String>) -> Result<(), SecretError> {
            self.update(|values| {
                values.insert(name.key(), value.expose().clone());
            })
        }

        fn delete(&self, name: &SecretName) -> Result<(), SecretError> {
            self.update(|values| {
                values.remove(&name.key());
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret_of(account: &str) -> SecretName {
        SecretName::LineChannelSecret(ChannelId::new(account))
    }

    fn token_of(account: &str) -> SecretName {
        SecretName::LineAccessToken(ChannelId::new(account))
    }

    #[test]
    fn the_first_account_keeps_the_names_of_its_secrets() {
        assert_eq!(secret_of("line").key(), "line-channel-secret");
        assert_eq!(token_of("line").key(), "line-access-token");
        assert_eq!(token_of("b").key(), "line-access-token-b");
    }

    fn exercise(store: &dyn SecretStore) {
        let secret = |s: &str| Sensitive::new(s.to_string());
        for name in [
            secret_of("line"),
            token_of("line"),
            secret_of("b"),
            token_of("b"),
        ] {
            assert_eq!(store.get(&name), Ok(None));
            store.delete(&name).unwrap();
        }
        // About as long as the tokens we store.
        let token = secret(&"t0k3n+/=".repeat(30));
        store.set(&token_of("line"), &secret("old")).unwrap();
        store.set(&token_of("line"), &token).unwrap();
        store.set(&secret_of("line"), &secret("other")).unwrap();
        store.set(&token_of("b"), &secret("of another")).unwrap();
        assert_eq!(store.get(&token_of("line")), Ok(Some(token)));
        assert_eq!(store.get(&SecretName::TunnelToken), Ok(None));

        store.delete(&token_of("line")).unwrap();
        assert_eq!(store.get(&token_of("line")), Ok(None));
        assert_eq!(store.get(&secret_of("line")), Ok(Some(secret("other"))));
        assert_eq!(store.get(&token_of("b")), Ok(Some(secret("of another"))));
        store.delete(&token_of("b")).unwrap();
        store.delete(&secret_of("line")).unwrap();
    }

    /// CI runs this on all three platforms. It adds and removes entries under a
    /// random installation id, so it cannot touch real ones.
    #[test]
    #[ignore = "uses the real system keychain"]
    fn the_system_keychain_stores_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let id = crate::Store::open(dir.path())
            .unwrap()
            .installation_id()
            .unwrap();
        let first = SystemKeychain::open(&id).unwrap();
        exercise(&first);

        let other = SystemKeychain::open("another-installation").unwrap();
        first
            .set(&SecretName::TunnelToken, &Sensitive::new("mine".into()))
            .unwrap();
        let seen = other.get(&SecretName::TunnelToken);
        first.delete(&SecretName::TunnelToken).unwrap();
        assert_eq!(seen, Ok(None));
    }

    #[test]
    fn keychain_errors_do_not_reveal_the_stored_bytes() {
        let error = convert(keyring::Error::BadEncoding(b"PRIVATE".to_vec()));
        let shown = format!("{error} {error:?}");
        assert!(
            !shown.contains("PRIVATE") && !shown.contains("80, 82"),
            "{shown}"
        );
    }

    #[cfg(unix)]
    mod file {
        use std::{fs, os::unix::fs::PermissionsExt};

        use super::*;

        #[test]
        fn the_file_stores_secrets_privately() {
            let dir = tempfile::tempdir().unwrap();
            let store = SecretFile::new(dir.path(), OwnerConsent);
            exercise(&store);
            let mode = fs::metadata(dir.path().join("secrets.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        #[test]
        fn a_file_others_can_read_is_refused() {
            let dir = tempfile::tempdir().unwrap();
            let store = SecretFile::new(dir.path(), OwnerConsent);
            let value = Sensitive::new("PRIVATE".to_string());
            store.set(&SecretName::TunnelToken, &value).unwrap();
            let path = dir.path().join("secrets.json");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(matches!(
                store.get(&SecretName::TunnelToken),
                Err(SecretError::File(_))
            ));
            assert!(store.set(&SecretName::TunnelToken, &value).is_err());
        }

        #[test]
        fn a_damaged_file_is_reported_without_its_contents() {
            let dir = tempfile::tempdir().unwrap();
            let store = SecretFile::new(dir.path(), OwnerConsent);
            let path = dir.path().join("secrets.json");
            fs::write(&path, "PRIVATE").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            let error = store.get(&SecretName::TunnelToken).unwrap_err();
            assert!(!error.to_string().contains("PRIVATE"));
            assert!(store.delete(&SecretName::TunnelToken).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), "PRIVATE");
        }
    }
}
