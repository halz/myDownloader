//! Tauri commands: one per entry of `Commands` in `src/lib/types.ts`, each a
//! thin delegation to `mydownloader_core::Core`. Errors are plain strings.
//!
//! Every command settles: a panic inside one (a bug) is turned into a
//! rejected promise instead of leaving the UI waiting forever.

use mydownloader_core::{
    AccountState, AiKeyStatus, AiProvider, ApiStatus, BookInfo, Core, DownloadPackage,
    FolderListing, LinkCheckResult, NewLink, RemoteFile, RenameOptions, RenameRow, RevealTarget,
    Settings, SortColumn, SortDirection, TitleKey, WatchPage,
};
use std::future::Future;
use std::panic::{catch_unwind, AssertUnwindSafe};
use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

type R<T> = Result<T, String>;

/// Runs an async command body on its own task: a panic comes back as an
/// error. (A panic in the command's own future would end the invoke without
/// an answer.)
async fn guarded<T, F>(fut: F) -> R<T>
where
    T: Send + 'static,
    F: Future<Output = R<T>> + Send + 'static,
{
    match tauri::async_runtime::spawn(fut).await {
        Ok(r) => r,
        Err(e) => Err(format!("Internal error (the command crashed): {e}")),
    }
}

/// Same for a synchronous command body.
fn caught<T>(f: impl FnOnce() -> R<T>) -> R<T> {
    catch_unwind(AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err("Internal error (the command crashed)".to_string()))
}

#[tauri::command]
pub fn get_account(core: State<'_, Core>) -> AccountState {
    core.get_account()
}

#[tauri::command]
pub async fn refresh_account(core: State<'_, Core>) -> R<AccountState> {
    let core = core.inner().clone();
    guarded(async move { core.refresh_account().await }).await
}

#[tauri::command]
pub async fn login(
    core: State<'_, Core>,
    email: String,
    password: String,
    code: Option<String>,
    remember: bool,
) -> R<AccountState> {
    let core = core.inner().clone();
    guarded(async move { core.login(email, password, code, remember).await }).await
}

#[tauri::command]
pub fn logout(core: State<'_, Core>) {
    core.logout();
}

#[tauri::command]
pub async fn check_links(
    core: State<'_, Core>,
    text: String,
    dest_dir: Option<String>,
    read_pages: bool,
) -> R<LinkCheckResult> {
    let core = core.inner().clone();
    guarded(async move {
        core.check_links(&text, dest_dir.as_deref(), read_pages)
            .await
    })
    .await
}

#[tauri::command]
pub async fn find_existing(
    core: State<'_, Core>,
    dest_dir: String,
    keys: Vec<TitleKey>,
) -> R<Vec<bool>> {
    let core = core.inner().clone();
    guarded(async move { core.find_existing(&dest_dir, keys).await }).await
}

#[tauri::command]
pub fn list_watches(core: State<'_, Core>) -> R<Vec<WatchPage>> {
    caught(|| core.list_watches())
}

#[tauri::command]
pub async fn add_watch(
    core: State<'_, Core>,
    url: String,
    dest_dir: String,
    interval_minutes: u32,
    download_existing: bool,
) -> R<WatchPage> {
    let core = core.inner().clone();
    guarded(async move {
        core.add_watch(&url, &dest_dir, interval_minutes, download_existing)
            .await
    })
    .await
}

#[tauri::command]
pub async fn update_watch(
    core: State<'_, Core>,
    id: i64,
    dest_dir: String,
    interval_minutes: u32,
    enabled: bool,
) -> R<WatchPage> {
    let core = core.inner().clone();
    guarded(async move {
        core.update_watch(id, &dest_dir, interval_minutes, enabled)
            .await
    })
    .await
}

#[tauri::command]
pub async fn remove_watch(core: State<'_, Core>, id: i64) -> R<()> {
    let core = core.inner().clone();
    guarded(async move { core.remove_watch(id).await }).await
}

#[tauri::command]
pub async fn check_watch_now(core: State<'_, Core>, id: i64) -> R<WatchPage> {
    let core = core.inner().clone();
    guarded(async move { core.check_watch_now(id).await }).await
}

#[tauri::command]
pub fn get_ai_key_status(core: State<'_, Core>) -> AiKeyStatus {
    core.get_ai_key_status()
}

#[tauri::command]
pub fn set_ai_key(core: State<'_, Core>, provider: AiProvider, key: String) -> R<AiKeyStatus> {
    caught(|| core.set_ai_key(provider, &key))
}

#[tauri::command]
pub async fn test_ai(core: State<'_, Core>) -> R<()> {
    let core = core.inner().clone();
    guarded(async move { core.test_ai().await }).await
}

#[tauri::command]
pub fn ai_retry_items(core: State<'_, Core>, ids: Vec<i64>) -> R<()> {
    caught(|| core.ai_retry_items(&ids))
}

#[tauri::command]
pub async fn ai_resolve_item(core: State<'_, Core>, id: i64, info: BookInfo) -> R<()> {
    let core = core.inner().clone();
    guarded(async move { core.ai_resolve_item(id, info).await }).await
}

#[tauri::command]
pub async fn add_package(
    core: State<'_, Core>,
    name: String,
    dest_dir: String,
    password: Option<String>,
    links: Vec<NewLink>,
    auto_start: bool,
    package_subfolder: bool,
) -> R<i64> {
    let core = core.inner().clone();
    guarded(async move {
        core.add_package(
            name,
            dest_dir,
            password,
            links,
            auto_start,
            package_subfolder,
        )
        .await
    })
    .await
}

#[tauri::command]
pub fn list_packages(core: State<'_, Core>) -> R<Vec<DownloadPackage>> {
    caught(|| core.list_packages())
}

