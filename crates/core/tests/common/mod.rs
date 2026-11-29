#![allow(dead_code)]
//! Local mock of the Rapidgator API v2 plus a Range-capable file server.

pub mod web;

use axum::body::{Body, Bytes};
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use md5::{Digest, Md5};
use mydownloader_core::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Decrements `a` unless it is zero; true when it did. (A compare-exchange
/// loop: `fetch_update` is deprecated on newer toolchains.)
pub fn take_one(a: &AtomicUsize) -> bool {
    let mut cur = a.load(Ordering::SeqCst);
    while cur > 0 {
        match a.compare_exchange(cur, cur - 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(v) => cur = v,
        }
    }
    false
}

pub fn md5_hex(data: &[u8]) -> String {
    let mut h = Md5::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn payload(len: usize, seed: u8) -> Vec<u8> {
    let mut x: u32 = 0x1234_5678 ^ seed as u32;
    (0..len)
        .map(|_| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 24) as u8
        })
        .collect()
}

#[derive(Clone)]
pub struct MockFile {
    pub name: String,
    pub data: Vec<u8>,
    /// Hash reported by the API (defaults to the real md5).
    pub hash: String,
}

#[derive(Clone, Default)]
pub struct MockFolder {
    pub name: String,
    pub files: Vec<String>,
    pub folders: Vec<String>,
}

#[derive(Default)]
pub struct MockState {
    pub base: Mutex<String>,
    pub files: Mutex<HashMap<String, MockFile>>,
    pub folders: Mutex<HashMap<String, MockFolder>>,
    pub counts: Mutex<HashMap<String, usize>>,
    pub tokens: Mutex<HashSet<String>>,
    /// email -> (password, required 2fa code)
    pub users: Mutex<HashMap<String, (String, Option<String>)>>,
    pub token_seq: AtomicUsize,
    /// endpoint -> (http status, remaining failures)
    pub fail: Mutex<HashMap<String, (u16, usize)>>,
    pub batches: Mutex<Vec<usize>>,
    /// The URLs of every `file/check_link` request, in order.
    pub check_urls: Mutex<Vec<Vec<String>>>,
    /// endpoint -> requests that still succeed before `fail` applies.
    pub fail_skip: Mutex<HashMap<String, usize>>,
    pub ignore_range: AtomicBool,
    pub drop_after: AtomicI64,
    pub drop_times: AtomicUsize,
    pub reject_next_dl: AtomicUsize,
    pub served: AtomicU64,
    pub ranges: Mutex<Vec<String>>,
    pub chunk_delay_ms: AtomicU64,
    pub folder_page_size: AtomicUsize,
    pub dl_seq: AtomicUsize,
    /// When set, `file/download` returns the URL of this file path instead.
    pub dl_active: AtomicUsize,
    pub max_dl_active: AtomicUsize,
    /// "endpoint:file_id" -> number of requests that named that file.
    pub file_counts: Mutex<HashMap<String, usize>>,
    /// "endpoint:file_id" -> HTTP status it always answers with.
    pub fail_files: Mutex<HashMap<String, u16>>,
}

pub struct Mock {
    pub state: Arc<MockState>,
    pub root: String,
    pub api: String,
}

fn ok(v: Value) -> Response {
    axum::Json(json!({"response": v, "status": 200, "details": null})).into_response()
}

fn err(code: i64, msg: &str) -> Response {
    axum::Json(json!({"response": null, "status": code, "details": msg})).into_response()
}

impl MockState {
    pub fn count(&self, ep: &str) -> usize {
        *self.counts.lock().unwrap().get(ep).unwrap_or(&0)
    }
    pub fn add_file(&self, id: &str, name: &str, data: Vec<u8>) {
        let hash = md5_hex(&data);
        self.files.lock().unwrap().insert(
            id.into(),
            MockFile {
                name: name.into(),
                data,
                hash,
            },
        );
    }
    pub fn add_user(&self, email: &str, pw: &str, code: Option<&str>) {
        self.users
            .lock()
            .unwrap()
            .insert(email.into(), (pw.into(), code.map(String::from)));
    }
    pub fn expire_tokens(&self) {
        self.tokens.lock().unwrap().clear();
    }
    pub fn file_count(&self, ep: &str, id: &str) -> usize {
        *self
            .file_counts
            .lock()
            .unwrap()
            .get(&format!("{ep}:{id}"))
            .unwrap_or(&0)
    }
    /// Every request of `ep` for file `id` answers with `http` (0 = stop).
    pub fn fail_file(&self, ep: &str, id: &str, http: u16) {
        let k = format!("{ep}:{id}");
        if http == 0 {
            self.fail_files.lock().unwrap().remove(&k);
        } else {
            self.fail_files.lock().unwrap().insert(k, http);
        }
    }
    pub fn fail_endpoint(&self, ep: &str, http: u16, times: usize) {
        self.fail.lock().unwrap().insert(ep.into(), (http, times));
    }
    /// The next `skip` requests of `ep` succeed, then `times` fail.
    pub fn fail_endpoint_after(&self, ep: &str, skip: usize, http: u16, times: usize) {
        self.fail_skip.lock().unwrap().insert(ep.into(), skip);
        self.fail_endpoint(ep, http, times);
    }
}

