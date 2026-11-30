#![allow(dead_code)]
//! Local mocks of a link-list web page and of the two AI protocols.
//! Nothing here talks to a real host.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

// ---------------------------------------------------------------- pages

#[derive(Clone)]
pub struct PageSpec {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub location: Option<String>,
}

impl PageSpec {
    pub fn html(s: &str) -> PageSpec {
        PageSpec::bytes("text/html; charset=utf-8", s.as_bytes().to_vec())
    }
    pub fn bytes(ct: &str, body: Vec<u8>) -> PageSpec {
        PageSpec {
            status: 200,
            content_type: Some(ct.to_string()),
            body,
            etag: None,
            last_modified: None,
            location: None,
        }
    }
    pub fn status(code: u16) -> PageSpec {
        PageSpec {
            status: code,
            content_type: Some("text/html".into()),
            body: b"<html>error</html>".to_vec(),
            etag: None,
            last_modified: None,
            location: None,
        }
    }
    pub fn redirect(to: &str) -> PageSpec {
        PageSpec {
            status: 302,
            content_type: None,
            body: vec![],
            etag: None,
            last_modified: None,
            location: Some(to.to_string()),
        }
    }
    pub fn etag(mut self, e: &str) -> PageSpec {
        self.etag = Some(e.to_string());
        self
    }
    pub fn last_modified(mut self, e: &str) -> PageSpec {
        self.last_modified = Some(e.to_string());
        self
    }
}

#[derive(Default)]
pub struct PagesState {
    pub pages: Mutex<HashMap<String, PageSpec>>,
    pub hits: Mutex<HashMap<String, usize>>,
    /// Requests that carried `If-None-Match` or `If-Modified-Since`.
    pub conditional: Mutex<HashMap<String, usize>>,
    pub user_agents: Mutex<Vec<String>>,
    /// Requests that carried a cookie.
    pub cookies: Mutex<usize>,
}

pub struct MockPages {
    pub state: Arc<PagesState>,
    pub root: String,
}

impl MockPages {
    pub fn url(&self, name: &str) -> String {
        format!("{}/p/{name}", self.root)
    }
    pub fn set(&self, name: &str, spec: PageSpec) {
        self.state.pages.lock().unwrap().insert(name.into(), spec);
    }
    pub fn hits(&self, name: &str) -> usize {
        *self.state.hits.lock().unwrap().get(name).unwrap_or(&0)
    }
    pub fn conditional_hits(&self, name: &str) -> usize {
        *self
            .state
            .conditional
            .lock()
            .unwrap()
            .get(name)
            .unwrap_or(&0)
    }
}

