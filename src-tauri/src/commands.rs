//! Tauri commands: one per entry of `Commands` in `src/lib/types.ts`, each a
//! thin delegation to `mydownloader_core::Core`. Errors are plain strings.

use mydownloader_core::{
    AccountState, CheckedLink, Core, DownloadPackage, FolderListing, NewLink, RemoteFile, Settings,
    SortColumn, SortDirection,
};
use tauri::{AppHandle, State};
use tauri_plugin_opener::OpenerExt;

type R<T> = Result<T, String>;

#[tauri::command]
pub fn get_account(core: State<'_, Core>) -> AccountState {
    core.get_account()
}

#[tauri::command]
pub async fn refresh_account(core: State<'_, Core>) -> R<AccountState> {
    core.refresh_account().await
}

#[tauri::command]
pub async fn login(
    core: State<'_, Core>,
    email: String,
    password: String,
    code: Option<String>,
    remember: bool,
) -> R<AccountState> {
    core.login(email, password, code, remember).await
}

#[tauri::command]
pub fn logout(core: State<'_, Core>) {
    core.logout();
}

#[tauri::command]
pub async fn check_links(core: State<'_, Core>, text: String) -> R<Vec<CheckedLink>> {
    core.check_links(&text).await
}

#[tauri::command]
pub async fn add_package(
    core: State<'_, Core>,
    name: String,
    dest_dir: String,
    password: Option<String>,
    links: Vec<NewLink>,
    auto_start: bool,
) -> R<i64> {
    core.add_package(name, dest_dir, password, links, auto_start)
        .await
}

#[tauri::command]
pub fn list_packages(core: State<'_, Core>) -> R<Vec<DownloadPackage>> {
    core.list_packages()
}

#[tauri::command]
pub fn start_items(core: State<'_, Core>, ids: Vec<i64>) -> R<()> {
    core.start_items(&ids)
}

#[tauri::command]
pub async fn pause_items(core: State<'_, Core>, ids: Vec<i64>) -> R<()> {
    core.pause_items(&ids).await
}

#[tauri::command]
pub fn retry_items(core: State<'_, Core>, ids: Vec<i64>) -> R<()> {
    core.retry_items(&ids)
}

#[tauri::command]
pub async fn remove_items(core: State<'_, Core>, ids: Vec<i64>, delete_files: bool) -> R<()> {
    core.remove_items(&ids, delete_files).await
}

#[tauri::command]
pub async fn remove_packages(core: State<'_, Core>, ids: Vec<i64>, delete_files: bool) -> R<()> {
    core.remove_packages(&ids, delete_files).await
}

#[tauri::command]
pub fn start_all(core: State<'_, Core>) -> R<()> {
    core.start_all()
}

#[tauri::command]
pub async fn pause_all(core: State<'_, Core>) -> R<()> {
    core.pause_all().await
}

#[tauri::command]
pub fn clear_completed(core: State<'_, Core>) -> R<()> {
    core.clear_completed()
}

#[tauri::command]
pub async fn extract_package(core: State<'_, Core>, package_id: i64) -> R<()> {
    core.extract_package(package_id).await
}

#[tauri::command]
pub async fn browse_folder(
    core: State<'_, Core>,
    folder_id: Option<String>,
    page: u32,
    sort_column: SortColumn,
    sort_direction: SortDirection,
) -> R<FolderListing> {
    core.browse_folder(folder_id, page, sort_column, sort_direction)
        .await
}

#[tauri::command]
pub async fn add_remote(
    core: State<'_, Core>,
    name: String,
    dest_dir: String,
    password: Option<String>,
    files: Vec<RemoteFile>,
    folder_ids: Vec<String>,
    auto_start: bool,
) -> R<i64> {
    core.add_remote(name, dest_dir, password, files, folder_ids, auto_start)
        .await
}

#[tauri::command]
pub fn get_settings(core: State<'_, Core>) -> Settings {
    core.get_settings()
}

#[tauri::command]
pub fn set_settings(core: State<'_, Core>, settings: Settings) -> R<Settings> {
    core.set_settings(settings)
}

#[tauri::command]
pub fn open_log_dir(app: AppHandle, core: State<'_, Core>) -> R<()> {
    let dir = core.log_dir();
    std::fs::create_dir_all(dir).map_err(|e| format!("Cannot create the log folder: {e}"))?;
    app.opener()
        .open_path(dir.to_string_lossy(), None::<&str>)
        .map_err(|e| format!("Cannot open the log folder: {e}"))
}
