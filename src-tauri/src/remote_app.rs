//! Remote control of this app: the host side (this PC is operated), the
//! controller side (this PC operates others) and the browser-extension
//! endpoint, with their settings and storage.

use crate::extension::{Extension, ExtensionClient};
use crate::remote_stores::{SqlControllerStore, SqlHostStore};
use mydownloader_core::{Core, RemoteConfigRow, RemoteDb};
use mydownloader_remote::{
    AddressSource, Controller, DeviceKind, Host, Identity, Notifier, PairedDevice, PairingOffer,
    RemoteHost, RemoteStatus, Role, SecretStore, SystemAddresses, Tuning,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::{Arc, Mutex};

type R<T> = Result<T, String>;

pub const DEFAULT_LISTEN_PORT: u16 = 47822;
pub const DEFAULT_EXTENSION_PORT: u16 = 47821;

/// `RemoteConfig` of `src/lib/types.ts`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RemoteConfig {
    pub enabled: bool,
    pub listen_port: u16,
    pub device_name: String,
    #[serde(default)]
    pub device_id: String,
    pub extension_enabled: bool,
    pub extension_port: u16,
}

struct Parts {
    identity: Arc<Identity>,
    host: Host,
    controller: Controller,
}

pub struct RemoteApp {
    db: RemoteDb,
    parts: Result<Parts, String>,
    cfg: Mutex<RemoteConfigRow>,
    pub ext: Arc<Extension>,
    tuning: Tuning,
    /// Applying a config is one step at a time.
    apply_lock: tokio::sync::Mutex<()>,
}

fn default_device_name() -> String {
    for v in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(n) = std::env::var(v) {
            let n = mydownloader_remote::clean_name(&n);
            if !n.is_empty() {
                return n;
            }
        }
    }
    if let Ok(n) = std::fs::read_to_string("/etc/hostname") {
        let n = mydownloader_remote::clean_name(&n);
        if !n.is_empty() {
            return n;
        }
    }
    "My PC".into()
}

pub fn valid_port(p: u16) -> bool {
    p >= 1024
}

