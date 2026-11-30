//! Credential storage in the OS keychain (macOS Keychain, Windows Credential
//! Manager, Linux Secret Service) through the `keyring` crate.
//!
//! Secrets are never written anywhere else. When the keychain cannot be used
//! (typical on a minimal Linux install without a Secret Service daemon),
//! `save` fails, nothing is remembered, and `load` returns `None`. The core
//! then reports `credentialsSaved: false` and the user simply logs in again
//! next time; the login itself still works for the running session.

use mydownloader_core::{AiKeyStatus, AiProvider, CredentialStore, KeyStore, StoredCredentials};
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

// ---------------------------------------------------------------- AI keys

/// One keychain item per AI provider.
pub trait KeyBackend: Send + Sync {
    fn read(&self, account: &str) -> Result<Option<String>, String>;
    fn write(&self, account: &str, value: &str) -> Result<(), String>;
    fn delete(&self, account: &str) -> Result<(), String>;
}

pub struct KeyringKeys;

impl KeyringKeys {
    fn entry(account: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, account).map_err(|e| e.to_string())
    }
}

impl KeyBackend for KeyringKeys {
    fn read(&self, account: &str) -> Result<Option<String>, String> {
        match Self::entry(account)?.get_password() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn write(&self, account: &str, value: &str) -> Result<(), String> {
        Self::entry(account)?
            .set_password(value)
            .map_err(|e| e.to_string())
    }
    fn delete(&self, account: &str) -> Result<(), String> {
        match Self::entry(account)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

fn account_of(p: AiProvider) -> &'static str {
    match p {
        AiProvider::Anthropic => "ai-anthropic",
        AiProvider::OpenaiCompatible => "ai-openai-compatible",
    }
}

fn slot(p: AiProvider) -> usize {
    match p {
        AiProvider::Anthropic => 0,
        AiProvider::OpenaiCompatible => 1,
    }
}

/// API keys of the AI providers in the OS keychain. Without a usable
/// keychain a key lives in memory for this session only; it is never
/// written anywhere else.
pub struct AiKeychain {
    backend: Box<dyn KeyBackend>,
    cache: Mutex<[Option<String>; 2]>,
}

impl AiKeychain {
    pub fn new(backend: Box<dyn KeyBackend>) -> AiKeychain {
        let mut initial: [Option<String>; 2] = [None, None];
        for p in [AiProvider::Anthropic, AiProvider::OpenaiCompatible] {
            match backend.read(account_of(p)) {
                Ok(v) => initial[slot(p)] = v.filter(|k| !k.is_empty()),
                Err(e) => {
                    eprintln!("myDownloader: OS keychain unavailable for AI keys, they will only be kept for this session: {e}");
                    break;
                }
            }
        }
        AiKeychain {
            backend,
            cache: Mutex::new(initial),
        }
    }

    pub fn system() -> AiKeychain {
        AiKeychain::new(Box::new(KeyringKeys))
    }
}

impl KeyStore for AiKeychain {
    fn get(&self, provider: AiProvider) -> Option<String> {
        self.cache.lock().unwrap()[slot(provider)].clone()
    }

    fn set(&self, provider: AiProvider, key: Option<&str>) -> Result<(), String> {
        let account = account_of(provider);
        match key {
            Some(k) => {
                if let Err(e) = self.backend.write(account, k) {
                    // Session only: the key stays in memory, nothing on disk.
                    eprintln!("myDownloader: cannot save the AI key in the OS keychain, keeping it for this session only: {e}");
                }
                self.cache.lock().unwrap()[slot(provider)] = Some(k.to_string());
            }
            None => {
                if let Err(e) = self.backend.delete(account) {
                    eprintln!("myDownloader: cannot remove the AI key from the OS keychain: {e}");
                }
                self.cache.lock().unwrap()[slot(provider)] = None;
            }
        }
        Ok(())
    }

    fn status(&self) -> AiKeyStatus {
        let c = self.cache.lock().unwrap();
        AiKeyStatus {
            anthropic: c[0].is_some(),
            openai_compatible: c[1].is_some(),
        }
    }
}

// ------------------------------------------------------------ remote key

const REMOTE_ACCOUNT: &str = "remote";

/// The one keychain entry of remote control (service
/// `io.github.halz.mydownloader`, account `remote`): the device's private key
/// and the access tokens it holds for hosts, as JSON.
pub struct RemoteKeychain;

impl RemoteKeychain {
    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, REMOTE_ACCOUNT).map_err(|e| e.to_string())
    }
}

