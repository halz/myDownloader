//! The Android app: a remote control only.
//!
//! It has no downloads of its own. It pairs with the PCs of the owner's
//! tailnet that run myDownloader and operates them through
//! `mydownloader-remote`'s controller. So nothing of the desktop app is
//! built here: no download engine, no host listener, no browser-extension
//! endpoint, no clipboard monitor, no keychain and no archive extraction.
//!
//! The UI talks to the same command names as on the desktop; this file serves
//! the ones a controller needs, see [`COMMANDS`]. Everything else is operated
//! on a PC through `remote_invoke`.

// On the desktop this file is built for its unit tests only.
#![cfg_attr(not(target_os = "android"), allow(dead_code))]

use crate::mobile_stores::{FileControllerStore, FileSecretStore};
use mydownloader_remote::{
    Controller, DeviceKind, Identity, ListenState, Notifier, RemoteStatus, Tuning,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

type R<T> = Result<T, String>;

/// The commands this build answers (a subset of `commands::COMMANDS` of the
/// desktop app; a test on the desktop checks that).
pub const COMMANDS: &[&str] = &[
    "get_app_info",
    "get_remote_config",
    "set_remote_config",
    "get_remote_status",
    "list_hosts",
    "inspect_pairing_code",
    "pair_with_host",
    "forget_host",
    "remote_attach",
    "dismiss_pending_error",
    "remote_invoke",
];

const DEFAULT_LISTEN_PORT: u16 = 47822;
const DEFAULT_EXTENSION_PORT: u16 = 47821;
const DEFAULT_NAME: &str = "My Android phone";

/// This device's own settings: just the name it introduces itself with.
#[derive(Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Settings {
    #[serde(default)]
    device_name: String,
}

struct Parts {
    identity: Arc<Identity>,
    controller: Controller,
}

/// What every command runs against.
pub struct App {
    parts: Result<Parts, String>,
    tuning: Tuning,
    settings_path: PathBuf,
    name: Mutex<String>,
}

fn de<T: DeserializeOwned>(cmd: &str, args: Value) -> R<T> {
    let v = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(v).map_err(|_| format!("Invalid arguments for {cmd}"))
}

fn ok<T: Serialize>(v: T) -> R<Value> {
    serde_json::to_value(v).map_err(|_| "The result could not be encoded".to_string())
}

impl App {
    fn new(dir: PathBuf, notifier: Arc<dyn Notifier>) -> Arc<App> {
        let _ = std::fs::create_dir_all(&dir);
        let settings_path = dir.join("device.json");
        let settings: Settings = std::fs::read_to_string(&settings_path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let name = match mydownloader_remote::clean_name(&settings.device_name) {
            n if n.is_empty() => DEFAULT_NAME.to_string(),
            n => n,
        };
        let tuning = Tuning::default();
        let secrets = Arc::new(FileSecretStore(dir.join("remote-secrets.json")));
        let parts = Identity::load_or_create(secrets).map(|identity| {
            let identity = Arc::new(identity);
            let controller = Controller::new(
                identity.clone(),
                Arc::new(FileControllerStore::open(dir.join("remote-hosts.json"))),
                notifier,
                tuning.clone(),
                name.clone(),
                DeviceKind::Android,
            );
            Parts {
                identity,
                controller,
            }
        });
        Arc::new(App {
            parts,
            tuning,
            settings_path,
            name: Mutex::new(name),
        })
    }

    fn parts(&self) -> R<&Parts> {
        self.parts.as_ref().map_err(|e| e.clone())
    }

    /// A controller is always on here: it connects to the PCs and delivers
    /// the requests kept for them.
    async fn start(&self) {
        if let Ok(p) = &self.parts {
            p.controller.set_enabled(true).await;
        }
    }

    fn config(&self) -> Value {
        json!({
            "enabled": true,
            "listenPort": DEFAULT_LISTEN_PORT,
            "deviceName": self.name.lock().unwrap().clone(),
            "deviceId": self.parts.as_ref().map(|p| p.identity.device_id()).unwrap_or_default(),
            "extensionEnabled": false,
            "extensionPort": DEFAULT_EXTENSION_PORT,
        })
    }

    /// Only the name can be changed: this device never listens.
    fn set_config(&self, args: Value) -> R<Value> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Cfg {
            device_name: String,
        }
        #[derive(Deserialize)]
        struct A {
            config: Cfg,
        }
        let a: A = de("set_remote_config", args)?;
        let name = mydownloader_remote::clean_name(&a.config.device_name);
        if name.is_empty() {
            return Err("Enter a name for this device".into());
        }
        let json = serde_json::to_vec(&Settings {
            device_name: name.clone(),
        })
        .map_err(|e| e.to_string())?;
        crate::mobile_stores::write_private(&self.settings_path, &json)?;
        if let Ok(p) = &self.parts {
            p.controller.set_device_name(&name);
        }
        *self.name.lock().unwrap() = name;
        Ok(self.config())
    }

