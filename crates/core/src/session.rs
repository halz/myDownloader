//! Credentials, login and single-flight session renewal.

use crate::api::*;
use crate::db::Db;
use crate::types::{AccountState, AuthReason, AuthRequiredEvent, CoreEvent, EventBus};
use serde_json::Value;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn kv_flag(db: &Db, key: &str) -> bool {
    matches!(db.kv_get(key), Ok(Some(v)) if !v.is_empty())
}

/// What the shell keeps in the OS keychain.
#[derive(Clone, PartialEq, Eq)]
pub struct StoredCredentials {
    pub email: String,
    pub password: String,
    pub token: Option<String>,
}

impl fmt::Debug for StoredCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredentials")
            .field("email", &"<redacted>")
            .field("password", &"<redacted>")
            .field("token", &"<redacted>")
            .finish()
    }
}

/// Persistent secret storage. The Tauri shell implements this with the OS
/// keychain; [`MemoryCredentialStore`] keeps nothing beyond the process.
pub trait CredentialStore: Send + Sync {
    fn load(&self) -> Option<StoredCredentials>;
    fn save(&self, creds: &StoredCredentials) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

#[derive(Default)]
pub struct MemoryCredentialStore {
    inner: Mutex<Option<StoredCredentials>>,
}

impl MemoryCredentialStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn load(&self) -> Option<StoredCredentials> {
        self.inner.lock().unwrap().clone()
    }
    fn save(&self, creds: &StoredCredentials) -> Result<(), String> {
        *self.inner.lock().unwrap() = Some(creds.clone());
        Ok(())
    }
    fn clear(&self) -> Result<(), String> {
        *self.inner.lock().unwrap() = None;
        Ok(())
    }
}

/// A 401 this soon after an *automatic* login is not an expired session: the
/// server rejects what it just issued. Stop instead of logging in again.
const FRESH_LOGIN: Duration = Duration::from_secs(30);
/// At most this many successful automatic logins per window.
const MAX_AUTO_LOGINS: usize = 3;
const AUTO_LOGIN_WINDOW: Duration = Duration::from_secs(600);

/// A retryable login failure is reported to every caller for this long
/// without a new request (the queue's hold takes over after that).
const LOGIN_FAILURE_MEMORY: Duration = Duration::from_secs(5);

const KV_BLOCK: &str = "auth_block";
const KV_2FA: &str = "needs_2fa";
const KV_IGNORE_STORE: &str = "creds_ignored";

#[derive(Default)]
struct Inner {
    token: Option<String>,
    /// Bumped on every login and every block; lets waiters detect that
    /// someone else already renewed (or gave up on) the session.
    generation: u64,
    user: Option<UserInfo>,
    /// Set after a failed automatic login: no more automatic attempts until
    /// the user logs in manually. Persisted across launches.
    blocked: Option<(AuthReason, String)>,
    /// `auth:required` was sent for the current block.
    announced: bool,
    /// Number of automatic login requests sent so far (for single-flight).
    login_attempts: u64,
    /// Result of the latest failed automatic login request (network/5xx).
    last_login_failure: Option<(ApiError, Instant)>,
    /// When the current token came from an automatic login.
    auto_login_at: Option<Instant>,
    /// Successful automatic logins within the rate-limit window.
    recent_auto_logins: Vec<Instant>,
    /// The credential store could not be cleared: pretend it is empty.
    store_ignored: bool,
}

pub struct Session {
    api: Arc<ApiClient>,
    store: Arc<dyn CredentialStore>,
    db: Arc<Db>,
    inner: Mutex<Inner>,
    login_lock: tokio::sync::Mutex<()>,
    events: EventBus,
}

impl Session {
    pub(crate) fn new(
        api: Arc<ApiClient>,
        store: Arc<dyn CredentialStore>,
        events: EventBus,
        db: Arc<Db>,
    ) -> Session {
        let mut inner = Inner {
            store_ignored: kv_flag(&db, KV_IGNORE_STORE),
            ..Default::default()
        };
        if let Ok(Some(j)) = db.kv_get(KV_BLOCK) {
            if let Ok(e) = serde_json::from_str::<AuthRequiredEvent>(&j) {
                inner.blocked = Some((e.reason, e.message));
            }
        }
        if !inner.store_ignored {
            if let Some(c) = store.load() {
                inner.token = c.token.filter(|t| !t.is_empty());
                if !c.email.is_empty() {
                    inner.user = Some(UserInfo {
                        email: c.email,
                        ..Default::default()
                    });
                }
            }
        }
        Session {
            api,
            store,
            db,
            inner: Mutex::new(inner),
            login_lock: tokio::sync::Mutex::new(()),
            events,
        }
    }