impl mydownloader_remote::SecretStore for RemoteKeychain {
    fn load(&self) -> Result<Option<mydownloader_remote::Secrets>, String> {
        match Self::entry()?.get_password() {
            Ok(v) => serde_json::from_str(&v).map(Some).map_err(|_| {
                "The remote-control entry in the OS keychain is unreadable".to_string()
            }),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("The OS keychain cannot be read: {e}")),
        }
    }

    fn save(&self, s: &mydownloader_remote::Secrets) -> Result<(), String> {
        let json = serde_json::to_string(s).map_err(|e| e.to_string())?;
        Self::entry()?
            .set_password(&json)
            .map_err(|e| format!("Could not save to the OS keychain: {e}"))
    }
}

/// Debug builds only: `MYDOWNLOADER_REMOTE_SECRETS_FILE` keeps the same JSON
/// in a file instead of the keychain, so that several instances of the app
/// (each with its own data directory) can run on one machine in tests. The
/// whole type is compiled out of release builds.
#[cfg(debug_assertions)]
pub struct FileSecrets(pub std::path::PathBuf);

#[cfg(debug_assertions)]
impl mydownloader_remote::SecretStore for FileSecrets {
    fn load(&self) -> Result<Option<mydownloader_remote::Secrets>, String> {
        match std::fs::read_to_string(&self.0) {
            Ok(v) => serde_json::from_str(&v)
                .map(Some)
                .map_err(|_| "unreadable secrets file".to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn save(&self, s: &mydownloader_remote::Secrets) -> Result<(), String> {
        std::fs::write(
            &self.0,
            serde_json::to_string(s).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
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

    #[derive(Default)]
    struct FakeKeys {
        items: Mutex<std::collections::HashMap<String, String>>,
        broken: bool,
    }
    struct SharedKeys(Arc<FakeKeys>);
    impl KeyBackend for SharedKeys {
        fn read(&self, a: &str) -> Result<Option<String>, String> {
            if self.0.broken {
                return Err("no secret service".into());
            }
            Ok(self.0.items.lock().unwrap().get(a).cloned())
        }
        fn write(&self, a: &str, v: &str) -> Result<(), String> {
            if self.0.broken {
                return Err("no secret service".into());
            }
            self.0.items.lock().unwrap().insert(a.into(), v.into());
            Ok(())
        }
        fn delete(&self, a: &str) -> Result<(), String> {
            if self.0.broken {
                return Err("no secret service".into());
            }
            self.0.items.lock().unwrap().remove(a);
            Ok(())
        }
    }

    #[test]
    fn ai_keys_persist_in_the_keychain() {
        let fake = Arc::new(FakeKeys::default());
        let k = AiKeychain::new(Box::new(SharedKeys(fake.clone())));
        assert_eq!(
            k.status(),
            AiKeyStatus {
                anthropic: false,
                openai_compatible: false
            }
        );
        k.set(AiProvider::Anthropic, Some("sk-test-1")).unwrap();
        assert!(k.status().anthropic && !k.status().openai_compatible);
        let k2 = AiKeychain::new(Box::new(SharedKeys(fake.clone())));
        assert_eq!(k2.get(AiProvider::Anthropic).as_deref(), Some("sk-test-1"));
        k2.set(AiProvider::Anthropic, None).unwrap();
        assert!(fake.items.lock().unwrap().is_empty());
        assert!(!k2.status().anthropic);
    }

    #[test]
    fn ai_keys_without_keychain_live_in_memory_only() {
        let fake = Arc::new(FakeKeys {
            broken: true,
            ..Default::default()
        });
        let k = AiKeychain::new(Box::new(SharedKeys(fake.clone())));
        k.set(AiProvider::OpenaiCompatible, Some("local")).unwrap();
        assert_eq!(
            k.get(AiProvider::OpenaiCompatible).as_deref(),
            Some("local")
        );
        assert!(fake.items.lock().unwrap().is_empty());
        // a new instance (restart) does not have it
        let k2 = AiKeychain::new(Box::new(SharedKeys(fake)));
        assert!(k2.get(AiProvider::OpenaiCompatible).is_none());
    }
}
