//! myDownloader desktop shell: wires `mydownloader-core` into a Tauri window.
//!
//! On Android the same crate is the remote-control app: no download engine,
//! host listener, extension endpoint or clipboard monitor, see [`android`].

// The Android app's commands; also built for the unit tests.
#[cfg(any(target_os = "android", test))]
mod android;
#[cfg(not(target_os = "android"))]
mod clipboard;
#[cfg(not(target_os = "android"))]
pub mod commands;
#[cfg(not(target_os = "android"))]
pub mod extension;
// The Android app's file stores; also built for the unit tests.
#[cfg(any(target_os = "android", test))]
pub mod mobile_stores;
#[cfg(not(target_os = "android"))]
pub mod remote_app;
#[cfg(not(target_os = "android"))]
pub mod remote_stores;
#[cfg(not(target_os = "android"))]
pub mod secrets;

#[cfg(not(target_os = "android"))]
use commands::{Ctx, Late};
#[cfg(not(target_os = "android"))]
use mydownloader_core::{Core, CoreConfig};
#[cfg(not(target_os = "android"))]
use mydownloader_remote::{Caller, Notifier, SecretStore, Tuning};
#[cfg(not(target_os = "android"))]
use remote_app::RemoteApp;
#[cfg(not(target_os = "android"))]
use std::path::PathBuf;
#[cfg(not(target_os = "android"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(target_os = "android"))]
use std::sync::Arc;
#[cfg(not(target_os = "android"))]
use std::time::Duration;
#[cfg(not(target_os = "android"))]
use tauri::ipc::InvokeBody;
#[cfg(not(target_os = "android"))]
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
#[cfg(not(target_os = "android"))]
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
#[cfg(not(target_os = "android"))]
use tokio::sync::broadcast::error::RecvError;

/// Upper bound for the graceful stop on exit; offsets are saved well before.
#[cfg(not(target_os = "android"))]
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);

#[cfg(not(target_os = "android"))]
struct ShuttingDown(AtomicBool);

#[cfg(not(target_os = "android"))]
fn default_download_dir(app: &AppHandle) -> PathBuf {
    let path = app.path();
    path.download_dir()
        .or_else(|_| path.home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|_| PathBuf::from("."))
}

/// Debug builds only: `MYDOWNLOADER_API_BASE` points the app at a local mock
/// of the Rapidgator API. The whole override is compiled out of release builds.
#[cfg(all(debug_assertions, not(target_os = "android")))]
fn apply_debug_overrides(cfg: &mut CoreConfig) {
    // Pages read for a remote controller or the extension may be on loopback
    // (the local mock page server). Not in release builds.
    if std::env::var("MYDOWNLOADER_PAGES_ALLOW_LOOPBACK").as_deref() == Ok("1") {
        eprintln!("myDownloader (debug build): restricted page reads may use loopback");
        cfg.pages_allow_loopback = true;
    }
    if let Ok(base) = std::env::var("MYDOWNLOADER_API_BASE") {
        if !base.trim().is_empty() {
            eprintln!("myDownloader (debug build): API base overridden to {base}");
            cfg.api_base = Some(base);
        }
    }
    // Local mocks of the AI providers, for tests of the running app.
    if let Ok(base) = std::env::var("MYDOWNLOADER_AI_ANTHROPIC_BASE") {
        if !base.trim().is_empty() {
            eprintln!("myDownloader (debug build): Anthropic base overridden to {base}");
            cfg.ai_endpoints.anthropic_base = Some(base);
        }
    }
    if let Ok(base) = std::env::var("MYDOWNLOADER_AI_OPENAI_BASE") {
        if !base.trim().is_empty() {
            eprintln!("myDownloader (debug build): OpenAI-compatible base overridden to {base}");
            cfg.ai_endpoints.openai_base = Some(base);
        }
    }
}

#[cfg(all(not(debug_assertions), not(target_os = "android")))]
fn apply_debug_overrides(_cfg: &mut CoreConfig) {}

#[cfg(not(target_os = "android"))]
/// Sends remote-control events (`remote:status`, ...) to the window.
struct TauriNotifier(AppHandle);

#[cfg(not(target_os = "android"))]
impl Notifier for TauriNotifier {
    fn emit(&self, name: &str, payload: serde_json::Value) {
        let _ = self.0.emit(name, payload);
    }
}

#[cfg(not(target_os = "android"))]
/// The key store: the OS keychain. Debug builds only:
/// `MYDOWNLOADER_REMOTE_SECRETS_FILE` names a file instead, so that several
/// instances can run on one machine in tests.
fn remote_secrets() -> Arc<dyn SecretStore> {
    #[cfg(debug_assertions)]
    if let Ok(p) = std::env::var("MYDOWNLOADER_REMOTE_SECRETS_FILE") {
        if !p.trim().is_empty() {
            return Arc::new(secrets::FileSecrets(PathBuf::from(p)));
        }
    }
    Arc::new(secrets::RemoteKeychain)
}

