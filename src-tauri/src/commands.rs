//! The commands of `Commands` in `src/lib/types.ts`, behind one dispatcher.
//!
//! Every command is a name plus JSON arguments (camelCase, as the UI sends
//! them). The Tauri invoke handler (`lib.rs`) and the host's remote requests
//! both end in [`Ctx::dispatch`], so a command has one implementation and one
//! validation. A remote caller is checked against the policy again here, on
//! top of the host's own check.
//!
//! Every command settles: a panic inside one (a bug) becomes an error instead
//! of leaving the caller waiting. Errors are plain strings and never echo the
//! arguments.

use crate::extension::ExtBackend;
use crate::remote_app::{RemoteApp, RemoteConfig};
use mydownloader_core::{
    AiProvider, BookInfo, Core, NewLink, RemoteFile, RenameOptions, RevealTarget, Settings,
    SortColumn, SortDirection, TitleKey, WatchOptions, WatchPackageUpdate,
};
use mydownloader_remote::{policy, Caller, Dispatcher, Notifier, Role};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

type R<T> = Result<T, String>;

/// Every key of `Commands` in `src/lib/types.ts` (a test compares them).
pub const COMMANDS: &[&str] = &[
    "get_account",
    "refresh_account",
    "login",
    "logout",
    "check_links",
    "find_existing",
    "list_watches",
    "add_watch",
    "update_watch",
    "remove_watch",
    "check_watch_now",
    "get_ai_key_status",
    "set_ai_key",
    "test_ai",
    "ai_retry_items",
    "ai_resolve_item",
    "preview_rename",
    "rename_items",
    "add_package",
    "list_packages",
    "start_items",
    "pause_items",
    "retry_items",
    "remove_items",
    "remove_packages",
    "start_all",
    "pause_all",
    "clear_completed",
    "extract_package",
    "reveal_item",
    "open_package_dir",
    "get_api_status",
    "resume_api",
    "browse_folder",
    "add_remote",
    "get_settings",
    "set_settings",
    "open_log_dir",
    "get_app_info",
    "get_remote_config",
    "set_remote_config",
    "get_remote_status",
    "start_pairing",
    "cancel_pairing",
    "list_devices",
    "update_device",
    "revoke_device",
    "list_hosts",
    "pair_with_host",
    "forget_host",
    "inspect_pairing_code",
    "remote_attach",
    "dismiss_pending_error",
    "remote_invoke",
    "add_links_text",
    "get_host_info",
    "start_extension_pairing",
    "list_extensions",
    "revoke_extension",
];

pub fn is_command(cmd: &str) -> bool {
    COMMANDS.contains(&cmd)
}

/// What every command runs against. Cheap to clone.
#[derive(Clone)]
pub struct Ctx {
    pub core: Core,
    pub remote: Arc<RemoteApp>,
    /// `None` in tests: the commands that open the OS file manager then fail.
    pub app: Option<AppHandle>,
    pub notifier: Arc<dyn Notifier>,
}

/// Breaks the cycle between the remote services (which need the dispatcher)
/// and the context (which holds the remote services).
#[derive(Default)]
pub struct Late(OnceLock<Ctx>);

impl Late {
    pub fn set(&self, ctx: Ctx) {
        let _ = self.0.set(ctx);
    }
}

#[async_trait::async_trait]
impl Dispatcher for Late {
    fn knows(&self, cmd: &str) -> bool {
        is_command(cmd)
    }
    async fn call(&self, caller: Caller, cmd: &str, args: Value) -> R<Value> {
        match self.0.get() {
            Some(c) => c.dispatch(caller, cmd, args).await,
            None => Err("The app is not ready".into()),
        }
    }
}

