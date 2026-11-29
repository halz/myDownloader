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
  /** Cover-based renaming of this file, see [`AiSettings`]. */
  aiState: AiState;
  /** Why the AI step failed or was skipped; the file then stays in the staging folder. */
  aiError: string | null;
}

/**
 * 'none': not subject to AI renaming. 'pending': downloaded into the staging
 * folder, waiting. 'processing': cover is being read. 'done': renamed and
 * moved to its final folder. 'failed': left in the staging folder.
 */
export type AiState = 'none' | 'pending' | 'processing' | 'done' | 'failed';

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
  /** The web page this link was found on, null for links pasted directly. */
  sourceUrl: string | null;
  /** Work title and volume parsed from the file name, see [`TitleKey`]. */
  titleKey: TitleKey | null;
  /**
   * True when the destination folder (or a sub-folder) already holds a file
   * or folder with the same title key. The UI leaves such links unchecked.
   */
  existsLocally: boolean;
  /**
   * Set when an earlier link in the same result is the same volume of the
   * same work (typically another service's scan of it): the `url` of the
   * link that is kept. Null otherwise. Only judged for names with a clear
   * volume number and a title that is not generic; a leading bracket such as
   * `[Service]` is ignored for this. The link kept is the first one that is
   * online, in the order found. With `settings.skipDuplicateVolumes` the UI
   * leaves such links unchecked.
   */
  duplicateOf: string | null;
}

/**
 * What a file "is", independent of how it is named: `title` is the work title
 * with volume numbers, format tags (Raw, zip, ...) and bracketed remarks
 * removed; `volume` is '' when there is none, a number like '3', or a range
 * like '1-10'. Two names with equal keys are treated as the same thing.
 */
export interface TitleKey {
  title: string;
  volume: string;
  /**
   * Which piece of a split archive this is ('' for a whole file, otherwise
   * e.g. '2' for `.part2.rar` / `.002`), so the parts of one book never
   * count as each other's duplicates.
   */
  part: string;
  /**
   * A leading author / circle / category bracket, folded (e.g. the text of
   * `[Author] Title 3`). Absent when the name has none. Two keys whose
   * variants are both present and differ never match; a key without one
   * matches either. Pass the key back unchanged to `find_existing`.
   */
  variant?: string;
}

/** A web page that was read for links. */
export interface PageInfo {
  url: string;
  /** The page's title as written. */
  title: string;
  /** The title with volume numbers and format tags removed. */
  cleanTitle: string;
  /** Rapidgator links found on the page. */
  linkCount: number;
  /** Why the page could not be read, null on success. */
  error: string | null;
}

export interface LinkCheckResult {
  links: CheckedLink[];
  /** One entry per page URL that was in the text. */
  pages: PageInfo[];
}

/** A link the user accepted in the add dialog. */
export interface NewLink {
  url: string;
  fileId: string;
  name: string | null;
  size: number | null;
  relativeDir: string;
  sourceUrl: string | null;
}

// ------------------------------------------------------------ page watches

/** A link-list page that is re-read on a schedule for new Rapidgator links. */
export interface WatchPage {
  id: number;
  url: string;
  /** Page title from the last successful read. */
  title: string;
  /** Minimum 15. */
  intervalMinutes: number;
  /** Base destination for what this watch finds (folder rules still apply). */
  destDir: string;
  enabled: boolean;
  /** Unix seconds, null before the first check. */
  lastCheckedAt: number | null;
  /** When links were last added by this watch. */
  lastAddedAt: number | null;
  /** Error text of the last check, null when it succeeded. */
  lastError: string | null;
  /** Links seen on the page so far. */
  knownLinks: number;
  /** Links this watch has queued for download so far. */
  addedLinks: number;
  /**
   * Links currently held back because the same book already exists. They are
   * judged again at every check and queued once that is no longer true.
   */
  skippedLinks: number;
}

// ------------------------------------------------------------ folder rules

export type RuleField =
  | 'fileName'
  | 'workTitle'
  | 'packageName'
  | 'extension'
  | 'sourceUrl'
  /** Only known after the AI step; a rule using it never matches before. */
  | 'author'
  | 'publisher';

export type RuleOp = 'contains' | 'equals' | 'startsWith' | 'endsWith' | 'regex';

