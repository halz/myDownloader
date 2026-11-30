//! Android share menu: text shared to myDownloader from another app arrives
//! in the webview as the `share:received` event (`{ text }`).
//!
//! The Kotlin side (`android/`) reads the `ACTION_SEND` intent, both the one
//! that started the app and the ones that arrive while it runs
//! (`onNewIntent`), and pushes the text through a channel to this crate. The
//! webview cannot hear an event before its listener exists, so a share that
//! arrives early (cold start) is held until the UI says it is `ready`.
//!
//! Desktop builds compile this crate but never register it.

use serde::Deserialize;
use std::sync::Mutex;
use tauri::plugin::{Builder, TauriPlugin};
use tauri::{AppHandle, Emitter, Manager, Runtime, State};

/// The event the UI listens for (`Events['share:received']`).
pub const EVENT: &str = "share:received";

/// More than this many shares waiting for the UI are not kept (the oldest go).
const MAX_HELD: usize = 8;

/// The shares that wait for the UI, and whether it is listening yet.
#[derive(Default)]
struct Held {
    ready: bool,
    texts: Vec<String>,
}

impl Held {
    /// A share arrived: `Some` when it can be delivered now.
    fn receive(&mut self, text: String) -> Option<String> {
        if self.ready {
            return Some(text);
        }
        if self.texts.len() >= MAX_HELD {
            self.texts.remove(0);
        }
        self.texts.push(text);
        None
    }

    /// The UI listens now: what was held, oldest first.
    fn mark_ready(&mut self) -> Vec<String> {
        self.ready = true;
        std::mem::take(&mut self.texts)
    }
}

#[derive(Default)]
struct Shares(Mutex<Held>);

fn deliver<R: Runtime>(app: &AppHandle<R>, text: String) {
    let _ = app.emit(EVENT, serde_json::json!({ "text": text }));
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn receive<R: Runtime>(app: &AppHandle<R>, text: String) {
    let next = app.state::<Shares>().0.lock().unwrap().receive(text);
    if let Some(text) = next {
        deliver(app, text);
    }
}

/// What the Kotlin plugin sends: `{ "text": "..." }`.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Deserialize)]
struct Shared {
    text: String,
}

/// Called by the UI once its `share:received` listener exists: delivers what
/// arrived before, and everything from now on at once.
#[tauri::command]
fn ready<R: Runtime>(app: AppHandle<R>, shares: State<'_, Shares>) {
    let held = shares.0.lock().unwrap().mark_ready();
    for text in held {
        deliver(&app, text);
    }
}

pub fn init<R: Runtime>() -> TauriPlugin<R> {
    Builder::new("share-intent")
        .invoke_handler(tauri::generate_handler![ready])
        .setup(|app, api| {
            app.manage(Shares::default());
            #[cfg(target_os = "android")]
            {
                use tauri::ipc::{Channel, InvokeResponseBody};
                let handle = api.register_android_plugin(
                    "io.github.halz.mydownloader.share",
                    "ShareIntentPlugin",
                )?;
                let target = app.clone();
                let channel = Channel::<serde_json::Value>::new(move |body| {
                    if let InvokeResponseBody::Json(json) = body {
                        if let Ok(s) = serde_json::from_str::<Shared>(&json) {
                            if !s.text.is_empty() {
                                receive(&target, s.text);
                            }
                        }
                    }
                    Ok(())
                });
                // Not on the setup thread: the plugin answers on the main one.
                tauri::async_runtime::spawn(async move {
                    let _ = handle
                        .run_mobile_plugin_async::<()>(
                            "registerListener",
                            serde_json::json!({ "event": "share", "handler": channel }),
                        )
                        .await;
                });
            }
            #[cfg(not(target_os = "android"))]
            let _ = api;
            Ok(())
        })
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_before_the_ui_is_ready_is_held_then_delivered_in_order() {
        let mut h = Held::default();
        assert_eq!(h.receive("a".into()), None);
        assert_eq!(h.receive("b".into()), None);
        assert_eq!(h.mark_ready(), vec!["a".to_string(), "b".to_string()]);
        assert!(h.mark_ready().is_empty());
    }

    #[test]
    fn a_share_after_ready_is_delivered_at_once() {
        let mut h = Held::default();
        h.mark_ready();
        assert_eq!(h.receive("c".into()), Some("c".to_string()));
        assert!(h.texts.is_empty());
    }

    #[test]
    fn only_the_newest_shares_are_held() {
        let mut h = Held::default();
        for i in 0..(MAX_HELD + 3) {
            h.receive(i.to_string());
        }
        let held = h.mark_ready();
        assert_eq!(held.len(), MAX_HELD);
        assert_eq!(held[0], "3");
    }
}