#[async_trait::async_trait]
impl ExtBackend for Late {
    fn this_pc_name(&self) -> String {
        self.0
            .get()
            .map(|c| c.remote.device_name())
            .unwrap_or_default()
    }
    async fn targets(&self) -> Vec<Value> {
        match self.0.get() {
            Some(c) => c.targets().await,
            None => vec![],
        }
    }
    async fn add_links(&self, target: &str, args: Value) -> R<Value> {
        match self.0.get() {
            Some(c) => c.add_links_to(target, args).await,
            None => Err("The app is not ready".into()),
        }
    }
    fn has_target(&self, target: &str) -> bool {
        target == "local"
            || self
                .0
                .get()
                .and_then(|c| c.remote.list_hosts().ok())
                .is_some_and(|h| h.iter().any(|h| h.id == target))
    }
    fn links_added(&self, from: &str, result: &Value) {
        if let Some(c) = self.0.get() {
            let n = |k: &str| result.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
            c.notifier.emit(
                "remote:links-added",
                json!({"from": from, "queued": n("queued"), "skipped": n("skipped")}),
            );
        }
    }
}

/// `HostInfo` of `src/lib/types.ts`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HostInfo {
    name: String,
    default_dest_dir: String,
    recent_dest_dirs: Vec<String>,
}

/// `AppInfo` of `src/lib/types.ts`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppInfo {
    version: &'static str,
    platform: &'static str,
    can_download: bool,
}

/// A field that may be absent (`None`), null (`Some(None)`) or given.
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// Arguments: a missing or null object is an empty one. A failure says only
/// which command, never what was sent.
fn de<T: DeserializeOwned>(cmd: &str, args: Value) -> R<T> {
    let v = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(v).map_err(|_| format!("Invalid arguments for {cmd}"))
}

fn ok<T: Serialize>(v: T) -> R<Value> {
    serde_json::to_value(v).map_err(|_| "The result could not be encoded".to_string())
}

impl Ctx {
    /// Runs a command by name. The one entry for the UI and for remote
    /// requests.
    pub async fn dispatch(&self, caller: Caller, cmd: &str, args: Value) -> R<Value> {
        if let Caller::Remote(role) = caller {
            policy::check(role, cmd, is_command).map_err(str::to_string)?;
        }
        let ctx = self.clone();
        let cmd = cmd.to_string();
        // Own task: a panic comes back as an error.
        match tokio::spawn(async move { ctx.run(caller, &cmd, args).await }).await {
            Ok(r) => r,
            Err(_) => Err("Internal error (the command crashed)".into()),
        }
    }