    fn status(&self) -> RemoteStatus {
        RemoteStatus {
            state: if self.parts.is_ok() {
                ListenState::Off
            } else {
                ListenState::Error
            },
            error: self.parts.as_ref().err().cloned(),
            addresses: vec![],
            port: DEFAULT_LISTEN_PORT,
        }
    }

    pub async fn dispatch(&self, cmd: &str, args: Value) -> R<Value> {
        match cmd {
            "get_app_info" => ok(json!({
                "version": env!("CARGO_PKG_VERSION"),
                "platform": "android",
                "canDownload": false,
            })),
            "get_remote_config" => Ok(self.config()),
            "set_remote_config" => self.set_config(args),
            "get_remote_status" => ok(self.status()),
            "list_hosts" => ok(self.parts()?.controller.list_hosts()?),
            "inspect_pairing_code" => {
                #[derive(Deserialize)]
                struct A {
                    code: String,
                }
                let a: A = de(cmd, args)?;
                // Reads the code; nothing is contacted.
                ok(mydownloader_remote::offer::inspect(
                    &a.code,
                    mydownloader_remote::util::now(),
                    &self.tuning,
                )?)
            }
            "pair_with_host" => {
                #[derive(Deserialize)]
                struct A {
                    code: String,
                    name: String,
                }
                let a: A = de(cmd, args)?;
                ok(self
                    .parts()?
                    .controller
                    .pair_with_host(&a.code, &a.name)
                    .await?)
            }
            "forget_host" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    host_id: String,
                }
                let a: A = de(cmd, args)?;
                ok(self.parts()?.controller.forget_host(&a.host_id)?)
            }
            "remote_attach" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    host_id: Option<String>,
                }
                let a: A = de(cmd, args)?;
                ok(self
                    .parts()?
                    .controller
                    .attach(a.host_id.as_deref())
                    .await?)
            }
            "dismiss_pending_error" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    host_id: String,
                }
                let a: A = de(cmd, args)?;
                self.parts()?.controller.dismiss_pending_error(&a.host_id);
                ok(())
            }
            "remote_invoke" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    host_id: String,
                    cmd: String,
                    #[serde(default)]
                    args: Value,
                }
                let a: A = de(cmd, args)?;
                self.parts()?
                    .controller
                    .invoke(&a.host_id, &a.cmd, a.args)
                    .await
            }
            _ => Err("This command is not available on this device".into()),
        }
    }
}

/// The Tauri side: the plugins, the setup and the one command handler.
#[cfg(target_os = "android")]
pub use shell::run;

#[cfg(target_os = "android")]
mod shell {
    use super::{App, Notifier, COMMANDS};
    use serde_json::Value;
    use std::sync::Arc;
    use tauri::ipc::InvokeBody;
    use tauri::{AppHandle, Emitter, Manager};

    /// Sends `remote:hosts` and the like to the webview.
    struct TauriNotifier(AppHandle);

    impl Notifier for TauriNotifier {
        fn emit(&self, name: &str, payload: Value) {
            let _ = self.0.emit(name, payload);
        }
    }

