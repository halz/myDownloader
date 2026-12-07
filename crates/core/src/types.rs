//! IPC DTOs. These mirror `src/lib/types.ts` exactly (camelCase JSON).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountState {
    pub logged_in: bool,
    pub email: Option<String>,
    pub is_premium: bool,
    pub premium_end_time: Option<i64>,
    pub traffic_left: Option<i64>,
    pub traffic_total: Option<i64>,
    pub credentials_saved: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemState {
    Queued,
    Resolving,
    Downloading,
    Verifying,
    Paused,
    Completed,
    Failed,
}

impl ItemState {
    pub fn as_str(self) -> &'static str {
        match self {
            ItemState::Queued => "queued",
            ItemState::Resolving => "resolving",
            ItemState::Downloading => "downloading",
            ItemState::Verifying => "verifying",
            ItemState::Paused => "paused",
            ItemState::Completed => "completed",
            ItemState::Failed => "failed",
        }
    }
    pub fn parse(s: &str) -> ItemState {
        match s {
            "queued" => ItemState::Queued,
            "resolving" => ItemState::Resolving,
            "downloading" => ItemState::Downloading,
            "verifying" => ItemState::Verifying,
            "completed" => ItemState::Completed,
            "failed" => ItemState::Failed,
            _ => ItemState::Paused,
        }
    }
    /// States in which a worker owns the item.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            ItemState::Resolving | ItemState::Downloading | ItemState::Verifying
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExtractState {
    None,
    Extracting,
    Done,
    Failed,
}