    pub fn api(&self) -> &Arc<ApiClient> {
        &self.api
    }

    /// What the credential store holds, unless a failed delete means it must
    /// be treated as empty.
    fn load_creds(&self) -> Option<StoredCredentials> {
        if self.inner.lock().unwrap().store_ignored {
            return None;
        }
        self.store.load()
    }

    /// Removes the stored credentials. When the store refuses, remember
    /// (also across launches) to ignore what it still holds.
    fn forget_credentials(&self) {
        let ignored = match self.store.clear() {
            Ok(()) => false,
            Err(e) => {
                eprintln!("myDownloader: cannot clear the stored credentials: {e}");
                true
            }
        };
        self.inner.lock().unwrap().store_ignored = ignored;
        let _ = self
            .db
            .kv_set(KV_IGNORE_STORE, if ignored { "1" } else { "" });
    }

    pub fn account_state(&self) -> AccountState {
        let creds_saved = self
            .load_creds()
            .map(|c| !c.password.is_empty())
            .unwrap_or(false);
        let g = self.inner.lock().unwrap();
        let u = g.user.clone().unwrap_or_default();
        AccountState {
            logged_in: g.token.is_some(),
            email: Some(u.email).filter(|e| !e.is_empty()),
            is_premium: u.is_premium,
            premium_end_time: u.premium_end_time,
            traffic_left: u.traffic.left,
            traffic_total: u.traffic.total,
            credentials_saved: creds_saved,
        }
    }

    pub fn restore_cached_user(&self, user: UserInfo) {
        let mut g = self.inner.lock().unwrap();
        if g.user.is_none() || g.user.as_ref().map(|u| u.state.is_empty()).unwrap_or(true) {
            g.user = Some(user);
        }
    }

    pub fn cached_user(&self) -> Option<UserInfo> {
        self.inner.lock().unwrap().user.clone()
    }

    fn emit_account(&self) {
        self.events
            .emit(CoreEvent::AccountChanged(self.account_state()));
    }

    /// Manual login. Never retried. `remember` stores the credentials via the
    /// [`CredentialStore`]; otherwise only the in-memory session is kept.
    pub async fn login(
        &self,
        email: &str,
        password: &str,
        code: Option<&str>,
        remember: bool,
    ) -> Result<AccountState, ApiError> {
        let _g = self.login_lock.lock().await;
        let code = code.filter(|c| !c.is_empty());
        let mut params = vec![("login", email), ("password", password)];
        if let Some(c) = code {
            params.push(("code", c));
        }
        let v = self.api.call("user/login", &params, false).await?;
        let r: LoginResponse = serde_json::from_value(v)
            .map_err(|_| ApiError::new(ApiErrorKind::Api, 0, "Unexpected login response"))?;
        if r.token.is_empty() {
            return Err(ApiError::new(
                ApiErrorKind::Api,
                0,
                "Login succeeded but no token was returned",
            ));
        }
        {
            let mut g = self.inner.lock().unwrap();
            g.token = Some(r.token.clone());
            g.generation += 1;
            g.blocked = None;
            g.announced = false;
            g.last_login_failure = None;
            g.auto_login_at = None;
            let mut u = r.user;
            if u.email.is_empty() {
                u.email = email.to_string();
            }
            g.user = Some(u);
        }
        let _ = self.db.kv_set(KV_BLOCK, "");
        // An account that needs a code can never be renewed automatically.
        let _ = self
            .db
            .kv_set(KV_2FA, if code.is_some() { "1" } else { "" });
        if remember {
            match self.store.save(&StoredCredentials {
                email: email.to_string(),
                password: password.to_string(),
                token: Some(r.token),
            }) {
                Ok(()) => {
                    self.inner.lock().unwrap().store_ignored = false;
                    let _ = self.db.kv_set(KV_IGNORE_STORE, "");
                }
                Err(_) => {
                    // Whatever the store still holds belongs to an older login.
                    self.inner.lock().unwrap().store_ignored = true;
                    let _ = self.db.kv_set(KV_IGNORE_STORE, "1");
                }
            }
        } else {
            self.forget_credentials();
        }
        let st = self.account_state();
        self.events.emit(CoreEvent::AccountChanged(st.clone()));
        Ok(st)
    }

    /// The queue's hold is over: the next caller may try a login again.
    pub fn forget_login_failure(&self) {
        self.inner.lock().unwrap().last_login_failure = None;
    }

    /// Ends the session. Works even when the keychain cannot be cleared: the
    /// stored credentials are then ignored from now on.
    pub fn logout(&self) {
        {
            let mut g = self.inner.lock().unwrap();
            g.token = None;
            g.user = None;
            g.generation += 1;
            g.blocked = None;
            g.announced = false;
            g.last_login_failure = None;
            g.auto_login_at = None;
            g.recent_auto_logins.clear();
        }
        let _ = self.db.kv_set(KV_BLOCK, "");
        let _ = self.db.kv_set(KV_2FA, "");
        self.forget_credentials();
        self.emit_account();
    }

