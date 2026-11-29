/**
 * IPC contract between the React UI and the Rust backend.
 *
 * This file is the single source of truth: the Tauri commands in
 * `src-tauri/src/commands.rs` and the serde DTOs in `crates/core` must match
 * it exactly. All payloads are camelCase JSON. Sizes are bytes, times are unix
 * seconds, ids of local records are integers, Rapidgator ids are strings.
 */

// ---------------------------------------------------------------- account

export interface AccountState {
  loggedIn: boolean;
  email: string | null;
  isPremium: boolean;
  /** Premium expiry, unix seconds. */
  premiumEndTime: number | null;
  trafficLeft: number | null;
  trafficTotal: number | null;
  /** True when credentials are stored in the OS keychain. */
  credentialsSaved: boolean;
}

// -------------------------------------------------------------- downloads

export type ItemState =
  | 'queued'
  | 'resolving'
  | 'downloading'
  | 'verifying'
  | 'paused'
  | 'completed'
  | 'failed';

export type ExtractState = 'none' | 'extracting' | 'done' | 'failed';

export interface DownloadItem {
  id: number;
  packageId: number;
  /** Rapidgator file id. */
  fileId: string;
  url: string;
  name: string;
  /** Sub-directory below the package destination, '' when none. Uses '/'. */
  relativeDir: string;
  /** 0 when not yet known. */
  size: number;
  /**
   * Bytes downloaded. While `verifying` it instead reports the progress of
   * joining segments and checking the MD5, scaled onto `size`.
   */
  downloaded: number;
  state: ItemState;
  /** Human readable failure reason (API `details` text when available). */
  error: string | null;
  /** Bytes per second, 0 unless downloading. */
  speed: number;
  /**
   * True once the finished file's MD5 matched the hash from the API. False
   * while unfinished, and for a completed file that could not be verified
   * (verification off, or the API gave no hash).
   */
  verified: boolean;
}

export interface DownloadPackage {
  id: number;
  name: string;
  destDir: string;
  createdAt: number;
  hasPassword: boolean;
  extractState: ExtractState;
  /** 0..1 while extracting. */
  extractProgress: number;
  extractError: string | null;
  items: DownloadItem[];
}

// ----------------------------------------------------------- link grabber

export type LinkStatus = 'online' | 'offline' | 'unknown';

/** One downloadable file found in pasted text (folder links are expanded). */
export interface CheckedLink {
  url: string;
  fileId: string;
  name: string | null;
  size: number | null;
  status: LinkStatus;
  /** Set when the file came from a folder link; '' otherwise. */
  relativeDir: string;
  error: string | null;
}

/** A link the user accepted in the add dialog. */
export interface NewLink {
  url: string;
  fileId: string;
  name: string | null;
  size: number | null;
  relativeDir: string;
}

// --------------------------------------------------------------- my files

export interface RemoteFolder {
  folderId: string;
  parentFolderId: string | null;
  name: string;
  nbFolders: number;
  nbFiles: number;
  sizeFiles: number;
  created: number;
}

export interface RemoteFile {
  fileId: string;
  name: string;
  size: number;
  created: number;
  url: string;
  /** MD5 hex, may be empty. */
  hash: string;
}

export type SortColumn = 'name' | 'created' | 'size';
export type SortDirection = 'ASC' | 'DESC';

export interface FolderListing {
  folder: RemoteFolder;
  folders: RemoteFolder[];
  files: RemoteFile[];
  page: number;
  totalPages: number;
}

// --------------------------------------------------------------- settings

export type Language = 'ja' | 'en';

export interface Settings {
  defaultDestDir: string;
  /** Most recent first, max 10. */
  recentDestDirs: string[];
  /** 1..10 */
  maxConcurrentDownloads: number;
  /** 1..8 */
  connectionsPerFile: number;
  speedLimitEnabled: boolean;
  /** KiB/s, applied across all connections. */
  speedLimitKib: number;
  /** Start downloading as soon as links are added. */
  autoStart: boolean;
  verifyMd5: boolean;
  clipboardMonitor: boolean;
  autoExtract: boolean;
  extractToSubfolder: boolean;
  deleteArchivesAfterExtract: boolean;
  /** Tried in order for password protected archives. */
  extractPasswords: string[];
  notifyOnComplete: boolean;
  /** Write a credential-redacted API log to the app log directory. */
  apiLog: boolean;
  language: Language;
}

// --------------------------------------------------------------- commands

/**
 * Tauri commands. Keys are the command names; `args` is the object passed to
 * `invoke` (camelCase keys, which Tauri maps to snake_case Rust parameters).
 * A rejected command throws a string that can be shown to the user as is.
 */