impl ExtractState {
    pub fn as_str(self) -> &'static str {
        match self {
            ExtractState::None => "none",
            ExtractState::Extracting => "extracting",
            ExtractState::Done => "done",
            ExtractState::Failed => "failed",
        }
    }
    pub fn parse(s: &str) -> ExtractState {
        match s {
            "extracting" => ExtractState::Extracting,
            "done" => ExtractState::Done,
            "failed" => ExtractState::Failed,
            _ => ExtractState::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadItem {
    pub id: i64,
    pub package_id: i64,
    pub file_id: String,
    pub url: String,
    pub name: String,
    pub relative_dir: String,
    pub size: u64,
    pub downloaded: u64,
    pub state: ItemState,
    pub error: Option<String>,
    pub speed: u64,
    /// True once the finished file's MD5 matched the hash from the API.
    pub verified: bool,
    pub ai_state: AiState,
    pub ai_error: Option<String>,
}

/// Cover-based renaming of an item; see `AiState` in `types.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AiState {
    None,
    Pending,
    Processing,
    Done,
    Failed,
}

impl AiState {
    pub fn as_str(self) -> &'static str {
        match self {
            AiState::None => "none",
            AiState::Pending => "pending",
            AiState::Processing => "processing",
            AiState::Done => "done",
            AiState::Failed => "failed",
        }
    }
    pub fn parse(s: &str) -> AiState {
        match s {
            "pending" => AiState::Pending,
            "processing" => AiState::Processing,
            "done" => AiState::Done,
            "failed" => AiState::Failed,
            _ => AiState::None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadPackage {
    pub id: i64,
    pub name: String,
    pub dest_dir: String,
    pub created_at: i64,
    pub has_password: bool,
    pub extract_state: ExtractState,
    pub extract_progress: f64,
    pub extract_error: Option<String>,
    pub items: Vec<DownloadItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkStatus {
    Online,
    Offline,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckedLink {
    pub url: String,
    pub file_id: String,
    pub name: Option<String>,
    pub size: Option<u64>,
    pub status: LinkStatus,
    pub relative_dir: String,
    pub error: Option<String>,
    pub source_url: Option<String>,
    pub title_key: Option<TitleKey>,
    pub exists_locally: bool,
    /// The `url` of the earlier link of this result that is the same volume
    /// of the same work (and is the one kept), or null.
    pub duplicate_of: Option<String>,
}

/// What a file "is", independent of how it is named.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TitleKey {
    pub title: String,
    pub volume: String,
    /// Which piece of a split archive this is (`` for a whole file, `2` for
    /// `.part2.rar` / `.002`), so the parts of one book never count as each
    /// other's duplicates.
    #[serde(default)]
    pub part: String,
    /// The folded author / circle / category bracket in front of the name
    /// (`` when there is none). Two names with different ones are different
    /// books; one without matches either. Not part of the UI contract: the
    /// UI hands the key back unchanged, a key without it just matches more
    /// loosely.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub variant: String,
}

/// A web page that was read for links.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageInfo {
    pub url: String,
    pub title: String,
    pub clean_title: String,
    pub link_count: u32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkCheckResult {
    pub links: Vec<CheckedLink>,
    pub pages: Vec<PageInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchPage {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub interval_minutes: u32,
    pub dest_dir: String,
    pub enabled: bool,
    pub last_checked_at: Option<i64>,
    pub last_added_at: Option<i64>,
    pub last_error: Option<String>,
    pub known_links: u32,
    pub added_links: u32,
    /// Links currently held back because the same book already exists. They
    /// are judged again at every check and queued once that is no longer true.
    pub skipped_links: u32,
    /// Name of the packages this watch makes (and of their folder with
    /// `packageSubfolder`); `None`: from the page title.
    pub package_name: Option<String>,
    pub package_subfolder: bool,
    /// Archive password given to the packages this watch makes.
    pub password: Option<String>,
}

/// What a watch is given besides the page, folder and interval.
#[derive(Debug, Clone, Default)]
pub struct WatchOptions {
    pub package_name: Option<String>,
    /// `None`: the global `packageSubfolder` setting at this moment.
    pub package_subfolder: Option<bool>,
    pub password: Option<String>,
    /// Links of the page already dealt with: recorded as seen, never
    /// downloaded by the watch; `download_existing` is then ignored.
    pub seen_links: Option<Vec<String>>,
}

/// A change to a watch's package settings. `None`: leave as it is.
#[derive(Debug, Clone, Default)]
pub struct WatchPackageUpdate {
    pub package_name: Option<Option<String>>,
    pub package_subfolder: Option<bool>,
    pub password: Option<Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleField {
    FileName,
    WorkTitle,
    PackageName,
    Extension,
    SourceUrl,
    Author,
    Publisher,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RuleOp {
    Contains,
    Equals,
    StartsWith,
    EndsWith,
    Regex,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleCondition {
    pub field: RuleField,
    pub op: RuleOp,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub conditions: Vec<RuleCondition>,
    pub dest_dir: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProvider {
    Anthropic,
    OpenaiCompatible,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSettings {
    pub enabled: bool,
    pub provider: AiProvider,
    pub anthropic_model: String,
    pub openai_base_url: String,
    pub openai_model: String,
    pub staging_dir: String,
    pub rename_template: String,
    pub rename_template_no_volume: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiKeyStatus {
    pub anthropic: bool,
    pub openai_compatible: bool,
}

/// What the AI read from a cover.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookInfo {
    pub title: String,
    #[serde(default)]
    pub volume: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub confidence: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewLink {
    pub url: String,
    pub file_id: String,
    pub name: Option<String>,
    pub size: Option<u64>,
    #[serde(default)]
    pub relative_dir: String,
    #[serde(default)]
    pub source_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFolder {
    pub folder_id: String,
    pub parent_folder_id: Option<String>,
    pub name: String,
    pub nb_folders: u64,
    pub nb_files: u64,
    pub size_files: u64,
    pub created: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteFile {
    pub file_id: String,
    pub name: String,
    pub size: u64,
    pub created: i64,
    pub url: String,
    #[serde(default)]
    pub hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortColumn {
    Name,
    Created,
    Size,
}

impl SortColumn {
    pub fn as_str(self) -> &'static str {
        match self {
            SortColumn::Name => "name",
            SortColumn::Created => "created",
            SortColumn::Size => "size",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum SortDirection {
    Asc,
    Desc,
}

impl SortDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            SortDirection::Asc => "ASC",
            SortDirection::Desc => "DESC",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    pub folder: RemoteFolder,
    pub folders: Vec<RemoteFolder>,
    pub files: Vec<RemoteFile>,
    pub page: u32,
    pub total_pages: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Ja,
    En,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub default_dest_dir: String,
    pub recent_dest_dirs: Vec<String>,
    pub max_concurrent_downloads: u32,
    pub connections_per_file: u32,
    pub speed_limit_enabled: bool,
    pub speed_limit_kib: u64,
    pub auto_start: bool,
    pub verify_md5: bool,
    pub clipboard_monitor: bool,
    pub auto_extract: bool,
    pub extract_to_subfolder: bool,
    pub delete_archives_after_extract: bool,
    pub extract_passwords: Vec<String>,
    pub notify_on_complete: bool,
    pub api_log: bool,
    pub language: Language,
    pub skip_existing: bool,
    pub skip_duplicate_volumes: bool,
    pub package_subfolder: bool,
    pub package_name_from_page_title: bool,
    pub group_by_work_title: bool,
    pub folder_rules: Vec<FolderRule>,
    pub ai: AiSettings,
}

impl Settings {
    pub fn with_defaults(default_dest_dir: String) -> Settings {
        Settings {
            recent_dest_dirs: vec![],
            max_concurrent_downloads: 3,
            connections_per_file: 1,
            speed_limit_enabled: false,
            speed_limit_kib: 1024,
            auto_start: true,
            verify_md5: true,
            clipboard_monitor: true,
            auto_extract: true,
            extract_to_subfolder: true,
            delete_archives_after_extract: false,
            extract_passwords: vec![],
            notify_on_complete: true,
            api_log: false,
            language: Language::Ja,
            skip_existing: true,
            skip_duplicate_volumes: true,
            package_subfolder: true,
            package_name_from_page_title: true,
            group_by_work_title: false,
            folder_rules: vec![],
            ai: AiSettings {
                enabled: false,
                provider: AiProvider::Anthropic,
                anthropic_model: "claude-opus-5-5".into(),
                openai_base_url: "https://api.openai.com/v1".into(),
                openai_model: String::new(),
                staging_dir: std::path::Path::new(&default_dest_dir)
                    .join("_AI未処理")
                    .to_string_lossy()
                    .into_owned(),
                rename_template: "{title} 第{volume2}巻".into(),
                rename_template_no_volume: "{title}".into(),
            },
            default_dest_dir,
        }
    }

    /// Clamps values to the documented ranges.
    pub fn normalized(mut self) -> Settings {
        self.max_concurrent_downloads = self.max_concurrent_downloads.clamp(1, 10);
        self.connections_per_file = self.connections_per_file.clamp(1, 8);
        self.speed_limit_kib = self.speed_limit_kib.max(1);
        self.recent_dest_dirs.truncate(10);
        self
    }
}

// ----------------------------------------------------------------- events

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressItem {
    pub id: i64,
    pub downloaded: u64,
    pub speed: u64,
    pub state: ItemState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressEvent {
    pub items: Vec<ProgressItem>,
    pub total_speed: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractEvent {
    pub package_id: i64,
    pub state: ExtractState,
    pub progress: f64,
    pub current_file: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthReason {
    SessionExpired,
    TwoFactor,
    InvalidCredentials,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthRequiredEvent {
    pub reason: AuthReason,
    pub message: String,
}

/// While the Rapidgator API keeps failing the queue is put on hold; see
/// `ApiStatus` in `types.ts`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiStatus {
    pub available: bool,
    pub message: Option<String>,
    /// Unix seconds of the next automatic attempt.
    pub retry_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageCompletedEvent {
    pub package_id: i64,
    pub name: String,
    pub dest_dir: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipboardLinksEvent {
    pub text: String,
}

/// Serializes as `{"event": "<name>", "payload": ...}` where `<name>` is one
/// of the keys of `Events` in `types.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", content = "payload")]
pub enum CoreEvent {
    #[serde(rename = "downloads:progress")]
    DownloadsProgress(ProgressEvent),
    #[serde(rename = "downloads:changed")]
    DownloadsChanged,
    #[serde(rename = "downloads:package-completed")]
    PackageCompleted(PackageCompletedEvent),
    #[serde(rename = "extract:progress")]
    ExtractProgress(ExtractEvent),
    #[serde(rename = "clipboard:links")]
    ClipboardLinks(ClipboardLinksEvent),
    #[serde(rename = "account:changed")]
    AccountChanged(AccountState),
    #[serde(rename = "api:status")]
    ApiStatus(ApiStatus),
    #[serde(rename = "auth:required")]
    AuthRequired(AuthRequiredEvent),
    #[serde(rename = "watches:changed")]
    WatchesChanged,
    #[serde(rename = "watches:added")]
    WatchesAdded(WatchesAddedEvent),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchesAddedEvent {
    pub watch_id: i64,
    pub title: String,
    pub count: u32,
    /// Links of the same check that were held back (already existing, or a
    /// duplicate volume).
    pub skipped: u32,
}

impl CoreEvent {
    /// The Tauri event name.
    pub fn name(&self) -> &'static str {
        match self {
            CoreEvent::DownloadsProgress(_) => "downloads:progress",
            CoreEvent::DownloadsChanged => "downloads:changed",
            CoreEvent::PackageCompleted(_) => "downloads:package-completed",
            CoreEvent::ExtractProgress(_) => "extract:progress",
            CoreEvent::ClipboardLinks(_) => "clipboard:links",
            CoreEvent::AccountChanged(_) => "account:changed",
            CoreEvent::ApiStatus(_) => "api:status",
            CoreEvent::AuthRequired(_) => "auth:required",
            CoreEvent::WatchesChanged => "watches:changed",
            CoreEvent::WatchesAdded(_) => "watches:added",
        }
    }

    /// The event payload as JSON (`null` for `downloads:changed`).
    pub fn payload(&self) -> serde_json::Value {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(mut m)) => {
                m.remove("payload").unwrap_or(serde_json::Value::Null)
            }
            _ => serde_json::Value::Null,
        }
    }
}

/// Cheap, cloneable event sender.
#[derive(Clone)]
pub struct EventBus {
    tx: tokio::sync::broadcast::Sender<CoreEvent>,
}

impl EventBus {
    pub fn new() -> EventBus {
        EventBus {
            tx: tokio::sync::broadcast::channel(4096).0,
        }
    }
    pub fn emit(&self, e: CoreEvent) {
        let _ = self.tx.send(e);
    }
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<CoreEvent> {
        self.tx.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------- batch rename

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameOptions {
    pub find: String,
    pub replace: String,
    pub regex: bool,
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenameStatus {
    Ok,
    Unchanged,
    Conflict,
    Invalid,
    Busy,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameRow {
    pub id: i64,
    pub old_name: String,
    pub new_name: String,
    pub status: RenameStatus,
    pub error: Option<String>,
}

/// Result of `add_links_text` (see `src/lib/types.ts`, `AddLinksResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddLinksResult {
    /// Links queued for download.
    pub queued: u32,
    /// Links held back as existing, duplicate or offline.
    pub skipped: u32,
    /// The PC was offline: the request waits (set by the remote layer).
    pub deferred: bool,
}