    /// Calls an authenticated endpoint. On a 401 session error: one single-flight
    /// re-login with the stored credentials, then the call is retried once.
    pub async fn authed(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<Value, ApiError> {
        let (token, gen, attempts) = {
            let g = self.inner.lock().unwrap();
            (g.token.clone(), g.generation, g.login_attempts)
        };
        let token = match token {
            Some(t) => t,
            None => self.relogin(gen, attempts).await?,
        };
        match self.call_with(endpoint, params, &token).await {
            Err(e) if e.is_session_error() => {
                if self.is_fresh_auto_login(&token) {
                    return Err(self.reject_fresh());
                }
                let t = self.relogin(gen, attempts).await?;
                match self.call_with(endpoint, params, &t).await {
                    Err(e) if e.is_session_error() => Err(self.reject_fresh()),
                    r => r,
                }
            }
            r => r,
        }
    }

    fn is_fresh_auto_login(&self, token: &str) -> bool {
        let g = self.inner.lock().unwrap();
        g.token.as_deref() == Some(token)
            && g.auto_login_at
                .map(|t| t.elapsed() < FRESH_LOGIN)
                .unwrap_or(false)
    }

    fn reject_fresh(&self) -> ApiError {
        self.block(
            AuthReason::SessionExpired,
            "Rapidgator rejected the session right after a successful login. Please log in again."
                .into(),
            401,
            true,
        )
    }

    async fn call_with(
        &self,
        endpoint: &str,
        params: &[(&str, &str)],
        token: &str,
    ) -> Result<Value, ApiError> {
        let mut p: Vec<(&str, &str)> = Vec::with_capacity(params.len() + 1);
        p.push(("token", token));
        p.extend_from_slice(params);
        self.api.call(endpoint, &p, true).await
    }

    /// Single-flight renewal. `seen_gen` / `seen_attempts` are what the caller
    /// saw before it found out the session was gone: whoever waited for the
    /// login lock reuses the outcome of the attempt made meanwhile instead of
    /// sending another request.
    async fn relogin(&self, seen_gen: u64, seen_attempts: u64) -> Result<String, ApiError> {
        let _g = self.login_lock.lock().await;
        let blocked = {
            let g = self.inner.lock().unwrap();
            if g.generation != seen_gen {
                if let Some(t) = &g.token {
                    return Ok(t.clone());
                }
            }
            // A caller that saw the session die only after the failed
            // login was already over (it read `login_attempts` late) must
            // not send another login either: honour a fresh failure too.
            if g.blocked.is_none() {
                if let Some((e, at)) = &g.last_login_failure {
                    if g.login_attempts != seen_attempts || at.elapsed() < LOGIN_FAILURE_MEMORY {
                        return Err(e.clone());
                    }
                }
            }
            g.blocked.clone()
        };
        if let Some((reason, msg)) = blocked {
            return Err(self.refuse(reason, msg));
        }
        if kv_flag(&self.db, KV_2FA) {
            return Err(self.block(
                AuthReason::TwoFactor,
                "This account needs a new authentication code. Please log in again.".into(),
                401,
                true,
            ));
        }
        let creds = self.load_creds().filter(|c| !c.password.is_empty());
        let Some(c) = creds else {
            return Err(self.block(
                AuthReason::SessionExpired,
                "Your Rapidgator session has expired. Please log in again.".into(),
                401,
                false,
            ));
        };
        {
            let mut g = self.inner.lock().unwrap();
            g.recent_auto_logins
                .retain(|t| t.elapsed() < AUTO_LOGIN_WINDOW);
            if g.recent_auto_logins.len() >= MAX_AUTO_LOGINS {
                drop(g);
                return Err(self.block(
                    AuthReason::SessionExpired,
                    "Rapidgator keeps ending the session. Automatic login is paused: please log in again."
                        .into(),
                    401,
                    true,
                ));
            }
            g.login_attempts += 1;
        }
        let params = [
            ("login", c.email.as_str()),
            ("password", c.password.as_str()),
        ];
        let res = self.api.call("user/login", &params, false).await;
        match res {
            Ok(v) => {
                let r: Option<LoginResponse> = serde_json::from_value(v).ok();
                match r.filter(|r| !r.token.is_empty()) {
                    Some(r) => {
                        {
                            let mut g = self.inner.lock().unwrap();
                            g.token = Some(r.token.clone());
                            g.generation += 1;
                            g.user = Some(r.user);
                            g.last_login_failure = None;
                            g.auto_login_at = Some(Instant::now());
                            g.recent_auto_logins.push(Instant::now());
                        }
                        let _ = self.store.save(&StoredCredentials {
                            token: Some(r.token.clone()),
                            ..c
                        });
                        self.emit_account();
                        Ok(r.token)
                    }
                    None => Err(self.block(
                        AuthReason::SessionExpired,
                        "Automatic re-login returned no token".into(),
                        401,
                        true,
                    )),
                }
            }
            Err(e) if e.retryable() => {
                // Network trouble is not an authentication verdict. Remember
                // it so parallel waiters do not each send their own login.
                self.inner.lock().unwrap().last_login_failure = Some((e.clone(), Instant::now()));
                Err(e)
            }
            Err(e) => {
                let reason = if e.is_two_factor() {
                    let _ = self.db.kv_set(KV_2FA, "1");
                    AuthReason::TwoFactor
                } else if e.is_bad_credentials() {
                    // A wrong password must not be tried again at every launch.
                    self.forget_credentials();
                    AuthReason::InvalidCredentials
                } else {
                    AuthReason::SessionExpired
                };
                Err(self.block(reason, e.details, 401, true))
            }
        }
    }

    /// Stops automatic logins until the user logs in. `persist` keeps that
    /// across app launches.
    fn block(&self, reason: AuthReason, message: String, status: i64, persist: bool) -> ApiError {
        {
            let mut g = self.inner.lock().unwrap();
            g.token = None;
            g.generation += 1;
            g.blocked = Some((reason, message.clone()));
            g.announced = true;
        }
        let ev = AuthRequiredEvent {
            reason,
            message: message.clone(),
        };
        if persist {
            if let Ok(j) = serde_json::to_string(&ev) {
                let _ = self.db.kv_set(KV_BLOCK, &j);
            }
        }
        self.events.emit(CoreEvent::AuthRequired(ev));
        self.emit_account();
        ApiError::new(ApiErrorKind::Api, status, message)
    }

    /// An automatic login was refused because of an earlier block. Tell the
    /// UI once per block (a block loaded at startup was not announced yet).
    fn refuse(&self, reason: AuthReason, message: String) -> ApiError {
        let announce = {
            let mut g = self.inner.lock().unwrap();
            !std::mem::replace(&mut g.announced, true)
        };
        if announce {
            self.events.emit(CoreEvent::AuthRequired(AuthRequiredEvent {
                reason,
                message: message.clone(),
            }));
        }
        ApiError::new(ApiErrorKind::Api, 401, message)
    }

    // ------------------------------------------------ typed endpoints

    pub async fn refresh_user(&self) -> Result<AccountState, ApiError> {
        let v = self.authed("user/info", &[]).await?;
        let r: UserInfoResponse = parse(v)?;
        self.inner.lock().unwrap().user = Some(r.user);
        let st = self.account_state();
        self.events.emit(CoreEvent::AccountChanged(st.clone()));
        Ok(st)
    }

    pub async fn file_info(&self, file_id: &str) -> Result<FileNode, ApiError> {
        let v = self.authed("file/info", &[("file_id", file_id)]).await?;
        Ok(parse::<FileInfoResponse>(v)?.file)
    }

    pub async fn file_download(&self, file_id: &str) -> Result<DownloadResponse, ApiError> {
        let v = self
            .authed("file/download", &[("file_id", file_id)])
            .await?;
        let r: DownloadResponse = parse(v)?;
        if r.download_url.is_empty() {
            return Err(ApiError::new(
                ApiErrorKind::Api,
                0,
                "Rapidgator returned no download URL",
            ));
        }
        Ok(r)
    }

    pub async fn check_link(&self, urls: &[String]) -> Result<Vec<CheckLinkEntry>, ApiError> {
        let joined = urls.join(",");
        let v = self.authed("file/check_link", &[("url", &joined)]).await?;
        parse(v)
    }

    pub async fn folder_content(
        &self,
        folder_id: Option<&str>,
        page: u32,
        sort: Option<(&str, &str)>,
    ) -> Result<FolderContent, ApiError> {
        let page_s = page.to_string();
        let mut p: Vec<(&str, &str)> = vec![("page", &page_s)];
        if let Some(f) = folder_id.filter(|f| !f.is_empty()) {
            p.push(("folder_id", f));
        }
        if let Some((c, d)) = sort {
            p.push(("sort_column", c));
            p.push(("sort_direction", d));
        }
        let v = self.authed("folder/content", &p).await?;
        parse(v)
    }
}

fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, ApiError> {
    serde_json::from_value(v).map_err(|e| {
        ApiError::new(
            ApiErrorKind::Api,
            0,
            format!("Unexpected response from Rapidgator: {e}"),
        )
    })
}