async fn api(
    State(st): State<Arc<MockState>>,
    Path(ep): Path<String>,
    Form(p): Form<HashMap<String, String>>,
) -> Response {
    *st.counts.lock().unwrap().entry(ep.clone()).or_default() += 1;
    if let Some(id) = p.get("file_id") {
        let k = format!("{ep}:{id}");
        *st.file_counts.lock().unwrap().entry(k.clone()).or_default() += 1;
        if let Some(code) = st.fail_files.lock().unwrap().get(&k) {
            return (StatusCode::from_u16(*code).unwrap(), "boom").into_response();
        }
    }
    {
        let mut skip = st.fail_skip.lock().unwrap();
        let waiting = match skip.get_mut(&ep) {
            Some(n) if *n > 0 => {
                *n -= 1;
                true
            }
            _ => false,
        };
        drop(skip);
        let mut f = st.fail.lock().unwrap();
        if let Some((code, left)) = f.get_mut(&ep).filter(|_| !waiting) {
            if *left > 0 {
                *left -= 1;
                return (StatusCode::from_u16(*code).unwrap(), "boom").into_response();
            }
        }
    }
    if ep == "user/login" {
        let (Some(l), Some(pw)) = (p.get("login"), p.get("password")) else {
            return err(400, "Error: Missing parameters");
        };
        let users = st.users.lock().unwrap();
        match users.get(l) {
            Some((upw, code)) if upw == pw => {
                if let Some(c) = code {
                    if p.get("code") != Some(c) {
                        return err(401, "Error: Invalid auth code");
                    }
                }
                let tok = format!("tok{}", st.token_seq.fetch_add(1, Ordering::SeqCst));
                st.tokens.lock().unwrap().insert(tok.clone());
                return ok(json!({"token": tok, "user": {
                    "email": l, "is_premium": true, "premium_end_time": "1900000000",
                    "state": "1",
                    "traffic": {"total": "1099511627776", "left": null},
                    "storage": {"total": "4398046511104", "left": 100}
                }}));
            }
            _ => return err(401, "Error: Login or password is wrong"),
        }
    }
    let tok = p.get("token").cloned().unwrap_or_default();
    if !st.tokens.lock().unwrap().contains(&tok) {
        return err(401, "Error: Session not exist");
    }
    let base = st.base.lock().unwrap().clone();
    match ep.as_str() {
        "user/info" => ok(json!({"user": {"email": "u@example.com", "is_premium": 1,
            "premium_end_time": 1900000000, "traffic": {"total": 5, "left": "3"}}})),
        "file/info" => {
            let id = p.get("file_id").cloned().unwrap_or_default();
            match st.files.lock().unwrap().get(&id) {
                None => err(404, "Error: File not found"),
                Some(f) => ok(
                    json!({"file": {"file_id": id, "mode": "0", "mode_label": "All",
                    "folder_id": null, "name": f.name, "hash": f.hash,
                    "size": f.data.len().to_string(), "created": "1700000000",
                    "url": format!("https://rapidgator.net/file/{id}")}}),
                ),
            }
        }
        "file/check_link" => {
            let urls: Vec<&str> = p
                .get("url")
                .map(|u| u.split(',').collect())
                .unwrap_or_default();
            st.batches.lock().unwrap().push(urls.len());
            st.check_urls
                .lock()
                .unwrap()
                .push(urls.iter().map(|u| u.to_string()).collect());
            if urls.len() > 25 {
                return err(400, "Error: Many links");
            }
            let files = st.files.lock().unwrap();
            let arr: Vec<Value> = urls
                .iter()
                .map(|u| {
                    let id = u.rsplit("/file/").next().unwrap_or("").split('/').next().unwrap_or("");
                    match files.get(id) {
                        Some(f) => json!({"url": u, "filename": f.name, "size": f.data.len().to_string(), "status": "ACCESS"}),
                        None => json!({"url": u, "filename": null, "size": null, "status": "NO ACCESS"}),
                    }
                })
                .collect();
            ok(Value::Array(arr))
        }
        "file/download" => {
            let id = p.get("file_id").cloned().unwrap_or_default();
            if !st.files.lock().unwrap().contains_key(&id) {
                return err(404, "Error: File not found");
            }
            let n = st.dl_seq.fetch_add(1, Ordering::SeqCst);
            ok(json!({"download_url": format!("{base}/dl/n{n}/{id}"), "delay": 0}))
        }
        "folder/content" => {
            let fid = p.get("folder_id").cloned().unwrap_or_else(|| "0".into());
            let page: usize = p.get("page").and_then(|v| v.parse().ok()).unwrap_or(1);
            let folders = st.folders.lock().unwrap();
            let Some(f) = folders.get(&fid) else {
                return err(404, "Error: Folder not found");
            };
            let ps = match st.folder_page_size.load(Ordering::SeqCst) {
                0 => 500,
                n => n,
            };
            let files = st.files.lock().unwrap();
            let total = f.files.len().div_ceil(ps).max(1);
            let chunk: Vec<Value> = f
                .files
                .iter()
                .skip((page - 1) * ps)
                .take(ps)
                .filter_map(|id| files.get(id).map(|x| (id, x)))
                .map(|(id, x)| {
                    json!({"file_id": id, "mode": 0, "name": x.name, "hash": x.hash,
                    "size": x.data.len().to_string(), "created": 1700000000,
                    "url": format!("https://rapidgator.net/file/{id}/{}.html", x.name)})
                })
                .collect();
            let subs: Vec<Value> = if page == 1 {
                f.folders
                    .iter()
                    .filter_map(|id| folders.get(id).map(|x| (id, x)))
                    .map(|(id, x)| json!({"folder_id": id, "name": x.name, "nb_files": x.files.len().to_string()}))
                    .collect()
            } else {
                vec![]
            };
            ok(
                json!({"folder": {"folder_id": fid, "mode": 0, "parent_folder_id": null,
                "name": f.name, "url": "", "nb_folders": f.folders.len().to_string(),
                "nb_files": f.files.len().to_string(), "size_files": "0", "created": 1,
                "folders": subs, "files": chunk}, "pager": {"current": page.to_string(), "total": total}}),
            )
        }
        _ => err(404, "Error: Unknown method"),
    }
}