export interface RuleCondition {
  field: RuleField;
  op: RuleOp;
  /** Compared case-insensitively after Unicode NFKC normalisation. */
  value: string;
}

/**
 * Rules are tried top to bottom; the first enabled rule whose conditions all
 * match decides the folder. `destDir` is an absolute path and may contain the
 * placeholders {title} {volume} {author} {publisher} {package}; a
 * placeholder with no known value becomes '_'. A rule's destination is used
 * as written (no package-name folder is added to it). With no matching rule
 * the package's own destination is used.
 */
export interface FolderRule {
  id: string;
  name: string;
  enabled: boolean;
  conditions: RuleCondition[];
  destDir: string;
}

// --------------------------------------------------------------- AI rename

export type AiProvider = 'anthropic' | 'openai_compatible';

export interface AiSettings {
  /**
   * When on, image archives are downloaded into `stagingDir`, the cover is
   * read by the AI, and the file is renamed and moved to its final folder.
   * Archive auto-extraction is skipped for such files.
   */
  enabled: boolean;
  provider: AiProvider;
  /** Claude model id, e.g. 'claude-opus-5-5'. */
  anthropicModel: string;
  /** OpenAI-compatible endpoint, e.g. 'https://api.openai.com/v1' or 'http://localhost:11434/v1'. */
  openaiBaseUrl: string;
  openaiModel: string;
  /** The "AI unprocessed" folder. Absolute path. */
  stagingDir: string;
  /**
   * New file name without extension. Placeholders: {title} {volume}
   * {volume2} (zero-padded to 2 digits) {author} {publisher}.
   */
  renameTemplate: string;
  /** Used instead of `renameTemplate` when the cover shows no volume number. */
  renameTemplateNoVolume: string;
}

/** Which API keys are stored in the OS keychain. Keys themselves never reach the UI. */
export interface AiKeyStatus {
  anthropic: boolean;
  openaiCompatible: boolean;
}

/** What the AI read from a cover. */
export interface BookInfo {
  title: string;
  /** '' when the cover shows none. */
  volume: string;
  author: string;
  publisher: string;
  /** 0..1, the model's own estimate. */
  confidence: number;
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
  /** Leave links unchecked / do not queue them when `existsLocally` is true. */
  skipExisting: boolean;
  /**
   * Treat the same volume of the same work as one book even when the names
   * carry different leading brackets (another service's scan): such a link
   * counts as existing when the volume is already there, and of several in
   * one check or one watch run only the first is taken (`duplicateOf`).
   */
  skipDuplicateVolumes: boolean;
  /**
   * Save a package's files in a folder named after the package, below the
   * chosen destination: `<destDir>/<package name>/...`. The default for the
   * add dialogs and what watches use.
   */
  packageSubfolder: boolean;
  /** Name a package after the page its links came from (the clean title). */
  packageNameFromPageTitle: boolean;
  /** Put each work into its own sub-folder named after the work title. */
  groupByWorkTitle: boolean;
  folderRules: FolderRule[];
  ai: AiSettings;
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

  /**
   * Extracts Rapidgator links from free text and checks them. Other http(s)
   * URLs in the text are treated as link-list pages: each is fetched once with
   * a plain GET and the Rapidgator links in its HTML are added to the result.
   * `destDir` is where the files would go; it is used for `existsLocally`.
   * With `readPages: false` no page is fetched: only the Rapidgator links
   * written in the text itself are used and `pages` is empty. The UI passes
   * `true` only when the user asked for the check themselves, never for text
   * that arrived from the clipboard monitor.
   */
  check_links: {
    args: { text: string; destDir: string | null; readPages: boolean };
    result: LinkCheckResult;
  };
  /** Returns the new package id. */
  add_package: {
    args: {
      name: string;
      destDir: string;
      password: string | null;
      links: NewLink[];
      autoStart: boolean;
      /** See `Settings.packageSubfolder`. */
      packageSubfolder: boolean;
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
      /** See `Settings.packageSubfolder`. */
      packageSubfolder: boolean;
    };
    result: number;
  };

  /**
   * Local check only (no network): for each key, whether `destDir` or one of
   * its sub-folders already holds a file or folder with that title key. The
   * UI calls it again when the user changes the destination.
   */
  find_existing: { args: { destDir: string; keys: TitleKey[] }; result: boolean[] };