impl RemoteApp {
    /// `secrets`: the keychain. When it cannot be used the remote commands
    /// answer with that error and nothing listens or connects.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        core: &Core,
        secrets: Arc<dyn SecretStore>,
        notifier: Arc<dyn Notifier>,
        tuning: Tuning,
        addresses: Arc<dyn AddressSource>,
        dispatcher: Arc<dyn mydownloader_remote::Dispatcher>,
        ext_backend: Arc<dyn crate::extension::ExtBackend>,
    ) -> Arc<RemoteApp> {
        let db = core.remote_db();
        let cfg = db.config().unwrap_or(RemoteConfigRow {
            enabled: false,
            listen_port: DEFAULT_LISTEN_PORT,
            device_name: String::new(),
            extension_enabled: false,
            extension_port: DEFAULT_EXTENSION_PORT,
        });
        let name = if cfg.device_name.is_empty() {
            default_device_name()
        } else {
            cfg.device_name.clone()
        };
        let tuning_copy = tuning.clone();
        let parts = Identity::load_or_create(secrets).map(|identity| {
            let identity = Arc::new(identity);
            let host = Host::new(
                identity.clone(),
                Arc::new(SqlHostStore(db.clone())),
                dispatcher,
                notifier.clone(),
                tuning.clone(),
                addresses,
                name.clone(),
            );
            let controller = Controller::new(
                identity.clone(),
                Arc::new(SqlControllerStore(db.clone())),
                notifier,
                tuning,
                name,
                DeviceKind::Desktop,
            );
            Parts {
                identity,
                host,
                controller,
            }
        });
        Arc::new(RemoteApp {
            ext: Extension::new(db.clone(), ext_backend),
            tuning: tuning_copy,
            db,
            parts,
            cfg: Mutex::new(cfg),
            apply_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// The system's interfaces as the address source.
    pub fn system_addresses() -> Arc<dyn AddressSource> {
        Arc::new(SystemAddresses)
    }

    fn parts(&self) -> R<&Parts> {
        self.parts.as_ref().map_err(|e| e.clone())
    }

    pub fn host(&self) -> Option<&Host> {
        self.parts.as_ref().ok().map(|p| &p.host)
    }

    pub fn controller(&self) -> R<&Controller> {
        Ok(&self.parts()?.controller)
    }

    pub fn device_name(&self) -> String {
        let n = self.cfg.lock().unwrap().device_name.clone();
        if n.is_empty() {
            default_device_name()
        } else {
            n
        }
    }

    /// Applies the stored settings: remote control is off by default.
    pub async fn start(&self) {
        let cfg = self.cfg.lock().unwrap().clone();
        let _ = self.apply(&cfg).await;
    }

    pub async fn shutdown(&self) {
        self.ext.stop();
        if let Ok(p) = &self.parts {
            p.host.shutdown().await;
            p.controller.set_enabled(false).await;
        }
    }

    async fn apply(&self, cfg: &RemoteConfigRow) -> R<()> {
        let _g = self.apply_lock.lock().await;
        if cfg.extension_enabled {
            self.ext.start(cfg.extension_port).await?;
        } else {
            self.ext.stop();
        }
        if let Ok(p) = &self.parts {
            let name = if cfg.device_name.is_empty() {
                default_device_name()
            } else {
                cfg.device_name.clone()
            };
            p.host.set_device_name(&name);
            p.controller.set_device_name(&name);
            p.host
                .configure(cfg.enabled.then_some(cfg.listen_port))
                .await;
            p.controller.set_enabled(cfg.enabled).await;
        }
        Ok(())
    }

    // ------------------------------------------------------------ config

    pub fn config(&self) -> RemoteConfig {
        let c = self.cfg.lock().unwrap().clone();
        RemoteConfig {
            enabled: c.enabled,
            listen_port: c.listen_port,
            device_name: self.device_name(),
            device_id: self
                .parts
                .as_ref()
                .map(|p| p.identity.device_id())
                .unwrap_or_default(),
            extension_enabled: c.extension_enabled,
            extension_port: c.extension_port,
        }
    }

    pub async fn set_config(&self, new: RemoteConfig) -> R<RemoteConfig> {
        if !valid_port(new.listen_port) || !valid_port(new.extension_port) {
            return Err("A port must be between 1024 and 65535".into());
        }
        if new.listen_port == new.extension_port {
            return Err("The two ports must differ".into());
        }
        let name = mydownloader_remote::clean_name(&new.device_name);
        let row = RemoteConfigRow {
            enabled: new.enabled,
            listen_port: new.listen_port,
            device_name: name,
            extension_enabled: new.extension_enabled,
            extension_port: new.extension_port,
        };
        if row.enabled {
            // Without the key nothing can be paired or served.
            self.parts()?;
        }
        self.apply(&row).await?;
        self.db.set_config(&row)?;
        *self.cfg.lock().unwrap() = row;
        Ok(self.config())
    }

    pub fn status(&self) -> RemoteStatus {
        match &self.parts {
            Ok(p) => p.host.status(),
            Err(e) => RemoteStatus {
                state: mydownloader_remote::ListenState::Error,
                error: Some(e.clone()),
                addresses: vec![],
                port: self.cfg.lock().unwrap().listen_port,
            },
        }
    }

    // ----------------------------------------------------- host commands

    pub fn start_pairing(&self, role: Role) -> R<PairingOffer> {
        self.parts()?.host.start_pairing(role)
    }

    pub fn cancel_pairing(&self) -> R<()> {
        self.parts()?.host.cancel_pairing();
        Ok(())
    }

    pub fn list_devices(&self) -> R<Vec<PairedDevice>> {
        self.parts()?.host.list_devices()
    }

    pub fn update_device(&self, id: &str, name: &str, role: Role) -> R<PairedDevice> {
        self.parts()?.host.update_device(id, name, role)
    }

    pub fn revoke_device(&self, id: &str) -> R<()> {
        self.parts()?.host.revoke_device(id)
    }

    /// Offers a core event to the controllers that are attached.
    pub fn publish_event(&self, name: &str, payload: &Value) {
        if let Ok(p) = &self.parts {
            p.host.publish_event(name, payload);
        }
    }

    // ------------------------------------------- controller commands

    pub fn list_hosts(&self) -> R<Vec<RemoteHost>> {
        self.parts()?.controller.list_hosts()
    }

    pub async fn pair_with_host(&self, code: &str, name: &str) -> R<RemoteHost> {
        self.parts()?.controller.pair_with_host(code, name).await
    }

    pub fn forget_host(&self, id: &str) -> R<()> {
        self.parts()?.controller.forget_host(id)
    }

    /// Reads a pairing code for display; nothing is contacted.
    pub fn inspect_pairing_code(&self, code: &str) -> R<mydownloader_remote::offer::OfferInfo> {
        mydownloader_remote::offer::inspect(code, mydownloader_remote::util::now(), &self.tuning)
    }

    /// Which host this device's screens operate (`None`: this PC).
    pub async fn attach(&self, host_id: Option<&str>) -> R<()> {
        self.parts()?.controller.attach(host_id).await
    }

    /// Clears the error shown for a host's kept links.
    pub fn dismiss_pending_error(&self, host_id: &str) -> R<()> {
        self.parts()?.controller.dismiss_pending_error(host_id);
        Ok(())
    }

    pub async fn remote_invoke(&self, host_id: &str, cmd: &str, args: Value) -> R<Value> {
        self.parts()?.controller.invoke(host_id, cmd, args).await
    }

    // --------------------------------------------------------- extension

    pub fn start_extension_pairing(&self) -> R<(String, i64)> {
        self.ext.start_pairing()
    }

    pub fn list_extensions(&self) -> R<Vec<ExtensionClient>> {
        self.ext.list()
    }

    pub fn revoke_extension(&self, id: &str) -> R<()> {
        self.ext.revoke(id)
    }
}

/// Passes every core event on to the controllers that are attached to this
/// PC (the host forwards `downloads:progress` at most once a second).
pub fn spawn_event_bridge(core: &Core, remote: Arc<RemoteApp>) {
    use tokio::sync::broadcast::error::RecvError;
    let mut rx = core.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => remote.publish_event(ev.name(), &ev.payload()),
                Err(RecvError::Lagged(_)) => {
                    remote.publish_event("downloads:changed", &Value::Null)
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}
