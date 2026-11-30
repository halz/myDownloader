//! This device's key pair and the access tokens it holds for hosts, in the
//! one keychain entry of the protocol.

use crate::keys::DeviceKeys;
use crate::util::{b64, unb64};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// The keychain entry's value (`{ privateKey, accessTokens }`).
#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Secrets {
    #[serde(default)]
    pub private_key: String,
    #[serde(default)]
    pub access_tokens: BTreeMap<String, String>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Secrets({} tokens)", self.access_tokens.len())
    }
}

/// The keychain (or, in tests, memory). `load` is `Ok(None)` when nothing is
/// stored yet.
pub trait SecretStore: Send + Sync {
    fn load(&self) -> Result<Option<Secrets>, String>;
    fn save(&self, s: &Secrets) -> Result<(), String>;
}

pub struct Identity {
    keys: DeviceKeys,
    store: Arc<dyn SecretStore>,
    secrets: Mutex<Secrets>,
}

impl Identity {
    /// Loads the key or makes one on first use. A keychain that cannot be
    /// written is an error: a key that is not kept would pair nothing.
    pub fn load_or_create(store: Arc<dyn SecretStore>) -> Result<Identity, String> {
        let mut secrets = store.load()?.unwrap_or_default();
        let keys = match DeviceKeys::from_private_b64(&secrets.private_key) {
            Some(k) => k,
            None => {
                let k = DeviceKeys::generate();
                secrets.private_key = k.private_b64();
                store.save(&secrets)?;
                k
            }
        };
        Ok(Identity {
            keys,
            store,
            secrets: Mutex::new(secrets),
        })
    }

    pub fn keys(&self) -> &DeviceKeys {
        &self.keys
    }

    pub fn device_id(&self) -> String {
        self.keys.device_id()
    }

    pub fn access_token(&self, host_id: &str) -> Option<String> {
        self.secrets
            .lock()
            .unwrap()
            .access_tokens
            .get(host_id)
            .cloned()
    }

    pub fn set_access_token(&self, host_id: &str, token: &str) -> Result<(), String> {
        let mut s = self.secrets.lock().unwrap();
        let mut next = s.clone();
        next.access_tokens
            .insert(host_id.to_string(), token.to_string());
        self.store.save(&next)?;
        *s = next;
        Ok(())
    }

    pub fn remove_access_token(&self, host_id: &str) -> Result<(), String> {
        let mut s = self.secrets.lock().unwrap();
        if !s.access_tokens.contains_key(host_id) {
            return Ok(());
        }
        let mut next = s.clone();
        next.access_tokens.remove(host_id);
        self.store.save(&next)?;
        *s = next;
        Ok(())
    }
}

/// A token as it is made: 32 random bytes, base64url.
pub fn new_token() -> String {
    b64(&crate::util::rand_bytes::<32>())
}

pub fn token_ok(t: &str) -> bool {
    unb64(t).is_some_and(|v| v.len() == 32)
}