  list_watches: { args: Record<string, never>; result: WatchPage[] };
  /**
   * Starts watching a page. With `downloadExisting` the links already on the
   * page are queued now (subject to `skipExisting`); otherwise they are only
   * remembered and just later additions are downloaded.
   */
  add_watch: {
    args: { url: string; destDir: string; intervalMinutes: number; downloadExisting: boolean };
    result: WatchPage;
  };
  update_watch: {
    args: { id: number; destDir: string; intervalMinutes: number; enabled: boolean };
    result: WatchPage;
  };
  /** Stops watching; downloads already queued are kept. */
  remove_watch: { args: { id: number }; result: null };
  /** Reads the page now instead of waiting for the interval. */
  check_watch_now: { args: { id: number }; result: WatchPage };

  get_ai_key_status: { args: Record<string, never>; result: AiKeyStatus };
  /** Stores an API key in the OS keychain; an empty key removes it. */
  set_ai_key: { args: { provider: AiProvider; key: string }; result: AiKeyStatus };
  /**
   * Sends one small request with the current AI settings to prove the
   * endpoint, key and model work. Rejects with the provider's error text.
   */
  test_ai: { args: Record<string, never>; result: null };
  /** Runs the AI step again for files left in the staging folder. */
  ai_retry_items: { args: { ids: number[] }; result: null };
  /**
   * Finishes a file by hand with the given book details (skipping the AI):
   * renames it and moves it to its final folder like a successful AI step.
   */
  ai_resolve_item: { args: { id: number; info: BookInfo }; result: null };

  /**
   * Works out what `rename_items` would do, changing nothing. One row per id,
   * in the order given.
   */
  preview_rename: { args: { ids: number[]; options: RenameOptions }; result: RenameRow[] };
  /**
   * Replaces text in the names of the given items. Finished files are renamed
   * on disk, items not started yet get the new name for when they are saved;
   * rows whose status is not 'ok' are left untouched. Nothing is ever
   * overwritten. Returns what happened, one row per id.
   */
  rename_items: { args: { ids: number[]; options: RenameOptions }; result: RenameRow[] };

  get_settings: { args: Record<string, never>; result: Settings };
  /** Saves and applies immediately (speed limit, concurrency, clipboard...). */
  set_settings: { args: { settings: Settings }; result: Settings };
  /** Opens the directory that holds the API log. */
  open_log_dir: { args: Record<string, never>; result: null };
}

// ---------------------------------------------------------- batch rename

export interface RenameOptions {
  /** Text to look for; a regular expression (Rust `regex` syntax) when `regex` is on. */
  find: string;
  /** Replacement. With `regex`, `$1`-style groups are expanded. */
  replace: string;
  regex: boolean;
  caseSensitive: boolean;
}

/**
 * 'ok': will be / was renamed. 'unchanged': the name does not change.
 * 'conflict': the new name is taken by a file on disk or by another row.
 * 'invalid': the new name is empty or not usable as a file name, or the
 * pattern is not valid. 'busy': the item is downloading, being verified or in
 * the AI step and cannot be renamed now. 'failed': the rename was tried and
 * the file system refused (only from `rename_items`).
 */
export type RenameStatus = 'ok' | 'unchanged' | 'conflict' | 'invalid' | 'busy' | 'failed';

export interface RenameRow {
  id: number;
  oldName: string;
  /**
   * The name after replacing. Only the base name is searched and replaced;
   * the extension and a split-archive suffix (`.zip`, `.part1.rar`,
   * `.7z.001`) are kept as they are.
   */
  newName: string;
  status: RenameStatus;
  /** Why, for every status except 'ok' and 'unchanged'. */
  error: string | null;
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
  /** A watch was added, changed, removed or checked: call `list_watches` again. */
  'watches:changed': null;
  /**
   * A watch queued new downloads. `skipped` is how many links of the same
   * check were held back (already existing, or a duplicate volume).
   * Not sent for the check `add_watch` does itself: the `WatchPage` it
   * returns carries those counts (`addedLinks`, `skippedLinks`).
   */
  'watches:added': { watchId: number; title: string; count: number; skipped: number };
  'auth:required': AuthRequiredEvent;
}