#[tauri::command]
pub fn start_items(core: State<'_, Core>, ids: Vec<i64>) -> R<()> {
    caught(|| core.start_items(&ids))
}

#[tauri::command]
pub async fn pause_items(core: State<'_, Core>, ids: Vec<i64>) -> R<()> {
    let core = core.inner().clone();
    guarded(async move { core.pause_items(&ids).await }).await
}

#[tauri::command]
pub fn retry_items(core: State<'_, Core>, ids: Vec<i64>) -> R<()> {
    caught(|| core.retry_items(&ids))
}

#[tauri::command]
pub async fn remove_items(core: State<'_, Core>, ids: Vec<i64>, delete_files: bool) -> R<()> {
    let core = core.inner().clone();
    guarded(async move { core.remove_items(&ids, delete_files).await }).await
}

#[tauri::command]
pub async fn remove_packages(core: State<'_, Core>, ids: Vec<i64>, delete_files: bool) -> R<()> {
    let core = core.inner().clone();
    guarded(async move { core.remove_packages(&ids, delete_files).await }).await
}

#[tauri::command]
pub fn start_all(core: State<'_, Core>) -> R<()> {
    caught(|| core.start_all())
}

#[tauri::command]
pub async fn pause_all(core: State<'_, Core>) -> R<()> {
    let core = core.inner().clone();
    guarded(async move { core.pause_all().await }).await
}

#[tauri::command]
pub fn clear_completed(core: State<'_, Core>) -> R<()> {
    caught(|| core.clear_completed())
}

#[tauri::command]
pub async fn extract_package(core: State<'_, Core>, package_id: i64) -> R<()> {
    let core = core.inner().clone();
    guarded(async move { core.extract_package(package_id).await }).await
}

/// Shows an item in the OS file manager, using the paths the backend really
/// uses: the finished file selected when it exists, otherwise the folder it is
/// or will be downloaded into. Nothing is created.
#[tauri::command]
pub async fn reveal_item(app: AppHandle, core: State<'_, Core>, id: i64) -> R<()> {
    let core = core.inner().clone();
    guarded(async move {
        match core.reveal_target(id)? {
            RevealTarget::File(p) => {
                // Selecting a file needs the desktop's file-manager service
                // (D-Bus on Linux). Without it, open the folder instead.
                if app.opener().reveal_item_in_dir(&p).is_ok() {
                    return Ok(());
                }
                let dir = p.parent().map(|d| d.to_string_lossy().into_owned());
                app.opener()
                    .open_path(dir.unwrap_or_default(), None::<&str>)
                    .map_err(|e| format!("Cannot show the file: {e}"))
            }
            RevealTarget::Dir(d) => app
                .opener()
                .open_path(d.to_string_lossy(), None::<&str>)
                .map_err(|e| format!("Cannot open the folder: {e}")),
        }
    })
    .await
}

/// Opens a package's destination folder in the OS file manager.
#[tauri::command]
pub async fn open_package_dir(app: AppHandle, core: State<'_, Core>, package_id: i64) -> R<()> {
    let core = core.inner().clone();
    guarded(async move {
        let dir = core.package_dir(package_id)?;
        app.opener()
            .open_path(dir.to_string_lossy(), None::<&str>)
            .map_err(|e| format!("Cannot open the folder: {e}"))
    })
    .await
}

#[tauri::command]
pub fn get_api_status(core: State<'_, Core>) -> ApiStatus {
    core.get_api_status()
}

#[tauri::command]
pub fn resume_api(core: State<'_, Core>) -> ApiStatus {
    core.resume_api()
}

#[tauri::command]
pub async fn browse_folder(
    core: State<'_, Core>,
    folder_id: Option<String>,
    page: u32,
    sort_column: SortColumn,
    sort_direction: SortDirection,
) -> R<FolderListing> {
    let core = core.inner().clone();
    guarded(async move {
        core.browse_folder(folder_id, page, sort_column, sort_direction)
            .await
    })
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn add_remote(
    core: State<'_, Core>,
    name: String,
    dest_dir: String,
    password: Option<String>,
    files: Vec<RemoteFile>,
    folder_ids: Vec<String>,
    auto_start: bool,
    package_subfolder: bool,
) -> R<i64> {
    let core = core.inner().clone();
    guarded(async move {
        core.add_remote(
            name,
            dest_dir,
            password,
            files,
            folder_ids,
            auto_start,
            package_subfolder,
        )
        .await
    })
    .await
}

/// Looks at the disk for every row: off the UI thread.
#[tauri::command]
pub async fn preview_rename(
    core: State<'_, Core>,
    ids: Vec<i64>,
    options: RenameOptions,
) -> R<Vec<RenameRow>> {
    let core = core.inner().clone();
    guarded(async move {
        tokio::task::spawn_blocking(move || core.preview_rename(&ids, &options))
            .await
            .map_err(|e| format!("Internal error: {e}"))?
    })
    .await
}

#[tauri::command]
pub async fn rename_items(
    core: State<'_, Core>,
    ids: Vec<i64>,
    options: RenameOptions,
) -> R<Vec<RenameRow>> {
    let core = core.inner().clone();
    guarded(async move { core.rename_items(&ids, &options).await }).await
}

#[tauri::command]
pub fn get_settings(core: State<'_, Core>) -> Settings {
    core.get_settings()
}

#[tauri::command]
pub fn set_settings(core: State<'_, Core>, settings: Settings) -> R<Settings> {
    caught(|| core.set_settings(settings))
}

#[tauri::command]
pub fn open_log_dir(app: AppHandle, core: State<'_, Core>) -> R<()> {
    let dir = core.log_dir();
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create the log folder: {e}"))?;
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| format!("Cannot open the log folder: {e}"))
}
