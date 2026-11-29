//! myDownloader desktop shell: wires `mydownloader-core` into a Tauri window.

mod clipboard;
mod commands;
mod secrets;

use mydownloader_core::{Core, CoreConfig};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};
use tokio::sync::broadcast::error::RecvError;

/// Upper bound for the graceful stop on exit; offsets are saved well before.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(15);

struct ShuttingDown(AtomicBool);

fn default_download_dir(app: &AppHandle) -> PathBuf {
    let path = app.path();
    path.download_dir()
        .or_else(|_| path.home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(|_| PathBuf::from("."))
}

/// Debug builds only: `MYDOWNLOADER_API_BASE` points the app at a local mock
/// of the Rapidgator API. The whole override is compiled out of release builds.
#[cfg(debug_assertions)]
fn apply_debug_overrides(cfg: &mut CoreConfig) {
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

#[cfg(not(debug_assertions))]
fn apply_debug_overrides(_cfg: &mut CoreConfig) {}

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

fn focus_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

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
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if tokio::time::timeout(SHUTDOWN_TIMEOUT, core.shutdown())
            .await
            .is_err()
        {
            eprintln!("myDownloader: shutdown timed out");
        }
        app.exit(0);
    });
}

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
            forward_events(handle.clone(), &core);
            clipboard::spawn(handle.clone(), core.clone());
            app.manage(ShuttingDown(AtomicBool::new(false)));
            app.manage(core);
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
        .invoke_handler(tauri::generate_handler![
            commands::get_account,
            commands::refresh_account,
            commands::login,
            commands::logout,
            commands::check_links,
            commands::find_existing,
            commands::list_watches,
            commands::add_watch,
            commands::update_watch,
            commands::remove_watch,
            commands::check_watch_now,
            commands::get_ai_key_status,
            commands::set_ai_key,
            commands::test_ai,
            commands::ai_retry_items,
            commands::ai_resolve_item,
            commands::preview_rename,
            commands::rename_items,
            commands::add_package,
            commands::list_packages,
            commands::start_items,
            commands::pause_items,
            commands::retry_items,
            commands::remove_items,
            commands::remove_packages,
            commands::start_all,
            commands::pause_all,
            commands::clear_completed,
            commands::extract_package,
            commands::reveal_item,
            commands::open_package_dir,
            commands::get_api_status,
            commands::resume_api,
            commands::browse_folder,
            commands::add_remote,
            commands::get_settings,
            commands::set_settings,
            commands::open_log_dir,
        ])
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