    async fn run(&self, caller: Caller, cmd: &str, args: Value) -> R<Value> {
        let core = &self.core;
        match cmd {
            "get_account" => ok(core.get_account()),
            "refresh_account" => ok(core.refresh_account().await?),
            "login" => {
                #[derive(Deserialize)]
                struct A {
                    email: String,
                    password: String,
                    code: Option<String>,
                    remember: bool,
                }
                let a: A = de(cmd, args)?;
                ok(core.login(a.email, a.password, a.code, a.remember).await?)
            }
            "logout" => {
                core.logout();
                ok(())
            }
            "check_links" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    text: String,
                    dest_dir: Option<String>,
                    read_pages: bool,
                }
                let a: A = de(cmd, args)?;
                // Pages named in the text are read for the owner here; for a
                // remote controller or the extension only at public addresses.
                ok(core
                    .check_links_for(
                        &a.text,
                        a.dest_dir.as_deref(),
                        a.read_pages,
                        caller != Caller::Local,
                    )
                    .await?)
            }
            "find_existing" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    dest_dir: String,
                    keys: Vec<TitleKey>,
                }
                let a: A = de(cmd, args)?;
                ok(core.find_existing(&a.dest_dir, a.keys).await?)
            }
            "list_watches" => ok(core.list_watches()?),
            "add_watch" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    url: String,
                    dest_dir: String,
                    interval_minutes: u32,
                    download_existing: bool,
                    #[serde(default)]
                    package_name: Option<String>,
                    /// Absent: the global setting.
                    #[serde(default)]
                    package_subfolder: Option<bool>,
                    #[serde(default)]
                    password: Option<String>,
                    #[serde(default)]
                    seen_links: Option<Vec<String>>,
                }
                let a: A = de(cmd, args)?;
                // From a remote controller the page is read, now and on every
                // later check, at public addresses only.
                ok(core
                    .add_watch_for(
                        &a.url,
                        &a.dest_dir,
                        a.interval_minutes,
                        a.download_existing,
                        WatchOptions {
                            package_name: a.package_name,
                            package_subfolder: a.package_subfolder,
                            password: a.password,
                            seen_links: a.seen_links,
                        },
                        caller != Caller::Local,
                    )
                    .await?)
            }
            "update_watch" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    id: i64,
                    dest_dir: String,
                    interval_minutes: u32,
                    enabled: bool,
                    // Absent: as it is. null: cleared.
                    #[serde(default, deserialize_with = "present")]
                    package_name: Option<Option<String>>,
                    #[serde(default)]
                    package_subfolder: Option<bool>,
                    #[serde(default, deserialize_with = "present")]
                    password: Option<Option<String>>,
                }
                let a: A = de(cmd, args)?;
                ok(core
                    .update_watch_for(
                        a.id,
                        &a.dest_dir,
                        a.interval_minutes,
                        a.enabled,
                        WatchPackageUpdate {
                            package_name: a.package_name,
                            package_subfolder: a.package_subfolder,
                            password: a.password,
                        },
                        caller != Caller::Local,
                    )
                    .await?)
            }
            "remove_watch" => {
                let a: IdArg = de(cmd, args)?;
                ok(core.remove_watch(a.id).await?)
            }
            "check_watch_now" => {
                let a: IdArg = de(cmd, args)?;
                ok(core.check_watch_now(a.id).await?)
            }
            "get_ai_key_status" => ok(core.get_ai_key_status()),
            "set_ai_key" => {
                #[derive(Deserialize)]
                struct A {
                    provider: AiProvider,
                    key: String,
                }
                let a: A = de(cmd, args)?;
                ok(core.set_ai_key(a.provider, &a.key)?)
            }
            "test_ai" => ok(core.test_ai().await?),
            "ai_retry_items" => {
                let a: IdsArg = de(cmd, args)?;
                ok(core.ai_retry_items(&a.ids)?)
            }
            "ai_resolve_item" => {
                #[derive(Deserialize)]
                struct A {
                    id: i64,
                    info: BookInfo,
                }
                let a: A = de(cmd, args)?;
                ok(core.ai_resolve_item(a.id, a.info).await?)
            }
            "preview_rename" => {
                #[derive(Deserialize)]
                struct A {
                    ids: Vec<i64>,
                    options: RenameOptions,
                }
                let a: A = de(cmd, args)?;
                // Looks at the disk for every row: off the async threads.
                let core = core.clone();
                ok(
                    tokio::task::spawn_blocking(move || core.preview_rename(&a.ids, &a.options))
                        .await
                        .map_err(|_| "Internal error".to_string())??,
                )
            }
            "rename_items" => {
                #[derive(Deserialize)]
                struct A {
                    ids: Vec<i64>,
                    options: RenameOptions,
                }
                let a: A = de(cmd, args)?;
                ok(core.rename_items(&a.ids, &a.options).await?)
            }
            "add_package" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    name: String,
                    dest_dir: String,
                    password: Option<String>,
                    links: Vec<NewLink>,
                    auto_start: bool,
                    package_subfolder: bool,
                }
                let a: A = de(cmd, args)?;
                ok(core
                    .add_package(
                        a.name,
                        a.dest_dir,
                        a.password,
                        a.links,
                        a.auto_start,
                        a.package_subfolder,
                    )
                    .await?)
            }
            "list_packages" => ok(core.list_packages()?),
            "start_items" => {
                let a: IdsArg = de(cmd, args)?;
                ok(core.start_items(&a.ids)?)
            }
            "pause_items" => {
                let a: IdsArg = de(cmd, args)?;
                ok(core.pause_items(&a.ids).await?)
            }
            "retry_items" => {
                let a: IdsArg = de(cmd, args)?;
                ok(core.retry_items(&a.ids)?)
            }
            "remove_items" => {
                let a: RemoveArg = de(cmd, args)?;
                ok(core.remove_items(&a.ids, a.delete_files).await?)
            }
            "remove_packages" => {
                let a: RemoveArg = de(cmd, args)?;
                ok(core.remove_packages(&a.ids, a.delete_files).await?)
            }
            "start_all" => ok(core.start_all()?),
            "pause_all" => ok(core.pause_all().await?),
            "clear_completed" => ok(core.clear_completed()?),
            "extract_package" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    package_id: i64,
                }
                let a: A = de(cmd, args)?;
                ok(core.extract_package(a.package_id).await?)
            }
            "reveal_item" => {
                let a: IdArg = de(cmd, args)?;
                self.reveal_item(a.id)?;
                ok(())
            }
            "open_package_dir" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    package_id: i64,
                }
                let a: A = de(cmd, args)?;
                let dir = core.package_dir(a.package_id)?;
                self.app_handle()?
                    .opener()
                    .open_path(dir.to_string_lossy(), None::<&str>)
                    .map_err(|e| format!("Cannot open the folder: {e}"))?;
                ok(())
            }
            "get_api_status" => ok(core.get_api_status()),
            "resume_api" => ok(core.resume_api()),
            "browse_folder" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    folder_id: Option<String>,
                    page: u32,
                    sort_column: SortColumn,
                    sort_direction: SortDirection,
                }
                let a: A = de(cmd, args)?;
                ok(core
                    .browse_folder(a.folder_id, a.page, a.sort_column, a.sort_direction)
                    .await?)
            }
            "add_remote" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    name: String,
                    dest_dir: String,
                    password: Option<String>,
                    files: Vec<RemoteFile>,
                    folder_ids: Vec<String>,
                    auto_start: bool,
                    package_subfolder: bool,
                }
                let a: A = de(cmd, args)?;
                ok(core
                    .add_remote(
                        a.name,
                        a.dest_dir,
                        a.password,
                        a.files,
                        a.folder_ids,
                        a.auto_start,
                        a.package_subfolder,
                    )
                    .await?)
            }
            "get_settings" => ok(core.get_settings()),
            "set_settings" => {
                #[derive(Deserialize)]
                struct A {
                    settings: Settings,
                }
                let a: A = de(cmd, args)?;
                ok(core.set_settings(a.settings)?)
            }
            "open_log_dir" => {
                let dir = core.log_dir();
                std::fs::create_dir_all(dir)
                    .map_err(|e| format!("Cannot create the log folder: {e}"))?;
                self.app_handle()?
                    .opener()
                    .open_path(dir.to_string_lossy(), None::<&str>)
                    .map_err(|e| format!("Cannot open the log folder: {e}"))?;
                ok(())
            }

            // ---- remote control (0.3.0)
            "get_app_info" => ok(AppInfo {
                version: env!("CARGO_PKG_VERSION"),
                platform: "desktop",
                can_download: true,
            }),
            "get_remote_config" => ok(self.remote.config()),
            "set_remote_config" => {
                #[derive(Deserialize)]
                struct A {
                    config: RemoteConfig,
                }
                let a: A = de(cmd, args)?;
                ok(self.remote.set_config(a.config).await?)
            }
            "get_remote_status" => ok(self.remote.status()),
            "start_pairing" => {
                #[derive(Deserialize)]
                struct A {
                    role: Role,
                }
                let a: A = de(cmd, args)?;
                ok(self.remote.start_pairing(a.role)?)
            }
            "cancel_pairing" => ok(self.remote.cancel_pairing()?),
            "list_devices" => ok(self.remote.list_devices()?),
            "update_device" => {
                #[derive(Deserialize)]
                struct A {
                    id: String,
                    name: String,
                    role: Role,
                }
                let a: A = de(cmd, args)?;
                ok(self.remote.update_device(&a.id, &a.name, a.role)?)
            }
            "revoke_device" => {
                let a: StrIdArg = de(cmd, args)?;
                ok(self.remote.revoke_device(&a.id)?)
            }
            "list_hosts" => ok(self.remote.list_hosts()?),
            "pair_with_host" => {
                #[derive(Deserialize)]
                struct A {
                    code: String,
                    name: String,
                }
                let a: A = de(cmd, args)?;
                ok(self.remote.pair_with_host(&a.code, &a.name).await?)
            }
            "forget_host" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    host_id: String,
                }
                let a: A = de(cmd, args)?;
                ok(self.remote.forget_host(&a.host_id)?)
            }
            "inspect_pairing_code" => {
                #[derive(Deserialize)]
                struct A {
                    code: String,
                }
                let a: A = de(cmd, args)?;
                ok(self.remote.inspect_pairing_code(&a.code)?)
            }
            "remote_attach" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    host_id: Option<String>,
                }
                let a: A = de(cmd, args)?;
                ok(self.remote.attach(a.host_id.as_deref()).await?)
            }
            "dismiss_pending_error" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    host_id: String,
                }
                let a: A = de(cmd, args)?;
                ok(self.remote.dismiss_pending_error(&a.host_id)?)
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
                self.remote.remote_invoke(&a.host_id, &a.cmd, a.args).await
            }
            "add_links_text" => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct A {
                    text: String,
                    dest_dir: Option<String>,
                    package_name: Option<String>,
                    source_url: Option<String>,
                }
                let a: A = de(cmd, args)?;
                ok(core
                    .add_links_text_for(
                        &a.text,
                        a.dest_dir.as_deref(),
                        a.package_name.as_deref(),
                        a.source_url.as_deref(),
                        caller != Caller::Local,
                    )
                    .await?)
            }
            "get_host_info" => {
                let s = core.get_settings();
                ok(HostInfo {
                    name: self.remote.device_name(),
                    default_dest_dir: s.default_dest_dir,
                    recent_dest_dirs: s.recent_dest_dirs,
                })
            }
            "start_extension_pairing" => {
                let (code, exp) = self.remote.start_extension_pairing()?;
                Ok(json!({"code": code, "expiresAt": exp}))
            }
            "list_extensions" => ok(self.remote.list_extensions()?),
            "revoke_extension" => {
                let a: StrIdArg = de(cmd, args)?;
                ok(self.remote.revoke_extension(&a.id)?)
            }
            _ => Err("Unknown command".into()),
        }
    }

    fn app_handle(&self) -> R<&AppHandle> {
        self.app
            .as_ref()
            .ok_or_else(|| "Not available here".to_string())
    }

    /// Shows an item in the OS file manager, using the paths the backend
    /// really uses: the finished file selected when it exists, otherwise the
    /// folder it is or will be downloaded into. Nothing is created.
    fn reveal_item(&self, id: i64) -> R<()> {
        let opener = self.app_handle()?.opener();
        match self.core.reveal_target(id)? {
            RevealTarget::File(p) => {
                // Selecting a file needs the desktop's file-manager service
                // (D-Bus on Linux). Without it, open the folder instead.
                if opener.reveal_item_in_dir(&p).is_ok() {
                    return Ok(());
                }
                let dir = p.parent().map(|d| d.to_string_lossy().into_owned());
                opener
                    .open_path(dir.unwrap_or_default(), None::<&str>)
                    .map_err(|e| format!("Cannot show the file: {e}"))
            }
            RevealTarget::Dir(d) => opener
                .open_path(d.to_string_lossy(), None::<&str>)
                .map_err(|e| format!("Cannot open the folder: {e}")),
        }
    }

    // ---- the browser-extension endpoint's view of the app

    /// The PCs this one controls, for `GET /v1/targets`: asked now, quickly.
    pub async fn targets(&self) -> Vec<Value> {
        let Ok(ctl) = self.remote.controller() else {
            return vec![];
        };
        let Ok(hosts) = ctl.list_hosts() else {
            return vec![];
        };
        let probes = hosts.iter().filter(|h| !h.online).map(|h| {
            let ctl = ctl.clone();
            let id = h.id.clone();
            async move {
                let _ =
                    tokio::time::timeout(std::time::Duration::from_secs(3), ctl.probe(&id)).await;
            }
        });
        futures_util::future::join_all(probes).await;
        ctl.list_hosts()
            .unwrap_or_default()
            .into_iter()
            .map(|h| json!({"id": h.id, "name": h.name, "online": h.online, "role": h.role}))
            .collect()
    }

    /// `add_links_text` on `local` or on a host.
    pub async fn add_links_to(&self, target: &str, args: Value) -> R<Value> {
        if target == "local" {
            self.dispatch(Caller::Extension, "add_links_text", args)
                .await
        } else {
            self.remote
                .remote_invoke(target, "add_links_text", args)
                .await
        }
    }
}

#[derive(Deserialize)]
struct IdArg {
    id: i64,
}

#[derive(Deserialize)]
struct StrIdArg {
    id: String,
}

#[derive(Deserialize)]
struct IdsArg {
    ids: Vec<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RemoveArg {
    ids: Vec<i64>,
    delete_files: bool,
}