struct ActiveGuard(Arc<MockState>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.dl_active.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn dl(
    State(st): State<Arc<MockState>>,
    Path((_nonce, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let range = headers
        .get("range")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    st.ranges
        .lock()
        .unwrap()
        .push(range.clone().unwrap_or_else(|| "-".into()));
    if take_one(&st.reject_next_dl) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(file) = st.files.lock().unwrap().get(&id).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let total = file.data.len();
    let (start, end, partial) = match (&range, st.ignore_range.load(Ordering::SeqCst)) {
        (Some(r), false) => {
            let r = r.trim_start_matches("bytes=");
            let (a, b) = r.split_once('-').unwrap_or(("0", ""));
            let a: usize = a.parse().unwrap_or(0);
            let b: usize = b.parse().map(|v: usize| v + 1).unwrap_or(total).min(total);
            if a >= total {
                return StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            }
            (a, b, true)
        }
        _ => (0, total, false),
    };
    let drop_at: Option<usize> =
        if st.drop_after.load(Ordering::SeqCst) >= 0 && take_one(&st.drop_times) {
            Some(st.drop_after.load(Ordering::SeqCst) as usize)
        } else {
            None
        };
    let delay = st.chunk_delay_ms.load(Ordering::SeqCst);
    let data = Arc::new(file.data);
    let n = st.dl_active.fetch_add(1, Ordering::SeqCst) + 1;
    st.max_dl_active.fetch_max(n, Ordering::SeqCst);
    let guard = Arc::new(ActiveGuard(st.clone()));
    let stream = futures_util::stream::unfold(
        (start, 0usize, st.clone(), data, guard),
        move |(pos, sent, st, data, guard)| async move {
            if pos >= end {
                return None;
            }
            if let Some(d) = drop_at {
                if sent >= d {
                    // Let the client drain what was sent before the reset.
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    return Some((
                        Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "drop",
                        )),
                        (end, sent, st, data, guard),
                    ));
                }
            }
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let mut n = 16 * 1024usize;
            if let Some(d) = drop_at {
                n = n.min(d - sent).max(1);
            }
            let to = (pos + n).min(end);
            st.served.fetch_add((to - pos) as u64, Ordering::SeqCst);
            let b = Bytes::copy_from_slice(&data[pos..to]);
            Some((
                Ok::<_, std::io::Error>(b),
                (to, sent + (to - pos), st, data, guard),
            ))
        },
    );
    let mut r = Response::builder()
        .status(if partial { 206 } else { 200 })
        .header("accept-ranges", "bytes")
        .header("content-length", (end - start).to_string());
    if partial {
        r = r.header(
            "content-range",
            format!("bytes {}-{}/{}", start, end - 1, total),
        );
    }
    r.body(Body::from_stream(stream)).unwrap()
}

/// `/ctl/failfile/<http>/<file_id>/<endpoint>` makes one file's requests fail
/// (`0` ends it); `/ctl/filecount/<file_id>/<endpoint>` counts them.
/// `/ctl/fail/<http>/<times>/<endpoint>` makes an endpoint answer with that
/// HTTP status for the next `times` requests; `/ctl/count/<endpoint>` returns
/// how many requests it has received. Lets an end-to-end script cause and end
/// an outage in the running mock.
async fn ctl_fail(
    State(st): State<Arc<MockState>>,
    Path((code, times, ep)): Path<(u16, usize, String)>,
) -> String {
    st.fail_endpoint(&ep, code, times);
    "ok".into()
}

async fn ctl_fail_file(
    State(st): State<Arc<MockState>>,
    Path((code, id, ep)): Path<(u16, String, String)>,
) -> String {
    st.fail_file(&ep, &id, code);
    "ok".into()
}

async fn ctl_file_count(
    State(st): State<Arc<MockState>>,
    Path((id, ep)): Path<(String, String)>,
) -> String {
    st.file_count(&ep, &id).to_string()
}

async fn ctl_count(State(st): State<Arc<MockState>>, Path(ep): Path<String>) -> String {
    st.count(&ep).to_string()
}

/// `POST /ctl/addfile/<id>/<name>` with the bytes as body: serves a new file.
async fn ctl_add_file(
    State(st): State<Arc<MockState>>,
    Path((id, name)): Path<(String, String)>,
    body: Bytes,
) -> String {
    st.add_file(&id, &name, body.to_vec());
    "ok".into()
}

pub async fn start_mock() -> Mock {
    let state = Arc::new(MockState::default());
    state.drop_after.store(-1, Ordering::SeqCst);
    let app = Router::new()
        .route("/api/v2/{*ep}", post(api))
        .route("/dl/{nonce}/{id}", get(dl))
        .route("/ctl/fail/{code}/{times}/{*ep}", get(ctl_fail))
        .route("/ctl/count/{*ep}", get(ctl_count))
        .route("/ctl/addfile/{id}/{name}", post(ctl_add_file))
        .route("/ctl/failfile/{code}/{id}/{*ep}", get(ctl_fail_file))
        .route("/ctl/filecount/{id}/{*ep}", get(ctl_file_count))
        .with_state(state.clone());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    let root = format!("http://{addr}");
    *state.base.lock().unwrap() = root.clone();
    Mock {
        state,
        api: format!("{root}/api/v2"),
        root,
    }
}

// ------------------------------------------------------------ harness

pub struct Env {
    pub mock: Mock,
    pub core: Core,
    pub dir: tempfile::TempDir,
    pub store: Arc<MemoryCredentialStore>,
    pub events: Arc<Mutex<Vec<CoreEvent>>>,
}

impl Env {
    pub fn dest(&self) -> std::path::PathBuf {
        self.dir.path().join("dl")
    }
    pub fn dest_str(&self) -> String {
        self.dest().to_string_lossy().into_owned()
    }
    pub fn data_dir(&self) -> std::path::PathBuf {
        self.dir.path().join("data")
    }
    pub async fn login(&self) {
        self.core
            .login("me@example.com".into(), "secret".into(), None, true)
            .await
            .unwrap();
    }
    pub fn events_named(&self, name: &str) -> Vec<CoreEvent> {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.name() == name)
            .cloned()
            .collect()
    }
    pub fn link(&self, id: &str, name: &str, size: Option<u64>) -> NewLink {
        NewLink {
            url: format!("https://rapidgator.net/file/{id}/{name}.html"),
            file_id: id.into(),
            name: Some(name.into()),
            size,
            relative_dir: String::new(),
            source_url: None,
        }
    }
    pub async fn add(&self, links: Vec<NewLink>, auto: bool) -> i64 {
        self.core
            .add_package("pkg".into(), self.dest_str(), None, links, auto, false)
            .await
            .unwrap()
    }
    pub fn items(&self) -> Vec<DownloadItem> {
        self.core
            .list_packages()
            .unwrap()
            .into_iter()
            .flat_map(|p| p.items)
            .collect()
    }
    pub fn item_by_file(&self, file_id: &str) -> DownloadItem {
        self.items()
            .into_iter()
            .find(|i| i.file_id == file_id)
            .unwrap()
    }
    pub async fn wait_state(&self, file_id: &str, st: ItemState) -> DownloadItem {
        let t = Instant::now();
        loop {
            let it = self.items().into_iter().find(|i| i.file_id == file_id);
            if let Some(it) = it {
                if it.state == st {
                    return it;
                }
                if t.elapsed() > Duration::from_secs(20) {
                    panic!("timeout waiting for {file_id} to be {st:?}, now {it:?}");
                }
            } else if t.elapsed() > Duration::from_secs(20) {
                panic!("timeout: item {file_id} missing");
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
}

pub type Tweak = Box<dyn Fn(&mut Settings)>;
pub type TuningTweak = Box<dyn Fn(&mut Tuning)>;

pub struct Opts {
    pub min_segment: u64,
    pub extractor: Option<Arc<dyn Extractor>>,
    pub tweak: Option<Tweak>,
    pub login: bool,
    /// Keys and endpoints of the AI providers.
    pub ai: Option<(Arc<MemoryKeyStore>, AiEndpoints)>,
    pub tuning: Option<TuningTweak>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            min_segment: 8192,
            extractor: None,
            tweak: None,
            login: true,
            ai: None,
            tuning: None,
        }
    }
}

pub fn tuning(min_segment: u64) -> Tuning {
    Tuning {
        api_backoff: Duration::from_millis(10),
        net_backoff: Duration::from_millis(20),
        max_stall_retries: 4,
        progress_interval: Duration::from_millis(40),
        checkpoint_interval: Duration::from_millis(80),
        min_segment_size: min_segment,
        max_download_delay: Duration::from_secs(2),
        hold_backoff: vec![Duration::from_millis(400), Duration::from_millis(800)],
        ai_retry_base: Duration::from_millis(10),
        ai_max_retry_wait: Duration::from_millis(200),
        watch_tick: Duration::from_millis(50),
        ai_force_copy: false,
        watch_batch_pause: Duration::from_millis(5),
        ai_fault: None,
    }
}

pub fn config(
    mock_api: &str,
    dir: &std::path::Path,
    store: Arc<MemoryCredentialStore>,
    o: &Opts,
) -> CoreConfig {
    let mut cfg = CoreConfig::new(dir.join("data"), dir.join("logs"), store, dir.join("dl"));
    cfg.api_base = Some(mock_api.to_string());
    cfg.extractor = o.extractor.clone();
    cfg.tuning = tuning(o.min_segment);
    if let Some(t) = &o.tuning {
        t(&mut cfg.tuning);
    }
    if let Some((keys, eps)) = &o.ai {
        cfg.ai_keys = keys.clone();
        cfg.ai_endpoints = eps.clone();
    }
    cfg
}

pub async fn setup(o: Opts) -> Env {
    let mock = start_mock().await;
    mock.state.add_user("me@example.com", "secret", None);
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryCredentialStore::new());
    let core = Core::open(config(&mock.api, dir.path(), store.clone(), &o))
        .await
        .unwrap();
    if let Some(t) = &o.tweak {
        let mut s = core.get_settings();
        t(&mut s);
        core.set_settings(s).unwrap();
    }
    let events = collect(&core);
    let env = Env {
        mock,
        core,
        dir,
        store,
        events,
    };
    if o.login {
        env.login().await;
    }
    env
}

impl Env {
    /// Gracefully stops the core and opens a new one on the same data.
    pub async fn reopen(&mut self, o: &Opts) {
        self.core.shutdown().await;
        let cfg = config(&self.mock.api, self.dir.path(), self.store.clone(), o);
        self.core = Core::open(cfg).await.unwrap();
        self.events = collect(&self.core);
    }

    pub async fn wait_event(&self, pred: impl Fn(&CoreEvent) -> bool) -> CoreEvent {
        let t = Instant::now();
        loop {
            if let Some(e) = self.events.lock().unwrap().iter().find(|e| pred(e)) {
                return e.clone();
            }
            if t.elapsed() > Duration::from_secs(20) {
                panic!("timeout waiting for event");
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
}

pub fn collect(core: &Core) -> Arc<Mutex<Vec<CoreEvent>>> {
    let ev = Arc::new(Mutex::new(Vec::new()));
    let mut rx = core.subscribe();
    let e2 = ev.clone();
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(e) => e2.lock().unwrap().push(e),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => break,
            }
        }
    });
    ev
}