    pub fn run() {
        tauri::Builder::default()
            .plugin(tauri_plugin_barcode_scanner::init())
            .plugin(tauri_plugin_clipboard_manager::init())
            .plugin(tauri_plugin_share_intent::init())
            .setup(|app| {
                let handle = app.handle().clone();
                let dir = handle.path().app_data_dir()?;
                let notifier: Arc<dyn Notifier> = Arc::new(TauriNotifier(handle.clone()));
                let state = App::new(dir, notifier);
                app.manage(state.clone());
                tauri::async_runtime::spawn(async move { state.start().await });
                Ok(())
            })
            .invoke_handler(|invoke| {
                let cmd = invoke.message.command().to_string();
                if !COMMANDS.contains(&cmd.as_str()) {
                    return false;
                }
                let args = match invoke.message.payload() {
                    InvokeBody::Json(v) => v.clone(),
                    _ => Value::Null,
                };
                let app = invoke
                    .message
                    .webview_ref()
                    .app_handle()
                    .state::<Arc<App>>()
                    .inner()
                    .clone();
                invoke.resolver.respond_async(async move {
                    // Own task: a panic comes back as an error, not as a caller
                    // that waits for ever.
                    match tokio::spawn(async move { app.dispatch(&cmd, args).await }).await {
                        Ok(r) => r.map_err(tauri::ipc::InvokeError::from),
                        Err(_) => Err("Internal error (the command crashed)".into()),
                    }
                });
                true
            })
            .run(tauri::generate_context!())
            .expect("error while running the myDownloader application");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mydownloader_remote::NoNotifier;

    fn app(dir: &std::path::Path) -> Arc<App> {
        App::new(dir.to_path_buf(), Arc::new(NoNotifier))
    }

    #[test]
    fn every_command_is_one_the_desktop_defines() {
        for c in COMMANDS {
            assert!(crate::commands::is_command(c), "{c}");
        }
    }

    #[tokio::test]
    async fn app_info_says_remote_control_only() {
        let dir = tempfile::tempdir().unwrap();
        let a = app(dir.path());
        let v = a.dispatch("get_app_info", Value::Null).await.unwrap();
        assert_eq!(v["platform"], "android");
        assert_eq!(v["canDownload"], false);
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    async fn the_key_is_made_once_and_kept_in_the_private_file() {
        let dir = tempfile::tempdir().unwrap();
        let id1 = {
            let a = app(dir.path());
            a.dispatch("get_remote_config", Value::Null).await.unwrap()["deviceId"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert!(!id1.is_empty());
        assert!(dir.path().join("remote-secrets.json").exists());
        let id2 = app(dir.path()).config()["deviceId"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(id1, id2);
    }

    #[tokio::test]
    async fn the_name_is_the_only_setting_and_it_persists() {
        let dir = tempfile::tempdir().unwrap();
        let a = app(dir.path());
        let cfg = a.dispatch("get_remote_config", Value::Null).await.unwrap();
        assert_eq!(cfg["deviceName"], DEFAULT_NAME);
        assert_eq!(cfg["enabled"], true);
        let r = a
            .dispatch(
                "set_remote_config",
                json!({"config": {"deviceName": "  Pixel  ", "enabled": false, "listenPort": 1}}),
            )
            .await
            .unwrap();
        assert_eq!(r["deviceName"], "Pixel");
        // Listening and the extension stay off whatever is asked.
        assert_eq!(r["enabled"], true);
        assert_eq!(r["extensionEnabled"], false);
        assert_eq!(app(dir.path()).config()["deviceName"], "Pixel");
        assert!(a
            .dispatch("set_remote_config", json!({"config": {"deviceName": "  "}}))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn status_is_off_and_hosts_start_empty() {
        let dir = tempfile::tempdir().unwrap();
        let a = app(dir.path());
        let st = a.dispatch("get_remote_status", Value::Null).await.unwrap();
        assert_eq!(st["state"], "off");
        assert_eq!(
            a.dispatch("list_hosts", Value::Null).await.unwrap(),
            json!([])
        );
    }

    #[tokio::test]
    async fn dismissing_a_pending_error_of_any_host_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let a = app(dir.path());
        let r = a
            .dispatch("dismiss_pending_error", json!({"hostId": "nobody"}))
            .await;
        assert_eq!(r.unwrap(), Value::Null);
    }

    #[tokio::test]
    async fn bad_codes_and_unknown_commands_are_refused_without_echoing_input() {
        let dir = tempfile::tempdir().unwrap();
        let a = app(dir.path());
        let e = a
            .dispatch(
                "inspect_pairing_code",
                json!({"code": "mydl1:secret-garbage"}),
            )
            .await
            .unwrap_err();
        assert!(!e.contains("secret-garbage"));
        assert!(a.dispatch("get_account", Value::Null).await.is_err());
        assert!(a
            .dispatch("start_pairing", json!({"role": "full"}))
            .await
            .is_err());
        // Pairing is refused before the controller runs.
        assert!(a
            .dispatch("pair_with_host", json!({"code": "x", "name": "y"}))
            .await
            .is_err());
    }
}