export interface Commands {
  get_account: { args: Record<string, never>; result: AccountState };
  /** Re-reads user/info from the API. */
  refresh_account: { args: Record<string, never>; result: AccountState };
  login: {
    args: { email: string; password: string; code: string | null; remember: boolean };
    result: AccountState;
  };
  /** Clears the session and the stored credentials. */
  logout: { args: Record<string, never>; result: null };

  /** Extracts Rapidgator links from free text and checks them. */
  check_links: { args: { text: string }; result: CheckedLink[] };
  /** Returns the new package id. */
  add_package: {
    args: {
      name: string;
      destDir: string;
      password: string | null;
      links: NewLink[];
      autoStart: boolean;
    };
    result: number;
  };

  list_packages: { args: Record<string, never>; result: DownloadPackage[] };
  /** Queues paused and failed items; other states are left alone. */
  start_items: { args: { ids: number[] }; result: null };
  pause_items: { args: { ids: number[] }; result: null };
  /** Re-queues failed items. */
  retry_items: { args: { ids: number[] }; result: null };
  remove_items: { args: { ids: number[]; deleteFiles: boolean }; result: null };
  remove_packages: { args: { ids: number[]; deleteFiles: boolean }; result: null };
  /** Queues every paused and failed item. Also lifts an API hold. */
  start_all: { args: Record<string, never>; result: null };
  pause_all: { args: Record<string, never>; result: null };
  /** Removes fully completed packages from the list (files stay on disk). */
  clear_completed: { args: Record<string, never>; result: null };
  /** Runs (or re-runs) archive extraction for a completed package. */
  extract_package: { args: { packageId: number }; result: null };
  /**
   * Shows an item in the OS file manager: selects the finished file when it
   * exists, otherwise opens the folder it is (or will be) downloaded into.
   */
  reveal_item: { args: { id: number }; result: null };
  /** Opens a package's destination folder in the OS file manager. */
  open_package_dir: { args: { packageId: number }; result: null };

  get_api_status: { args: Record<string, never>; result: ApiStatus };
  /** Ends an API hold now and lets the queue try again. */
  resume_api: { args: Record<string, never>; result: ApiStatus };

  /** `folderId: null` lists the root folder. `page` starts at 1. */
  browse_folder: {
    args: {
      folderId: string | null;
      page: number;
      sortColumn: SortColumn;
      sortDirection: SortDirection;
    };
    result: FolderListing;
  };
  /**
   * Queues files and (recursively, keeping the folder structure) folders
   * from the user's own Rapidgator storage. Returns the new package id.
   */
  add_remote: {
    args: {
      name: string;
      destDir: string;
      password: string | null;
      files: RemoteFile[];
      folderIds: string[];
      autoStart: boolean;
    };
    result: number;
  };

  get_settings: { args: Record<string, never>; result: Settings };
  /** Saves and applies immediately (speed limit, concurrency, clipboard...). */
  set_settings: { args: { settings: Settings }; result: Settings };
  /** Opens the directory that holds the API log. */
  open_log_dir: { args: Record<string, never>; result: null };
}

// ----------------------------------------------------------------- events

export interface ProgressEvent {
  /** Only items whose numbers changed since the last tick (about 4 Hz). */
  items: { id: number; downloaded: number; speed: number; state: ItemState }[];
  /** Sum over all downloading items, bytes per second. */
  totalSpeed: number;
}

/**
 * While the Rapidgator API keeps failing, the queue is put on hold instead of
 * every item retrying on its own: items stay queued and nothing is requested
 * until `retryAt` or until the user resumes.
 */
export interface ApiStatus {
  available: boolean;
  /** Why the queue is on hold (API or network error text). */
  message: string | null;
  /** When the next automatic attempt is made, unix seconds. */
  retryAt: number | null;
}

export interface ExtractEvent {
  packageId: number;
  state: ExtractState;
  progress: number;
  currentFile: string | null;
  error: string | null;
}

export interface AuthRequiredEvent {
  /** 'two_factor': stored credentials need a fresh 2FA code. */
  reason: 'session_expired' | 'two_factor' | 'invalid_credentials';
  message: string;
}

export interface PackageCompletedEvent {
  packageId: number;
  name: string;
  destDir: string;
}

/** Tauri events emitted by the backend. Keys are the event names. */
export interface Events {
  /** Byte counters and speeds. */
  'downloads:progress': ProgressEvent;
  /** Structure or state changed: the UI should call `list_packages` again. */
  'downloads:changed': null;
  'downloads:package-completed': PackageCompletedEvent;
  'extract:progress': ExtractEvent;
  /** Clipboard text that contains at least one Rapidgator link. */
  'clipboard:links': { text: string };
  'account:changed': AccountState;
  'api:status': ApiStatus;
  'auth:required': AuthRequiredEvent;
}
