//! Clipboard monitor: while `settings.clipboardMonitor` is on, polls the
//! clipboard text about once a second and publishes `clipboard:links` when it
//! changes to something that contains a Rapidgator link.

use mydownloader_core::links::extract_links;
use mydownloader_core::{ClipboardLinksEvent, Core, CoreEvent};
use std::time::Duration;
use tauri::{AppHandle, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;

const POLL: Duration = Duration::from_secs(1);

/// The decision logic, free of any I/O so it can be tested.
#[derive(Default)]
pub struct Tracker {
    /// Last clipboard text seen while the monitor was on. `None` = not primed.
    baseline: Option<String>,
    was_focused: bool,
}

impl Tracker {
    /// One poll. Returns the text to publish, if any.
    ///
    /// * Switching the monitor on only records the current content.
    /// * A change counts as made by this app (and is ignored) when the window
    ///   was focused at the previous poll and still is: the UI's own "copy
    ///   link" button. A change followed by the user switching to the app
    ///   within one poll interval is still delivered.
    pub fn tick(&mut self, enabled: bool, text: Option<String>, focused: bool) -> Option<String> {
        let was_focused = std::mem::replace(&mut self.was_focused, focused);
        if !enabled {
            self.baseline = None;
            return None;
        }
        // Non-text content (image, files) counts as empty text.
        let text = text.unwrap_or_default();
        let Some(prev) = self.baseline.as_deref() else {
            self.baseline = Some(text);
            return None;
        };
        if prev == text {
            return None;
        }
        let own_change = focused && was_focused;
        self.baseline = Some(text.clone());
        if own_change || extract_links(&text).is_empty() {
            return None;
        }
        Some(text)
    }
}

fn main_window_focused(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false)
}

/// One poll decision, shielded: a panic while looking at clipboard text
/// (arbitrary user content) is logged and counts as "nothing to publish",
/// never as the end of the monitor.
fn safe_tick(
    tracker: &mut Tracker,
    enabled: bool,
    text: Option<String>,
    focused: bool,
) -> Option<String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tracker.tick(enabled, text, focused)
    }))
    .unwrap_or_else(|_| {
        eprintln!("myDownloader: clipboard check failed unexpectedly; skipping this content");
        None
    })
}

async fn poll_loop(app: AppHandle, core: Core) {
    let mut tracker = Tracker::default();
    let mut interval = tokio::time::interval(POLL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        let enabled = core.get_settings().clipboard_monitor;
        let text = if enabled {
            // Off the main thread: reading can block on Linux.
            let handle = app.clone();
            tauri::async_runtime::spawn_blocking(move || handle.clipboard().read_text().ok())
                .await
                .ok()
                .flatten()
        } else {
            None
        };
        let focused = main_window_focused(&app);
        if let Some(text) = safe_tick(&mut tracker, enabled, text, focused) {
            core.emit(CoreEvent::ClipboardLinks(ClipboardLinksEvent { text }));
        }
    }
}

/// Spawns the polling task. It follows the setting on every tick, so there is
/// nothing to start or stop explicitly. It never touches window focus. If the
/// loop ever dies from a panic it is logged and started again: the monitor
/// must not end silently.
pub fn spawn(app: AppHandle, core: Core) {
    tauri::async_runtime::spawn(async move {
        loop {
            let run = tauri::async_runtime::spawn(poll_loop(app.clone(), core.clone()));
            match run.await {
                Ok(()) => break,
                Err(e) => {
                    eprintln!("myDownloader: clipboard monitor crashed ({e}); restarting");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://rapidgator.net/file/0123456789abcdef0123456789abcdef/a.rar.html";

    fn t(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn existing_content_is_not_published() {
        let mut k = Tracker::default();
        assert_eq!(k.tick(true, t(LINK), false), None);
        assert_eq!(k.tick(true, t(LINK), false), None);
    }

    #[test]
    fn change_with_link_is_published_once() {
        let mut k = Tracker::default();
        assert_eq!(k.tick(true, t("hello"), false), None);
        assert_eq!(k.tick(true, t(LINK), false), t(LINK));
        assert_eq!(k.tick(true, t(LINK), false), None);
    }

    #[test]
    fn change_without_link_is_ignored() {
        let mut k = Tracker::default();
        k.tick(true, t("a"), false);
        assert_eq!(k.tick(true, t("https://example.com/file/1"), false), None);
    }

    #[test]
    fn switching_on_primes_again() {
        let mut k = Tracker::default();
        k.tick(true, t("a"), false);
        k.tick(false, t(LINK), false);
        // Monitor switched back on with a link already on the clipboard.
        assert_eq!(k.tick(true, t(LINK), false), None);
        assert_eq!(k.tick(true, t(LINK), false), None);
    }

    #[test]
    fn own_copy_while_focused_is_ignored_and_not_replayed() {
        let mut k = Tracker::default();
        k.tick(true, t("a"), true);
        assert_eq!(k.tick(true, t(LINK), true), None);
        // Window loses focus afterwards: still the same text, no event.
        assert_eq!(k.tick(true, t(LINK), false), None);
    }

    #[test]
    fn copy_elsewhere_then_switch_to_app_is_delivered() {
        let mut k = Tracker::default();
        k.tick(true, t("a"), false);
        assert_eq!(k.tick(true, t(LINK), true), t(LINK));
    }

    #[test]
    fn japanese_text_around_a_link_is_published_and_never_panics() {
        let mut k = Tracker::default();
        k.tick(true, t("a"), false);
        let jp = "こちら→https://rapidgator.net/file/12345/a.rar.htmlです。次のリンク";
        assert_eq!(safe_tick(&mut k, true, t(jp), false), t(jp));
        let jp2 = "https://rapidgator.net/folder/777/旅行";
        assert_eq!(safe_tick(&mut k, true, t(jp2), false), t(jp2));
    }

    #[test]
    fn non_text_clipboard_counts_as_empty() {
        let mut k = Tracker::default();
        k.tick(true, t(LINK), false);
        assert_eq!(k.tick(true, None, false), None);
        // The same link copied again after an image is a new change.
        assert_eq!(k.tick(true, t(LINK), false), t(LINK));
    }
}
