//! The loopback endpoint for the browser extension (docs/remote-protocol.md,
//! "Browser extension endpoint"). Listens on 127.0.0.1 only. Every request is
//! checked for Host, Origin, token (except pairing) and body; a failed check
//! is a bare 403.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::response::Response;
use axum::Router;
use mydownloader_core::{ExtensionRow, RemoteDb};
use mydownloader_remote::clean_name;
use mydownloader_remote::util::{b64, ct_eq, hex, now, rand_bytes, sha256, unhex32};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinHandle;

const MAX_BODY: usize = 64 * 1024;
const CODE_TTL_SECS: i64 = 600;
/// A wrong answer is held back this long; wrong answers go one at a time.
const WRONG_DELAY: Duration = Duration::from_secs(1);
const MAX_WAITING_WRONG: usize = 8;
const MAX_CLIENTS: usize = 16;
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// What the endpoint needs from the app.
#[async_trait::async_trait]
pub trait ExtBackend: Send + Sync {
    fn this_pc_name(&self) -> String;
    /// The PCs this one controls, as `{id, name, online, role}`.
    async fn targets(&self) -> Vec<Value>;
    /// `add_links_text` here (`local`) or on a host (kept if unreachable).
    async fn add_links(&self, target: &str, args: Value) -> Result<Value, String>;
    /// Does `target` exist?
    fn has_target(&self, target: &str) -> bool;
    fn links_added(&self, from: &str, result: &Value);
}

/// `ExtensionClient` of `src/lib/types.ts`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionClient {
    pub id: String,
    pub name: String,
    pub origin: String,
    pub paired_at: i64,
    pub last_used_at: Option<i64>,
}

struct Code {
    value: String,
    exp: i64,
}

#[derive(Default)]
struct State_ {
    task: Option<JoinHandle<()>>,
    port: u16,
    code: Option<Code>,
    wrong_delay: Option<Duration>,
}

pub struct Extension {
    db: RemoteDb,
    backend: Arc<dyn ExtBackend>,
    st: Mutex<State_>,
    /// Wrong answers are handled one at a time.
    gate: tokio::sync::Mutex<()>,
    waiting: std::sync::atomic::AtomicUsize,
}

#[derive(Clone)]
struct Shared {
    ext: Arc<Extension>,
    port: u16,
}

