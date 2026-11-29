//! Rapidgator API v2 client: envelope handling, retries, redacted API log.

use crate::util::{de_bool, de_i64, de_opt_i64, de_opt_string, de_string, de_u64};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_BASE_URL: &str = "https://rapidgator.net/api/v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiErrorKind {
    /// Could not reach the server / body unreadable.
    Transport,
    /// HTTP 5xx or envelope status >= 500.
    Server,
    /// The API answered with an error status.
    Api,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub kind: ApiErrorKind,
    /// API status code (0 for transport errors, HTTP code for server errors).
    pub status: i64,
    /// Message to show the user, verbatim from the API when available.
    pub details: String,
}

impl ApiError {
    pub fn new(kind: ApiErrorKind, status: i64, details: impl Into<String>) -> ApiError {
        ApiError {
            kind,
            status,
            details: details.into(),
        }
    }
    pub fn retryable(&self) -> bool {
        matches!(self.kind, ApiErrorKind::Transport | ApiErrorKind::Server)
    }
    /// 401 from an authenticated call: token missing/expired.
    pub fn is_session_error(&self) -> bool {
        self.kind == ApiErrorKind::Api && self.status == 401
    }
    pub fn is_two_factor(&self) -> bool {
        self.details.to_ascii_lowercase().contains("auth code")
    }
    pub fn is_bad_credentials(&self) -> bool {
        self.details
            .to_ascii_lowercase()
            .contains("login or password")
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.details)
    }
}
impl std::error::Error for ApiError {}

// ---------------------------------------------------------------- log

/// Credential-redacted API log. Only endpoint, status, details and duration
/// are ever written; request parameters never are.
#[derive(Clone)]
pub struct ApiLog {
    enabled: Arc<AtomicBool>,
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl ApiLog {
    pub fn new(dir: PathBuf) -> ApiLog {
        ApiLog {
            enabled: Arc::new(AtomicBool::new(false)),
            path: dir.join("api.log"),
            lock: Arc::new(Mutex::new(())),
        }
    }
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }
    fn write(&self, endpoint: &str, status: i64, details: &str, dur: Duration) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::metadata(&self.path)
            .map(|m| m.len() > 4 << 20)
            .unwrap_or(false)
        {
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
        }
        let details: String = details.chars().filter(|c| !c.is_control()).collect();
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = writeln!(
                f,
                "{} {} status={} duration={}ms details={}",
                crate::util::now_secs(),
                endpoint,
                status,
                dur.as_millis(),
                details
            );
        }
    }
}

// ------------------------------------------------------------- client

#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// Total attempts including the first one (the docs allow 3).
    pub max_attempts: u32,
    pub backoff: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        RetryPolicy {
            max_attempts: 3,
            backoff: Duration::from_millis(700),
        }
    }
}

pub struct ApiClient {
    http: reqwest::Client,
    base: String,
    log: ApiLog,
    retry: RetryPolicy,
}

pub fn is_loopback_url(url: &str) -> bool {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?']).next().unwrap_or("");
    host.starts_with("127.") || host.starts_with("localhost") || host.starts_with("[::1]")
}