#[cfg(not(target_os = "android"))]
/// Protocol timings. Debug builds only: `MYDOWNLOADER_REMOTE_TEST_LOOPBACK=1`
/// lets the host listen on and accept offers naming 127.0.0.1, for tests on a
/// machine without a tailnet. Compiled out of release builds, and never
/// reachable from settings or commands.
fn remote_tuning() -> Tuning {
    #[allow(unused_mut)]
    let mut t = Tuning::default();
    #[cfg(debug_assertions)]
    if std::env::var("MYDOWNLOADER_REMOTE_TEST_LOOPBACK").as_deref() == Ok("1") {
        eprintln!("myDownloader (debug build): remote control may use loopback addresses");
        t.allow_loopback = true;
        t.recheck = Duration::from_secs(1);
        t.pending_interval = Duration::from_secs(2);
    }
    t
}

#[cfg(not(target_os = "android"))]
/// Forwards every core event to the webview under its contract name.
fn forward_events(app: AppHandle, core: &Core) {
    let mut rx = core.subscribe();
    tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    if let Err(e) = app.emit(ev.name(), ev.payload()) {
                        eprintln!("myDownloader: cannot emit {}: {e}", ev.name());
                    }
                }
                // Missed some events: make the UI re-read the list.
                Err(RecvError::Lagged(_)) => {
                    let _ = app.emit("downloads:changed", serde_json::Value::Null);
                }
                Err(RecvError::Closed) => break,
            }
        }
    });
}

#[cfg(not(target_os = "android"))]
fn focus_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[cfg(not(target_os = "android"))]
/// Hides the window, stops transfers through `Core::shutdown` (offsets are
/// saved) and exits. Runs at most once.
fn begin_shutdown(app: &AppHandle) {
    let flag = app.state::<ShuttingDown>();
    if flag.0.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.hide();
    }
    let core = app.state::<Core>().inner().clone();
    let remote = app.state::<Ctx>().remote.clone();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        remote.shutdown().await;
        if tokio::time::timeout(SHUTDOWN_TIMEOUT, core.shutdown())
            .await
            .is_err()
        {
            eprintln!("myDownloader: shutdown timed out");
        }
        app.exit(0);
    });
}

#[cfg(not(target_os = "android"))]
pub fn run() {
    let app = tauri::Builder::default()
        // Must be the first plugin: a second launch focuses the first window.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            focus_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let path = handle.path();
            let data_dir = path.app_data_dir()?;
            let log_dir = path.app_log_dir()?;
            let credentials = Arc::new(secrets::KeychainStore::system());
            let ai_keys = Arc::new(secrets::AiKeychain::system());
            let mut cfg = CoreConfig::new(
                data_dir,
                log_dir,
                credentials,
                default_download_dir(&handle),
            );
            cfg.ai_keys = ai_keys;
            apply_debug_overrides(&mut cfg);
            let core = match tauri::async_runtime::block_on(Core::open(cfg)) {
                Ok(core) => core,
                Err(e) => {
                    // Windows builds have no console: tell the user why.
                    handle
                        .dialog()
                        .message(format!("myDownloader could not start.\n\n{e}"))
                        .title("myDownloader")
                        .kind(MessageDialogKind::Error)
                        .blocking_show();
                    return Err(e.into());
                }
            };
            let notifier: Arc<dyn Notifier> = Arc::new(TauriNotifier(handle.clone()));
            let late = Arc::new(Late::default());
            let remote = RemoteApp::new(
                &core,
                remote_secrets(),
                notifier.clone(),
                remote_tuning(),
                RemoteApp::system_addresses(),
                late.clone(),
                late.clone(),
            );
            let ctx = Ctx {
                core: core.clone(),
                remote: remote.clone(),
                app: Some(handle.clone()),
                notifier,
            };
            late.set(ctx.clone());
            forward_events(handle.clone(), &core);
            // The controllers that operate this PC get the same events.
            remote_app::spawn_event_bridge(&core, remote.clone());
            clipboard::spawn(handle.clone(), core.clone());
            app.manage(ShuttingDown(AtomicBool::new(false)));
            app.manage(core);
            app.manage(ctx);
            // Off unless the user turned it on: then it connects now.
            tauri::async_runtime::spawn(async move { remote.start().await });
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    begin_shutdown(window.app_handle());
                }
            }
        })
        // One dispatcher for every command (`commands::Ctx::dispatch`), the
        // same one remote requests use. Arguments arrive as JSON.
        .invoke_handler(|invoke| {
            let cmd = invoke.message.command().to_string();
            if !commands::is_command(&cmd) {
                return false;
            }
            let args = match invoke.message.payload() {
                InvokeBody::Json(v) => v.clone(),
                _ => serde_json::Value::Null,
            };
            let ctx = invoke
                .message
                .webview_ref()
                .app_handle()
                .state::<Ctx>()
                .inner()
                .clone();
            invoke.resolver.respond_async(async move {
                ctx.dispatch(Caller::Local, &cmd, args)
                    .await
                    .map_err(tauri::ipc::InvokeError::from)
            });
            true
        })
        .build(tauri::generate_context!())
        .expect("error while building the myDownloader application");

    app.run(|handle, event| {
        // Quit requests that bypass the window (Cmd+Q, OS shutdown) also go
        // through the graceful stop. `app.exit(0)` comes back with a code.
        if let RunEvent::ExitRequested {
            api, code: None, ..
        } = event
        {
            api.prevent_exit();
            begin_shutdown(handle);
        }
    });
}

/// The Android app: a remote control only (see `android.rs`).
#[cfg(target_os = "android")]
#[tauri::mobile_entry_point]
pub fn run() {
    android::run()
}