impl Extension {
    pub fn new(db: RemoteDb, backend: Arc<dyn ExtBackend>) -> Arc<Extension> {
        Arc::new(Extension {
            db,
            backend,
            st: Mutex::new(State_::default()),
            gate: tokio::sync::Mutex::new(()),
            waiting: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    pub fn is_on(&self) -> bool {
        self.st.lock().unwrap().task.is_some()
    }

    /// Starts listening on `127.0.0.1:port` (0: any port, for tests) and
    /// returns the port. Replaces a running endpoint.
    pub async fn start(self: &Arc<Self>, port: u16) -> Result<u16, String> {
        self.stop();
        let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], port)))
            .await
            .map_err(|e| format!("Cannot listen on 127.0.0.1:{port}: {}", e.kind()))?;
        let bound = listener.local_addr().map_err(|e| e.to_string())?.port();
        let shared = Shared {
            ext: self.clone(),
            port: bound,
        };
        let app = Router::new().fallback(handle).with_state(shared);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let mut st = self.st.lock().unwrap();
        st.task = Some(task);
        st.port = bound;
        Ok(bound)
    }

    /// Stops listening and ends any open pairing code.
    pub fn stop(&self) {
        let mut st = self.st.lock().unwrap();
        if let Some(t) = st.task.take() {
            t.abort();
        }
        st.code = None;
    }

    /// A code of 8 characters, valid for 10 minutes and for one pairing.
    pub fn start_pairing(&self) -> Result<(String, i64), String> {
        let mut st = self.st.lock().unwrap();
        if st.task.is_none() {
            return Err("The browser extension endpoint is off".into());
        }
        let r = rand_bytes::<8>();
        let value: String = r
            .iter()
            .map(|b| CODE_ALPHABET[(*b as usize) % CODE_ALPHABET.len()] as char)
            .collect();
        let exp = now() + CODE_TTL_SECS;
        st.code = Some(Code {
            value: value.clone(),
            exp,
        });
        Ok((value, exp))
    }

    pub fn list(&self) -> Result<Vec<ExtensionClient>, String> {
        Ok(self
            .db
            .extensions()?
            .into_iter()
            .map(|r| ExtensionClient {
                id: r.id,
                name: r.name,
                origin: r.origin,
                paired_at: r.paired_at,
                last_used_at: r.last_used,
            })
            .collect())
    }

    pub fn revoke(&self, id: &str) -> Result<(), String> {
        if self.db.remove_extension(id)? {
            Ok(())
        } else {
            Err("This extension is not paired".into())
        }
    }

    /// For tests only (nothing in the app calls it): how long a wrong answer
    /// is held back.
    pub fn set_wrong_delay(&self, d: Duration) {
        self.st.lock().unwrap().wrong_delay = Some(d);
    }

    /// Takes the code if it is right.
    ///
    /// Every attempt is checked, and the right code is accepted at once,
    /// whatever came before: nothing anybody sends can end the code, block it
    /// or make the owner wait. Wrong answers are held back one second each and
    /// handled one at a time (at most [`MAX_WAITING_WRONG`] wait; the rest are
    /// refused without waiting), which slows guessing down to speed of the
    /// answer, not to the speed of the sender.
    ///
    /// Why that is enough: the code is 8 characters of a 32-letter alphabet,
    /// 40 bits (about 1.1e12 codes). Even 10 000 guesses a second, which is
    /// more than this endpoint can check, make 6e6 guesses in the 10 minutes
    /// the code lives: a chance of about 5.5e-6 of hitting it. Only a process
    /// on this PC can send them at all (loopback, and Host and Origin must
    /// match an extension).
    async fn take_code(&self, given: &str) -> bool {
        let given = given.trim().to_ascii_uppercase();
        let delay = {
            let mut st = self.st.lock().unwrap();
            let delay = st.wrong_delay.unwrap_or(WRONG_DELAY);
            let Some(c) = st.code.as_ref() else {
                return false;
            };
            if c.exp <= now() {
                st.code = None;
                return false;
            }
            if ct_eq(given.as_bytes(), c.value.as_bytes()) {
                st.code = None;
                return true;
            }
            delay
        };
        // Wrong: one at a time, each held back. The counter is given back by
        // a guard, so a client that disconnects while held (the handler is
        // dropped mid-sleep) does not leave a slot taken for good.
        struct Slot<'a>(&'a std::sync::atomic::AtomicUsize);
        impl Drop for Slot<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let before = self
            .waiting
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _slot = Slot(&self.waiting);
        if before < MAX_WAITING_WRONG {
            let _one = self.gate.lock().await;
            tokio::time::sleep(delay).await;
        }
        false
    }

    /// The paired extension a token belongs to. Every row is compared, in
    /// constant time.
    fn client_for(&self, token: &str) -> Option<ExtensionRow> {
        let h = sha256(token.as_bytes());
        let rows = self.db.extensions().ok()?;
        let mut found = None;
        for r in rows {
            if unhex32(&r.token_hash).is_some_and(|x| ct_eq(&x, &h)) {
                found = Some(r);
            }
        }
        found
    }
}

fn status(code: StatusCode) -> Response {
    Response::builder()
        .status(code)
        .body(Body::empty())
        .expect("static response")
}

fn forbidden() -> Response {
    status(StatusCode::FORBIDDEN)
}

fn json_response(code: StatusCode, v: &Value) -> Response {
    Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(v.to_string()))
        .expect("json response")
}

fn host_ok(h: &HeaderMap, port: u16) -> bool {
    let Some(v) = h.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    v == format!("127.0.0.1:{port}") || v.eq_ignore_ascii_case(&format!("localhost:{port}"))
}

fn origin_of(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::ORIGIN)?.to_str().ok()?;
    let rest = v
        .strip_prefix("chrome-extension://")
        .or_else(|| v.strip_prefix("moz-extension://"))?;
    (!rest.is_empty()).then(|| v.to_string())
}

fn bearer(h: &HeaderMap) -> Option<String> {
    let v = h.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (s, t) = v.split_once(' ')?;
    (s.eq_ignore_ascii_case("bearer") && !t.is_empty() && t.len() <= 128)
        .then(|| t.trim().to_string())
}

fn is_json(h: &HeaderMap) -> bool {
    h.get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            let base = v.split(';').next().unwrap_or("").trim();
            base.eq_ignore_ascii_case("application/json")
        })
}

