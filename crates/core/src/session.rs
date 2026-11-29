//! Credentials, login and single-flight session renewal.

use crate::api::*;
use crate::types::{AccountState, AuthReason, AuthRequiredEvent, CoreEvent, EventBus};
use serde_json::Value;
use std::fmt;
use std::sync::{Arc, Mutex};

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

#[derive(Default)]
struct Inner {
    token: Option<String>,
    /// Bumped on every successful login; lets waiters detect that someone
    /// else already renewed the session.
    generation: u64,
    user: Option<UserInfo>,
    /// Set after a failed automatic login: no more automatic attempts until
    /// the user logs in manually.
    blocked: Option<String>,
}

pub struct Session {
    api: Arc<ApiClient>,
    store: Arc<dyn CredentialStore>,
    inner: Mutex<Inner>,
    login_lock: tokio::sync::Mutex<()>,
    events: EventBus,
}

impl Session {
    pub fn new(api: Arc<ApiClient>, store: Arc<dyn CredentialStore>, events: EventBus) -> Session {
        let mut inner = Inner::default();
        if let Some(c) = store.load() {
            inner.token = c.token.filter(|t| !t.is_empty());
            if !c.email.is_empty() {
                inner.user = Some(UserInfo {
                    email: c.email,
                    ..Default::default()
                });
            }
        }
        Session {
            api,
            store,
            inner: Mutex::new(inner),
            login_lock: tokio::sync::Mutex::new(()),
            events,
        }
    }

    pub fn api(&self) -> &Arc<ApiClient> {
        &self.api
    }

    pub fn account_state(&self) -> AccountState {
        let g = self.inner.lock().unwrap();
        let u = g.user.clone().unwrap_or_default();
        AccountState {
            logged_in: g.token.is_some(),
            email: Some(u.email).filter(|e| !e.is_empty()),
            is_premium: u.is_premium,
            premium_end_time: u.premium_end_time,
            traffic_left: u.traffic.left,
            traffic_total: u.traffic.total,
            credentials_saved: self
                .store
                .load()
                .map(|c| !c.password.is_empty())
                .unwrap_or(false),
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
        let mut params = vec![("login", email), ("password", password)];
        if let Some(c) = code.filter(|c| !c.is_empty()) {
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
            let mut u = r.user;
            if u.email.is_empty() {
                u.email = email.to_string();
            }
            g.user = Some(u);
        }
        if remember {
            let _ = self.store.save(&StoredCredentials {
                email: email.to_string(),
                password: password.to_string(),
                token: Some(r.token),
            });
        } else {
            let _ = self.store.clear();
        }
        let st = self.account_state();
        self.events.emit(CoreEvent::AccountChanged(st.clone()));
        Ok(st)
    }

    pub fn logout(&self) {
        {
            let mut g = self.inner.lock().unwrap();
            g.token = None;
            g.user = None;
            g.generation += 1;
            g.blocked = None;
        }
        let _ = self.store.clear();
        self.emit_account();
    }

    /// Calls an authenticated endpoint. On a 401 session error: one single-flight
    /// re-login with the stored credentials, then the call is retried once.
    pub async fn authed(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<Value, ApiError> {
        let (token, gen) = {
            let g = self.inner.lock().unwrap();
            (g.token.clone(), g.generation)
        };
        let token = match token {
            Some(t) => t,
            None => self.relogin(gen).await?,
        };
        match self.call_with(endpoint, params, &token).await {
            Err(e) if e.is_session_error() => {
                let t = self.relogin(gen).await?;
                self.call_with(endpoint, params, &t).await
            }
            r => r,
        }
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

    /// Single-flight renewal. `seen_gen` is the generation the caller used.
    async fn relogin(&self, seen_gen: u64) -> Result<String, ApiError> {
        let _g = self.login_lock.lock().await;
        {
            let g = self.inner.lock().unwrap();
            if g.generation != seen_gen {
                if let Some(t) = &g.token {
                    return Ok(t.clone());
                }
            }
            if let Some(msg) = &g.blocked {
                return Err(ApiError::new(ApiErrorKind::Api, 401, msg.clone()));
            }
        }
        let creds = self.store.load().filter(|c| !c.password.is_empty());
        let Some(c) = creds else {
            return Err(self.block(
                AuthReason::SessionExpired,
                "Your Rapidgator session has expired. Please log in again.".into(),
                401,
            ));
        };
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
                    )),
                }
            }
            Err(e) if e.retryable() => {
                // Network trouble is not an authentication verdict.
                Err(e)
            }
            Err(e) => {
                let reason = if e.is_two_factor() {
                    AuthReason::TwoFactor
                } else if e.is_bad_credentials() {
                    AuthReason::InvalidCredentials
                } else {
                    AuthReason::SessionExpired
                };
                Err(self.block(reason, e.details, 401))
            }
        }
    }

    fn block(&self, reason: AuthReason, message: String, status: i64) -> ApiError {
        {
            let mut g = self.inner.lock().unwrap();
            g.token = None;
            g.generation += 1;
            g.blocked = Some(message.clone());
        }
        self.events.emit(CoreEvent::AuthRequired(AuthRequiredEvent {
            reason,
            message: message.clone(),
        }));
        self.emit_account();
        ApiError::new(ApiErrorKind::Api, status, message)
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