async fn serve_page(
    State(st): State<Arc<PagesState>>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    *st.hits.lock().unwrap().entry(name.clone()).or_default() += 1;
    if let Some(ua) = headers.get("user-agent").and_then(|v| v.to_str().ok()) {
        st.user_agents.lock().unwrap().push(ua.to_string());
    }
    if headers.contains_key("cookie") {
        *st.cookies.lock().unwrap() += 1;
    }
    let inm = headers.get("if-none-match").and_then(|v| v.to_str().ok());
    let ims = headers
        .get("if-modified-since")
        .and_then(|v| v.to_str().ok());
    if inm.is_some() || ims.is_some() {
        *st.conditional
            .lock()
            .unwrap()
            .entry(name.clone())
            .or_default() += 1;
    }
    let Some(spec) = st.pages.lock().unwrap().get(&name).cloned() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let etag_ok = match (&spec.etag, inm) {
        (Some(e), Some(i)) => e == i,
        _ => false,
    };
    let lm_ok = match (&spec.last_modified, ims) {
        (Some(e), Some(i)) => e == i,
        _ => false,
    };
    if (spec.etag.is_some() || spec.last_modified.is_some())
        && (etag_ok || (spec.etag.is_none() && lm_ok))
    {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    let mut r = Response::builder().status(spec.status);
    if let Some(ct) = &spec.content_type {
        r = r.header("content-type", ct);
    }
    if let Some(e) = &spec.etag {
        r = r.header("etag", e);
    }
    if let Some(m) = &spec.last_modified {
        r = r.header("last-modified", m);
    }
    if let Some(l) = &spec.location {
        r = r.header("location", l);
    }
    r.body(Body::from(spec.body)).unwrap()
}

/// `POST /ctl/pageset/<name>?enc=shift_jis&etag=x` with the HTML as body.
async fn ctl_pageset(
    State(st): State<Arc<PagesState>>,
    Path(name): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    body: String,
) -> String {
    let (ct, bytes) = match q.get("enc").map(String::as_str) {
        Some(enc) => {
            let e = encoding_rs::Encoding::for_label(enc.as_bytes()).unwrap_or(encoding_rs::UTF_8);
            (
                format!("text/html; charset={enc}"),
                e.encode(&body).0.into_owned(),
            )
        }
        None => ("text/html; charset=utf-8".to_string(), body.into_bytes()),
    };
    let mut spec = PageSpec::bytes(&ct, bytes);
    spec.etag = q.get("etag").cloned();
    st.pages.lock().unwrap().insert(name, spec);
    "ok".into()
}

async fn ctl_pagehits(State(st): State<Arc<PagesState>>, Path(name): Path<String>) -> String {
    st.hits
        .lock()
        .unwrap()
        .get(&name)
        .copied()
        .unwrap_or(0)
        .to_string()
}

pub fn pages_router(state: Arc<PagesState>) -> Router {
    Router::new()
        .route("/p/{*name}", get(serve_page))
        .route("/ctl/pageset/{*name}", post(ctl_pageset))
        .route("/ctl/pagehits/{*name}", get(ctl_pagehits))
        .with_state(state)
}

pub async fn start_pages() -> MockPages {
    let state = Arc::new(PagesState::default());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = pages_router(state.clone());
    tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    MockPages {
        state,
        root: format!("http://{addr}"),
    }
}

// ------------------------------------------------------------------- AI

#[derive(Clone)]
pub struct Scripted {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Scripted {
    pub fn anthropic_error(
        status: u16,
        kind: &str,
        msg: &str,
        retry_after: Option<&str>,
    ) -> Scripted {
        Scripted {
            status,
            headers: retry_after
                .map(|r| vec![("retry-after".to_string(), r.to_string())])
                .unwrap_or_default(),
            body: json!({"type": "error", "error": {"type": kind, "message": msg}}).to_string(),
        }
    }
    pub fn anthropic_refusal(category: &str) -> Scripted {
        Scripted {
            status: 200,
            headers: vec![],
            body: json!({"type":"message","role":"assistant","content":[],
                "stop_reason":"refusal","stop_details":{"category":category}})
            .to_string(),
        }
    }
    pub fn anthropic_max_tokens() -> Scripted {
        Scripted {
            status: 200,
            headers: vec![],
            body: json!({"type":"message","role":"assistant",
                "content":[{"type":"text","text":"{\"title\":"}],"stop_reason":"max_tokens"})
            .to_string(),
        }
    }
    pub fn openai_error(status: u16, msg: &str, retry_after: Option<&str>) -> Scripted {
        Scripted {
            status,
            headers: retry_after
                .map(|r| vec![("retry-after".to_string(), r.to_string())])
                .unwrap_or_default(),
            body: json!({"error": {"message": msg, "type": "invalid_request_error"}}).to_string(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Recorded {
    pub path: String,
    /// lower-case names
    pub headers: HashMap<String, String>,
    pub body: Value,
}

pub struct AiMockState {
    pub requests: Mutex<Vec<Recorded>>,
    pub script: Mutex<VecDeque<Scripted>>,
    pub book: Mutex<Value>,
    /// The OpenAI-style server answers 400 when `response_format` is sent.
    pub reject_response_format: AtomicBool,
    /// The OpenAI-style reply wraps the JSON in prose and a code fence.
    pub chatty_openai: AtomicBool,
}

impl Default for AiMockState {
    fn default() -> Self {
        AiMockState {
            requests: Mutex::new(vec![]),
            script: Mutex::new(VecDeque::new()),
            book: Mutex::new(json!({"title": "Sample Saga", "volume": "3",
                "author": "Some Author", "publisher": "Sample Press", "confidence": 0.93})),
            reject_response_format: AtomicBool::new(false),
            chatty_openai: AtomicBool::new(false),
        }
    }
}

pub struct MockAi {
    pub state: Arc<AiMockState>,
    pub root: String,
}

impl MockAi {
    /// Base URL for the OpenAI-compatible setting.
    pub fn openai_base(&self) -> String {
        format!("{}/v1", self.root)
    }
    pub fn push(&self, s: Scripted) {
        self.state.script.lock().unwrap().push_back(s);
    }
    pub fn set_book(&self, v: Value) {
        *self.state.book.lock().unwrap() = v;
    }
    pub fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }
    pub fn count(&self) -> usize {
        self.state.requests.lock().unwrap().len()
    }
}

fn record(st: &AiMockState, path: &str, headers: &HeaderMap, body: &str) -> Value {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    st.requests.lock().unwrap().push(Recorded {
        path: path.into(),
        headers: headers
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_ascii_lowercase(),
                    v.to_str().unwrap_or("").to_string(),
                )
            })
            .collect(),
        body: v.clone(),
    });
    v
}

fn scripted(s: Scripted) -> Response {
    let mut r = Response::builder()
        .status(s.status)
        .header("content-type", "application/json");
    for (k, v) in s.headers {
        r = r.header(k, v);
    }
    r.body(Body::from(s.body)).unwrap()
}

fn has_image(v: &Value) -> bool {
    v.to_string().contains("\"image\"") || v.to_string().contains("image_url")
}

async fn anthropic(
    State(st): State<Arc<AiMockState>>,
    headers: HeaderMap,
    body: String,
) -> Response {
    let req = record(&st, "/v1/messages", &headers, &body);
    if let Some(s) = st.script.lock().unwrap().pop_front() {
        return scripted(s);
    }
    let text = if has_image(&req) {
        st.book.lock().unwrap().to_string()
    } else {
        "OK".to_string()
    };
    axum::Json(json!({"id":"msg_1","type":"message","role":"assistant",
        "model": req["model"], "content":[{"type":"text","text": text}],
        "stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}))
    .into_response()
}

async fn openai(State(st): State<Arc<AiMockState>>, headers: HeaderMap, body: String) -> Response {
    let req = record(&st, "/v1/chat/completions", &headers, &body);
    if let Some(s) = st.script.lock().unwrap().pop_front() {
        return scripted(s);
    }
    if req.get("response_format").is_some() && st.reject_response_format.load(Ordering::SeqCst) {
        return scripted(Scripted::openai_error(
            400,
            "response_format is not supported by this server",
            None,
        ));
    }
    let text = if has_image(&req) {
        let b = st.book.lock().unwrap().to_string();
        if st.chatty_openai.load(Ordering::SeqCst) {
            format!("Here is what I read:\n```json\n{b}\n```\nHope that helps!")
        } else {
            b
        }
    } else {
        "OK".to_string()
    };
    axum::Json(json!({"id":"c1","object":"chat.completion",
        "choices":[{"index":0,"message":{"role":"assistant","content":text},"finish_reason":"stop"}]}))
    .into_response()
}

/// `POST /ctl/ai/book` with the book JSON; `GET /ctl/ai/count`.
async fn ctl_book(State(st): State<Arc<AiMockState>>, body: String) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(&body) {
        *st.book.lock().unwrap() = v;
    }
    "ok".into()
}
async fn ctl_count(State(st): State<Arc<AiMockState>>) -> String {
    st.requests.lock().unwrap().len().to_string()
}
/// The recorded requests without their (image) payloads.
async fn ctl_log(State(st): State<Arc<AiMockState>>) -> axum::Json<Value> {
    let log: Vec<Value> = st
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| {
            json!({"path": r.path, "headers": r.headers,
                "model": r.body["model"], "hasImage": has_image(&r.body)})
        })
        .collect();
    axum::Json(Value::Array(log))
}

pub fn ai_router(state: Arc<AiMockState>) -> Router {
    Router::new()
        .route("/v1/messages", post(anthropic))
        .route("/v1/chat/completions", post(openai))
        .route("/ctl/ai/book", post(ctl_book))
        .route("/ctl/ai/count", get(ctl_count))
        .route("/ctl/ai/log", get(ctl_log))
        .with_state(state)
}

pub async fn start_ai() -> MockAi {
    let state = Arc::new(AiMockState::default());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = ai_router(state.clone());
    tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    MockAi {
        state,
        root: format!("http://{addr}"),
    }
}