async fn handle(State(s): State<Shared>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let h = &parts.headers;
    // 1. Host: defeats DNS rebinding.
    if !host_ok(h, s.port) {
        return forbidden();
    }
    // 2. Origin: only extensions, never a web page or `null`.
    let Some(origin) = origin_of(h) else {
        return forbidden();
    };
    let path = parts.uri.path().to_string();
    // 3. Token and the origin recorded for it (not for pairing).
    let client = if path == "/v1/pair" {
        None
    } else {
        let Some(tok) = bearer(h) else {
            return forbidden();
        };
        let Some(c) = s.ext.client_for(&tok) else {
            return forbidden();
        };
        if c.origin != origin {
            return forbidden();
        }
        Some(c)
    };
    // 4. Bodies: JSON, at most 64 KiB.
    let mut bytes = Vec::new();
    if parts.method == Method::POST {
        if !is_json(h) {
            return forbidden();
        }
        let too_big = h
            .get(header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<usize>().ok())
            .is_some_and(|n| n > MAX_BODY);
        if too_big {
            return forbidden();
        }
        match axum::body::to_bytes(body, MAX_BODY).await {
            Ok(b) => bytes = b.to_vec(),
            Err(_) => return forbidden(),
        }
    }
    match (&parts.method, path.as_str()) {
        (&Method::POST, "/v1/pair") => pair(&s, &origin, &bytes).await,
        // POST, not GET: Chrome sends no Origin on an extension's GET, and
        // every request must carry the Origin the token was paired from.
        (&Method::POST, "/v1/targets") => targets(&s, client.expect("checked")).await,
        (&Method::POST, "/v1/links") => links(&s, client.expect("checked"), &bytes).await,
        _ => status(StatusCode::NOT_FOUND),
    }
}

async fn pair(s: &Shared, origin: &str, body: &[u8]) -> Response {
    #[derive(Deserialize)]
    struct B {
        code: String,
        #[serde(default)]
        name: String,
    }
    let Ok(b) = serde_json::from_slice::<B>(body) else {
        return forbidden();
    };
    if !s.ext.take_code(&b.code).await {
        return forbidden();
    }
    let db = &s.ext.db;
    if db.extensions().map(|v| v.len()).unwrap_or(MAX_CLIENTS) >= MAX_CLIENTS {
        return forbidden();
    }
    let token = b64(&rand_bytes::<32>());
    let id = hex(&rand_bytes::<8>());
    let mut name = clean_name(&b.name);
    if name.is_empty() {
        name = "Browser".into();
    }
    let row = ExtensionRow {
        id: id.clone(),
        name,
        origin: origin.to_string(),
        token_hash: hex(&sha256(token.as_bytes())),
        paired_at: now(),
        last_used: None,
    };
    if db.put_extension(&row).is_err() {
        return status(StatusCode::INTERNAL_SERVER_ERROR);
    }
    json_response(StatusCode::OK, &json!({ "id": id, "token": token }))
}

async fn targets(s: &Shared, client: ExtensionRow) -> Response {
    let _ = s.ext.db.touch_extension(&client.id, now());
    let mut list =
        vec![json!({"id": "local", "name": s.ext.backend.this_pc_name(), "online": true})];
    list.extend(s.ext.backend.targets().await);
    json_response(StatusCode::OK, &Value::Array(list))
}

async fn links(s: &Shared, client: ExtensionRow, body: &[u8]) -> Response {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct B {
        target: String,
        text: String,
        #[serde(default)]
        source_url: Option<String>,
    }
    let Ok(b) = serde_json::from_slice::<B>(body) else {
        return json_response(
            StatusCode::BAD_REQUEST,
            &json!({"error": "Invalid request"}),
        );
    };
    let _ = s.ext.db.touch_extension(&client.id, now());
    if !s.ext.backend.has_target(&b.target) {
        return json_response(StatusCode::NOT_FOUND, &json!({"error": "Unknown target"}));
    }
    let args = json!({
        "text": b.text,
        "destDir": null,
        "packageName": null,
        "sourceUrl": b.source_url,
    });
    match s.ext.backend.add_links(&b.target, args).await {
        Ok(v) => {
            s.ext.backend.links_added(&client.name, &v);
            json_response(StatusCode::OK, &v)
        }
        Err(e) => json_response(StatusCode::BAD_REQUEST, &json!({"error": e})),
    }
}