impl ApiClient {
    pub fn new(base: &str, log: ApiLog, retry: RetryPolicy) -> ApiClient {
        let mut b = reqwest::Client::builder()
            .user_agent(concat!("myDownloader/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30));
        if is_loopback_url(base) {
            b = b.no_proxy();
        }
        ApiClient {
            http: b.build().expect("http client"),
            base: base.trim_end_matches('/').to_string(),
            log,
            retry,
        }
    }

    pub fn log(&self) -> &ApiLog {
        &self.log
    }

    /// POSTs `params` (form body) to `endpoint` and returns the `response`
    /// value. Transport errors and 5xx are retried up to the policy limit;
    /// `retries = false` (login) sends exactly once.
    pub async fn call(
        &self,
        endpoint: &str,
        params: &[(&str, &str)],
        retries: bool,
    ) -> Result<Value, ApiError> {
        let max = if retries {
            self.retry.max_attempts.max(1)
        } else {
            1
        };
        let mut attempt = 1;
        loop {
            match self.once(endpoint, params).await {
                Err(e) if e.retryable() && attempt < max => {
                    tokio::time::sleep(self.retry.backoff * attempt).await;
                    attempt += 1;
                }
                r => return r,
            }
        }
    }

    async fn once(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<Value, ApiError> {
        let started = Instant::now();
        let r = self.send(endpoint, params).await;
        match &r {
            Ok(_) => self.log.write(endpoint, 200, "ok", started.elapsed()),
            Err(e) => self
                .log
                .write(endpoint, e.status, &e.details, started.elapsed()),
        }
        r
    }

    async fn send(&self, endpoint: &str, params: &[(&str, &str)]) -> Result<Value, ApiError> {
        let url = format!("{}/{}", self.base, endpoint);
        let resp = self
            .http
            .post(&url)
            .form(params)
            .send()
            .await
            .map_err(|e| {
                ApiError::new(
                    ApiErrorKind::Transport,
                    0,
                    format!("Network error: {}", short_err(&e)),
                )
            })?;
        let http_status = resp.status().as_u16() as i64;
        let body = resp.bytes().await.map_err(|e| {
            ApiError::new(
                ApiErrorKind::Transport,
                0,
                format!("Network error: {}", short_err(&e)),
            )
        })?;
        let env: Envelope = match serde_json::from_slice(&body) {
            Ok(e) => e,
            Err(_) => {
                let kind = if http_status >= 500 {
                    ApiErrorKind::Server
                } else {
                    ApiErrorKind::Api
                };
                return Err(ApiError::new(
                    kind,
                    http_status,
                    format!("Unexpected response from Rapidgator (HTTP {http_status})"),
                ));
            }
        };
        let status = env.status.unwrap_or(http_status);
        if status == 200 && http_status < 500 {
            Ok(env.response)
        } else {
            let kind = if status >= 500 || http_status >= 500 {
                ApiErrorKind::Server
            } else {
                ApiErrorKind::Api
            };
            let details = env
                .details
                .filter(|d| !d.is_empty())
                .unwrap_or_else(|| format!("Rapidgator API error (status {status})"));
            Err(ApiError::new(kind, status, details))
        }
    }
}

fn short_err(e: &reqwest::Error) -> String {
    use std::error::Error;
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(x) = src {
        s.push_str(": ");
        s.push_str(&x.to_string());
        src = x.source();
    }
    crate::util::redact_urls(&s)
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(default)]
    response: Value,
    #[serde(default, deserialize_with = "de_opt_i64")]
    status: Option<i64>,
    #[serde(default, deserialize_with = "de_opt_string")]
    details: Option<String>,
}

// ------------------------------------------------------------- models

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Traffic {
    #[serde(default, deserialize_with = "de_opt_i64")]
    pub total: Option<i64>,
    #[serde(default, deserialize_with = "de_opt_i64")]
    pub left: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserInfo {
    #[serde(default, deserialize_with = "de_string")]
    pub email: String,
    #[serde(default, deserialize_with = "de_bool")]
    pub is_premium: bool,
    #[serde(default, deserialize_with = "de_opt_i64")]
    pub premium_end_time: Option<i64>,
    #[serde(default, deserialize_with = "de_string")]
    pub state: String,
    #[serde(default)]
    pub traffic: Traffic,
}

#[derive(Debug, Deserialize)]
pub struct LoginResponse {
    #[serde(default, deserialize_with = "de_string")]
    pub token: String,
    #[serde(default)]
    pub user: UserInfo,
}

#[derive(Debug, Deserialize)]
pub struct UserInfoResponse {
    #[serde(default)]
    pub user: UserInfo,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FileNode {
    #[serde(default, deserialize_with = "de_string")]
    pub file_id: String,
    #[serde(default, deserialize_with = "de_string")]
    pub name: String,
    #[serde(default, deserialize_with = "de_string")]
    pub hash: String,
    #[serde(default, deserialize_with = "de_u64")]
    pub size: u64,
    #[serde(default, deserialize_with = "de_i64")]
    pub created: i64,
    #[serde(default, deserialize_with = "de_string")]
    pub url: String,
}

#[derive(Debug, Deserialize)]
pub struct FileInfoResponse {
    #[serde(default)]
    pub file: FileNode,
}

#[derive(Debug, Deserialize)]
pub struct DownloadResponse {
    #[serde(default, deserialize_with = "de_string")]
    pub download_url: String,
    #[serde(default, deserialize_with = "de_u64")]
    pub delay: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CheckLinkEntry {
    #[serde(default, deserialize_with = "de_string")]
    pub url: String,
    #[serde(default, deserialize_with = "de_opt_string")]
    pub filename: Option<String>,
    #[serde(default, deserialize_with = "de_opt_i64")]
    pub size: Option<i64>,
    #[serde(default, deserialize_with = "de_string")]
    pub status: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct FolderNode {
    #[serde(default, deserialize_with = "de_string")]
    pub folder_id: String,
    #[serde(default, deserialize_with = "de_opt_string")]
    pub parent_folder_id: Option<String>,
    #[serde(default, deserialize_with = "de_string")]
    pub name: String,
    #[serde(default, deserialize_with = "de_u64")]
    pub nb_folders: u64,
    #[serde(default, deserialize_with = "de_u64")]
    pub nb_files: u64,
    #[serde(default, deserialize_with = "de_u64")]
    pub size_files: u64,
    #[serde(default, deserialize_with = "de_i64")]
    pub created: i64,
    #[serde(default, deserialize_with = "null_vec")]
    pub folders: Vec<FolderNode>,
    #[serde(default, deserialize_with = "null_vec")]
    pub files: Vec<FileNode>,
}

fn null_vec<'de, D, T>(d: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Pager {
    #[serde(default, deserialize_with = "de_u64")]
    pub current: u64,
    #[serde(default, deserialize_with = "de_u64")]
    pub total: u64,
}

#[derive(Debug, Deserialize)]
pub struct FolderContent {
    #[serde(default)]
    pub folder: FolderNode,
    #[serde(default)]
    pub pager: Pager,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tolerant_models() {
        let v = serde_json::json!({"token":"t","user":{"email":"a@b","is_premium":1,
            "premium_end_time":"1800000000","traffic":{"total":"100","left":null},
            "storage":{"total":"4398046511104"}}});
        let r: LoginResponse = serde_json::from_value(v).unwrap();
        assert!(r.user.is_premium);
        assert_eq!(r.user.premium_end_time, Some(1_800_000_000));
        assert_eq!(r.user.traffic.total, Some(100));
        assert_eq!(r.user.traffic.left, None);
        let v = serde_json::json!({"folder":{"folder_id":5,"nb_files":"1","nb_folders":null,
            "files":[{"file_id":123,"size":"7","hash":null}],"folders":null},"pager":{"current":"1","total":2}});
        let f: FolderContent = serde_json::from_value(v).unwrap();
        assert_eq!(f.folder.folder_id, "5");
        assert_eq!(f.folder.nb_files, 1);
        assert_eq!(f.folder.files[0].file_id, "123");
        assert_eq!(f.folder.files[0].size, 7);
        assert_eq!(f.pager.total, 2);
    }
}
