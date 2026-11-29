//! Credential storage in the OS keychain (macOS Keychain, Windows Credential
//! Manager, Linux Secret Service) through the `keyring` crate.
//!
//! Secrets are never written anywhere else. When the keychain cannot be used
//! (typical on a minimal Linux install without a Secret Service daemon),
//! `save` fails, nothing is remembered, and `load` returns `None`. The core
//! then reports `credentialsSaved: false` and the user simply logs in again
//! next time; the login itself still works for the running session.

use mydownloader_core::{CredentialStore, StoredCredentials};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

const SERVICE: &str = "io.github.halz.mydownloader";
const ACCOUNT: &str = "rapidgator";

/// One keychain item holding the credentials as a JSON document.
pub trait Backend: Send + Sync {
    /// `Ok(None)` when there is no item.
    fn read(&self) -> Result<Option<String>, String>;
    fn write(&self, value: &str) -> Result<(), String>;
    /// Deleting a missing item is not an error.
    fn delete(&self) -> Result<(), String>;
}

/// The real OS keychain.
pub struct KeyringBackend;

impl KeyringBackend {
    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| e.to_string())
    }
}

impl Backend for KeyringBackend {
    fn read(&self) -> Result<Option<String>, String> {
        match Self::entry()?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn write(&self, value: &str) -> Result<(), String> {
        Self::entry()?
            .set_password(value)
            .map_err(|e| e.to_string())
    }

    fn delete(&self) -> Result<(), String> {
        match Self::entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    email: String,
    password: String,
    token: Option<String>,
}

/// Keychain-backed [`CredentialStore`] with an in-memory mirror of what the
/// keychain is known to contain, so frequent `load` calls (every account
/// state query) never touch the keychain.
pub struct KeychainStore {
    backend: Box<dyn Backend>,
    /// What the keychain holds as far as we know. Only updated after a
    /// successful keychain operation, so `load` never claims more than is
    /// really stored.
    cache: Mutex<Option<StoredCredentials>>,
}

impl KeychainStore {
    /// Reads the keychain once. An unavailable or unreadable keychain is
    /// logged and treated as empty.
    pub fn new(backend: Box<dyn Backend>) -> KeychainStore {
        let initial = match backend.read() {
            Ok(Some(json)) => match serde_json::from_str::<Stored>(&json) {
                Ok(s) => Some(StoredCredentials {
                    email: s.email,
                    password: s.password,
                    token: s.token,
                }),
                Err(_) => {
                    eprintln!("myDownloader: ignoring unreadable keychain entry");
                    None
                }
            },
            Ok(None) => None,
            Err(e) => {
                eprintln!("myDownloader: OS keychain unavailable, credentials will not be remembered: {e}");
                None
            }
        };
        KeychainStore {
            backend,
            cache: Mutex::new(initial),
        }
    }

    pub fn system() -> KeychainStore {
        KeychainStore::new(Box::new(KeyringBackend))
    }
}

impl CredentialStore for KeychainStore {
    fn load(&self) -> Option<StoredCredentials> {
        self.cache.lock().unwrap().clone()
    }

    fn save(&self, creds: &StoredCredentials) -> Result<(), String> {
        let json = serde_json::to_string(&Stored {
            email: creds.email.clone(),
            password: creds.password.clone(),
            token: creds.token.clone(),
        })
        .map_err(|e| e.to_string())?;
        self.backend
            .write(&json)
            .map_err(|e| format!("Could not save to the OS keychain: {e}"))?;
        *self.cache.lock().unwrap() = Some(creds.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), String> {
        let r = self
            .backend
            .delete()
            .map_err(|e| format!("Could not clear the OS keychain: {e}"));
        if r.is_ok() {
            *self.cache.lock().unwrap() = None;
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default)]
    struct Fake {
        item: Mutex<Option<String>>,
        broken: bool,
    }

    struct Shared(Arc<Fake>);

    impl Backend for Shared {
        fn read(&self) -> Result<Option<String>, String> {
            if self.0.broken {
                return Err("no secret service".into());
            }
            Ok(self.0.item.lock().unwrap().clone())
        }
        fn write(&self, v: &str) -> Result<(), String> {
            if self.0.broken {
                return Err("no secret service".into());
            }
            *self.0.item.lock().unwrap() = Some(v.to_string());
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            if self.0.broken {
                return Err("no secret service".into());
            }
            *self.0.item.lock().unwrap() = None;
            Ok(())
        }
    }

    fn creds() -> StoredCredentials {
        StoredCredentials {
            email: "me@example.com".into(),
            password: "pw".into(),
            token: Some("tok".into()),
        }
    }

    #[test]
    fn round_trip_and_persistence_across_instances() {
        let fake = Arc::new(Fake::default());
        let s = KeychainStore::new(Box::new(Shared(fake.clone())));
        assert!(s.load().is_none());
        s.save(&creds()).unwrap();
        assert_eq!(s.load().unwrap(), creds());
        // A new store (app restart) sees the same item.
        let s2 = KeychainStore::new(Box::new(Shared(fake.clone())));
        assert_eq!(s2.load().unwrap(), creds());
        s2.clear().unwrap();
        assert!(s2.load().is_none());
        assert!(fake.item.lock().unwrap().is_none());
    }

    #[test]
    fn unavailable_keychain_remembers_nothing() {
        let fake = Arc::new(Fake {
            broken: true,
            ..Default::default()
        });
        let s = KeychainStore::new(Box::new(Shared(fake)));
        assert!(s.load().is_none());
        assert!(s.save(&creds()).is_err());
        assert!(s.load().is_none(), "must not mirror a failed save");
        assert!(s.clear().is_err());
    }

    #[test]
    fn garbage_entry_is_ignored() {
        let fake = Arc::new(Fake::default());
        *fake.item.lock().unwrap() = Some("not json".into());
        let s = KeychainStore::new(Box::new(Shared(fake)));
        assert!(s.load().is_none());
    }
}
