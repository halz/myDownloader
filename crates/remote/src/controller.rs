//! The controller side: pairs with hosts, keeps sessions, runs requests on
//! hosts and keeps `add_links_text` for a host that cannot be reached.

use crate::host::new_request_id;
use crate::identity::Identity;
use crate::net::bindable;
use crate::store::{ControllerStore, HostRecord, PendingRecord};
use crate::util::{now, rand_bytes};
use crate::wire::{self, App, Hello1, Hello2, PairReply, PairRequest, Session};
use crate::{clean_name, DeviceKind, Notifier, RemoteHost, Tuning, ADD_LINKS_CMD, MSG_NOT_ALLOWED};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{client_async_with_config, WebSocketStream};

const UNREACHABLE: &str = "This PC could not be reached";
const LOST: &str = "The connection to this PC was lost";
const REMOVED: &str = "This PC no longer accepts this device (it may have been removed there)";

type Ws = WebSocketStream<TcpStream>;
type Pending = Arc<Mutex<HashMap<u32, oneshot::Sender<Result<Value, ReqErr>>>>>;

#[derive(Debug)]
enum ReqErr {
    /// The host answered with an error.
    Remote(String),
    /// No answer: the connection ended or timed out.
    Lost(String),
}

#[derive(Clone)]
pub struct Controller {
    inner: Arc<Inner>,
}

struct Inner {
    identity: Arc<Identity>,
    store: Arc<dyn ControllerStore>,
    notify: Arc<dyn Notifier>,
    tuning: Tuning,
    name: Mutex<String>,
    kind: DeviceKind,
    enabled: AtomicBool,
    links: Mutex<HashMap<String, Arc<Link>>>,
    wake: Notify,
    delivery: Mutex<Option<JoinHandle<()>>>,
    /// The host this device's screens operate (`remote_attach`).
    attached: Mutex<Option<String>>,
    /// Why kept links of a host could not be delivered or were dropped.
    pending_error: Mutex<HashMap<String, String>>,
    /// Failed deliveries of kept requests: (host, request id) -> state.
    retries: Mutex<HashMap<(String, String), Retry>>,
}

struct Retry {
    failures: u32,
    next_at: Instant,
}

struct Link {
    host_id: String,
    connect_lock: tokio::sync::Mutex<()>,
    conn: Mutex<Option<Arc<Conn>>>,
    last_ok: Mutex<Option<Instant>>,
    last_invoke: Mutex<Instant>,
    maintainer: Mutex<Option<JoinHandle<()>>>,
}

struct Conn {
    out: mpsc::Sender<Out>,
    pending: Pending,
    next_id: AtomicU32,
    closed: watch::Sender<bool>,
    task: Mutex<Option<JoinHandle<()>>>,
    /// When anything last arrived on this connection.
    last_rx: Mutex<Instant>,
    pong_seq: AtomicU64,
    pong_notify: Notify,
}

enum Out {
    App(App),
}

impl Conn {
    fn alive(&self) -> bool {
        !*self.closed.borrow()
    }

    async fn request(&self, cmd: &str, args: Value, timeout: Duration) -> Result<Value, ReqErr> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let app = App::Req {
            id,
            cmd: cmd.to_string(),
            args,
        };
        if self.out.send(Out::App(app)).await.is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(ReqErr::Lost(LOST.into()));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err(ReqErr::Lost(LOST.into())),
            Err(_) => {
                // Only this request fails; whether the connection is dead is for
                // the liveness check to say (it fails the others if it is).
                self.pending.lock().unwrap().remove(&id);
                Err(ReqErr::Lost("The PC did not answer in time".into()))
            }
        }
    }

    /// Is the PC still there? A session ping answered within `limit`.
    async fn ping(&self, limit: Duration) -> bool {
        let before = self.pong_seq.load(Ordering::SeqCst);
        let waiting = self.pong_notify.notified();
        tokio::pin!(waiting);
        waiting.as_mut().enable();
        if self.out.send(Out::App(App::Ping)).await.is_err() {
            return false;
        }
        let r = tokio::time::timeout(limit, async {
            while self.pong_seq.load(Ordering::SeqCst) == before {
                waiting.as_mut().await;
                if !self.alive() {
                    return false;
                }
                if self.pong_seq.load(Ordering::SeqCst) == before {
                    waiting.set(self.pong_notify.notified());
                    waiting.as_mut().enable();
                }
            }
            true
        })
        .await;
        r.unwrap_or(false)
    }

    fn close(&self) {
        self.closed.send_replace(true);
        if let Some(t) = self.task.lock().unwrap().take() {
            t.abort();
        }
        fail_all(&self.pending);
    }
}

fn fail_all(p: &Pending) {
    let all: Vec<_> = p.lock().unwrap().drain().collect();
    for (_, tx) in all {
        let _ = tx.send(Err(ReqErr::Lost(LOST.into())));
    }
}

impl Link {
    fn live(&self) -> Option<Arc<Conn>> {
        self.conn
            .lock()
            .unwrap()
            .as_ref()
            .filter(|c| c.alive())
            .cloned()
    }
}

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(wire::MAX_WS_MESSAGE))
        .max_frame_size(Some(wire::MAX_WS_MESSAGE))
}

fn url_host(ip: &IpAddr) -> String {
    match ip {
        IpAddr::V4(v) => v.to_string(),
        IpAddr::V6(v) => format!("[{v}]"),
    }
}

fn is_long(cmd: &str) -> bool {
    matches!(cmd, "check_links" | ADD_LINKS_CMD | "add_package")
}

/// Opens a WebSocket to `addr:port` with the bearer token.
async fn open_socket(addr: &IpAddr, port: u16, token: &str, t: &Tuning) -> Result<Ws, String> {
    let sock = tokio::time::timeout(
        t.connect_timeout,
        TcpStream::connect(std::net::SocketAddr::new(*addr, port)),
    )
    .await
    .map_err(|_| UNREACHABLE.to_string())?
    .map_err(|_| UNREACHABLE.to_string())?;
    let mut req = format!("ws://{}:{port}/v1/ws", url_host(addr))
        .into_client_request()
        .map_err(|_| UNREACHABLE.to_string())?;
    req.headers_mut().insert(
        AUTHORIZATION,
        format!("Bearer {token}")
            .parse()
            .map_err(|_| "Invalid token".to_string())?,
    );
    match tokio::time::timeout(
        t.handshake_timeout,
        client_async_with_config(req, sock, Some(ws_config())),
    )
    .await
    {
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(WsError::Http(r))) if r.status().as_u16() == 401 => Err(REMOVED.to_string()),
        _ => Err(UNREACHABLE.to_string()),
    }
}

async fn next_binary(ws: &mut Ws, timeout: Duration) -> Option<Vec<u8>> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let m = tokio::time::timeout_at(deadline, ws.next())
            .await
            .ok()??
            .ok()?;
        match m {
            Message::Binary(b) => return Some(b.to_vec()),
            Message::Ping(_) | Message::Pong(_) => continue,
            _ => return None,
        }
    }
}

impl Controller {
    pub fn new(
        identity: Arc<Identity>,
        store: Arc<dyn ControllerStore>,
        notify: Arc<dyn Notifier>,
        tuning: Tuning,
        device_name: String,
        kind: DeviceKind,
    ) -> Controller {
        Controller {
            inner: Arc::new(Inner {
                identity,
                store,
                notify,
                tuning,
                name: Mutex::new(device_name),
                kind,
                enabled: AtomicBool::new(false),
                links: Mutex::new(HashMap::new()),
                wake: Notify::new(),
                delivery: Mutex::new(None),
                attached: Mutex::new(None),
                pending_error: Mutex::new(HashMap::new()),
                retries: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn set_device_name(&self, name: &str) {
        *self.inner.name.lock().unwrap() = clean_name(name);
    }

    /// On: kept links are delivered. Off: every session is closed.
    pub async fn set_enabled(&self, on: bool) {
        let i = &self.inner;
        if i.enabled.swap(on, Ordering::SeqCst) == on {
            return;
        }
        if on {
            let inner = i.clone();
            let h = tokio::spawn(async move { delivery_loop(inner).await });
            *i.delivery.lock().unwrap() = Some(h);
            i.wake.notify_one();
        } else {
            if let Some(h) = i.delivery.lock().unwrap().take() {
                h.abort();
            }
            let links: Vec<_> = i.links.lock().unwrap().values().cloned().collect();
            for l in links {
                if let Some(m) = l.maintainer.lock().unwrap().take() {
                    m.abort();
                }
                if let Some(c) = l.conn.lock().unwrap().take() {
                    c.close();
                }
            }
            i.notify.emit("remote:hosts", Value::Null);
        }
    }

    // ------------------------------------------------------------ hosts

    pub fn list_hosts(&self) -> Result<Vec<RemoteHost>, String> {
        let i = &self.inner;
        i.store
            .hosts()?
            .into_iter()
            .map(|h| {
                let online = i
                    .links
                    .lock()
                    .unwrap()
                    .get(&h.id)
                    .is_some_and(|l| i.online(l));
                Ok(RemoteHost {
                    online,
                    pending_links: i.store.pending_count(&h.id)?,
                    pending_error: i.pending_error.lock().unwrap().get(&h.id).cloned(),
                    id: h.id,
                    name: h.name,
                    role: h.role,
                    last_seen_at: h.last_seen,
                })
            })
            .collect()
    }

    pub fn host(&self, id: &str) -> Result<Option<RemoteHost>, String> {
        Ok(self.list_hosts()?.into_iter().find(|h| h.id == id))
    }

    pub fn forget_host(&self, id: &str) -> Result<(), String> {
        let i = &self.inner;
        i.store.remove_host(id)?;
        i.identity.remove_access_token(id)?;
        i.pending_error.lock().unwrap().remove(id);
        i.retries.lock().unwrap().retain(|(h, _), _| h != id);
        {
            let mut a = i.attached.lock().unwrap();
            if a.as_deref() == Some(id) {
                *a = None;
            }
        }
        if let Some(l) = i.links.lock().unwrap().remove(id) {
            if let Some(m) = l.maintainer.lock().unwrap().take() {
                m.abort();
            }
            if let Some(c) = l.conn.lock().unwrap().take() {
                c.close();
            }
        }
        i.notify.emit("remote:hosts", Value::Null);
        Ok(())
    }

    // ---------------------------------------------------------- pairing

    pub async fn pair_with_host(&self, code: &str, name: &str) -> Result<RemoteHost, String> {
        let i = &self.inner;
        if !i.enabled.load(Ordering::SeqCst) {
            return Err("Remote control is off".into());
        }
        let name = clean_name(name);
        if name.is_empty() {
            return Err("Enter a name for this device".into());
        }
        let offer = crate::offer::parse(code, now(), &i.tuning)?;
        if offer.host_id == i.identity.device_id() {
            return Err("This is the code of this device itself".into());
        }
        let mut last = UNREACHABLE.to_string();
        for addr in &offer.addresses {
            match i.pair_once(&offer, addr, &name).await {
                Ok(host) => {
                    i.notify.emit("remote:hosts", Value::Null);
                    return Ok(host);
                }
                Err(PairErr::Final(e)) => return Err(e),
                Err(PairErr::Retry(e)) => last = e,
            }
        }
        Err(last)
    }

    // --------------------------------------------------------- requests

    /// Runs `cmd` on the host. `add_links_text` for a PC that cannot be
    /// reached is kept and answered with `{queued:0, skipped:0, deferred:true}`.
    pub async fn invoke(&self, host_id: &str, cmd: &str, args: Value) -> Result<Value, String> {
        let i = &self.inner;
        if !i.enabled.load(Ordering::SeqCst) {
            return Err("Remote control is off".into());
        }
        if crate::policy::REMOTE_DENIED.contains(&cmd) {
            return Err(MSG_NOT_ALLOWED.into());
        }
        let host = i.store.host(host_id)?.ok_or("This PC is not paired")?;
        if cmd == ADD_LINKS_CMD {
            return i.invoke_links(&host, args).await;
        }
        let conn = i.ensure_conn(&host).await?;
        let t = if is_long(cmd) {
            i.tuning.long_request_timeout
        } else {
            i.tuning.request_timeout
        };
        conn.request(cmd, args, t).await.map_err(|e| match e {
            ReqErr::Remote(s) | ReqErr::Lost(s) => s,
        })
    }

    /// Looks for a host now (a probe): connects if needed.
    pub async fn probe(&self, host_id: &str) -> bool {
        let Ok(Some(host)) = self.inner.store.host(host_id) else {
            return false;
        };
        self.inner.ensure_conn(&host).await.is_ok()
    }

    /// Which host this device's screens operate: its events are delivered
    /// as `remote:event`, those of other hosts are not. Detaches the previous
    /// one; `None` detaches all. A session is opened if needed; a host that
    /// cannot be reached now is tried again with backoff while it stays
    /// attached.
    pub async fn attach(&self, host_id: Option<&str>) -> Result<(), String> {
        let i = &self.inner;
        let host = match host_id {
            Some(id) => Some(i.store.host(id)?.ok_or("This PC is not paired")?),
            None => None,
        };
        let previous = std::mem::replace(
            &mut *i.attached.lock().unwrap(),
            host_id.map(str::to_string),
        );
        if let Some(prev) = previous.filter(|p| Some(p.as_str()) != host_id) {
            let link = i.links.lock().unwrap().get(&prev).cloned();
            if let Some(c) = link.and_then(|l| l.live()) {
                let _ = c.out.send(Out::App(App::Attach { on: false })).await;
            }
        }
        if let Some(h) = host {
            if !i.enabled.load(Ordering::SeqCst) {
                return Ok(());
            }
            let link = i.link(&h.id);
            *link.last_invoke.lock().unwrap() = Instant::now();
            i.ensure_maintainer(&link, &h);
            if let Ok(c) = i.ensure_conn(&h).await {
                let _ = c.out.send(Out::App(App::Attach { on: true })).await;
            }
        }
        Ok(())
    }

    /// Failed deliveries being waited out (a test hook).
    #[doc(hidden)]
    pub fn retries_waiting(&self) -> usize {
        self.inner.retries.lock().unwrap().len()
    }

    /// Clears what `RemoteHost.pending_error` says for a host.
    pub fn dismiss_pending_error(&self, host_id: &str) {
        self.inner.set_pending_error(host_id, None);
    }

    /// Wakes the delivery of kept links (also done when one is added).
    pub fn deliver_now(&self) {
        self.inner.wake.notify_one();
    }
}

enum PairErr {
    Retry(String),
    Final(String),
}

impl Inner {
    fn online(&self, l: &Link) -> bool {
        l.live().is_some()
            && l.last_ok
                .lock()
                .unwrap()
                .is_some_and(|t| t.elapsed() < self.tuning.online_window)
    }

    /// Sets or clears the error shown for a host's kept links; announces a change.
    fn set_pending_error(&self, host_id: &str, err: Option<String>) {
        let changed = {
            let mut m = self.pending_error.lock().unwrap();
            match err {
                Some(e) => m.insert(host_id.to_string(), e.clone()).as_ref() != Some(&e),
                None => m.remove(host_id).is_some(),
            }
        };
        if changed {
            self.notify.emit("remote:hosts", Value::Null);
        }
    }

    fn is_attached(&self, host_id: &str) -> bool {
        self.attached.lock().unwrap().as_deref() == Some(host_id)
    }

    fn link(&self, host_id: &str) -> Arc<Link> {
        self.links
            .lock()
            .unwrap()
            .entry(host_id.to_string())
            .or_insert_with(|| {
                Arc::new(Link {
                    host_id: host_id.to_string(),
                    connect_lock: tokio::sync::Mutex::new(()),
                    conn: Mutex::new(None),
                    last_ok: Mutex::new(None),
                    last_invoke: Mutex::new(Instant::now()),
                    maintainer: Mutex::new(None),
                })
            })
            .clone()
    }

    async fn pair_once(
        self: &Arc<Self>,
        offer: &crate::offer::ParsedOffer,
        addr: &IpAddr,
        name: &str,
    ) -> Result<RemoteHost, PairErr> {
        let t = &self.tuning;
        let mut ws = open_socket(addr, offer.port, &offer.token, t)
            .await
            .map_err(|e| {
                if e == REMOVED {
                    PairErr::Final("This pairing code has expired or was already used".into())
                } else {
                    PairErr::Retry(e)
                }
            })?;
        let bad = || PairErr::Final("Pairing failed. Check the code and try again.".to_string());
        let keys = self.identity.keys();
        let mut hs = wire::pair_initiator(keys, &offer.host_key, &offer.host_id, &offer.psk)
            .map_err(|_| bad())?;
        let req = PairRequest {
            name: name.to_string(),
            kind: self.kind,
            device_id: keys.device_id(),
            app: crate::APP_VERSION.to_string(),
        };
        let m1 = wire::hs_write(&mut hs, &serde_json::to_vec(&req).map_err(|_| bad())?)
            .map_err(|_| bad())?;
        ws.send(Message::Binary(wire::with_type(wire::T_PAIR1, &m1).into()))
            .await
            .map_err(|_| PairErr::Retry(UNREACHABLE.into()))?;
        let r = next_binary(&mut ws, t.handshake_timeout)
            .await
            .ok_or_else(bad)?;
        if r.first() != Some(&wire::T_PAIR2) {
            return Err(bad());
        }
        // A wrong PSK fails here.
        let payload = wire::hs_read(&mut hs, &r[1..]).map_err(|_| bad())?;
        let reply: PairReply = serde_json::from_slice(&payload).map_err(|_| bad())?;
        if !crate::identity::token_ok(&reply.access_token) {
            return Err(bad());
        }
        let mut st = hs.into_transport_mode().map_err(|_| bad())?;
        let mut buf = vec![0u8; 128];
        let n = st
            .write_message(br#"{"t":"confirm"}"#, &mut buf)
            .map_err(|_| bad())?;
        buf.truncate(n);
        ws.send(Message::Binary(wire::with_type(wire::T_PAIR1, &buf).into()))
            .await
            .map_err(|_| bad())?;
        let r = next_binary(&mut ws, t.handshake_timeout)
            .await
            .ok_or_else(bad)?;
        if r.first() != Some(&wire::T_PAIR2) {
            return Err(bad());
        }
        let mut out = vec![0u8; r.len()];
        let n = st.read_message(&r[1..], &mut out).map_err(|_| bad())?;
        let ok: Value = serde_json::from_slice(&out[..n]).map_err(|_| bad())?;
        if ok.get("t").and_then(|v| v.as_str()) != Some("ok") {
            return Err(bad());
        }
        let _ = ws.close(None).await;

        let mut addresses = self.valid_addresses(&reply.addresses);
        if addresses.is_empty() {
            addresses = offer.addresses.iter().map(|a| a.to_string()).collect();
        }
        let port = if reply.port >= 1024 {
            reply.port
        } else {
            offer.port
        };
        let host_name = {
            let n = clean_name(&reply.host_name);
            if n.is_empty() {
                offer.host_name.clone()
            } else {
                n
            }
        };
        self.identity
            .set_access_token(&offer.host_id, &reply.access_token)
            .map_err(|_| PairErr::Final("The access token could not be saved".into()))?;
        let rec = HostRecord {
            id: offer.host_id.clone(),
            name: host_name,
            public_key: offer.host_key,
            addresses,
            port,
            role: reply.role,
            last_seen: Some(now()),
        };
        // A host paired again starts from a fresh link.
        if let Some(l) = self.links.lock().unwrap().remove(&rec.id) {
            if let Some(c) = l.conn.lock().unwrap().take() {
                c.close();
            }
        }
        self.store
            .put_host(&rec)
            .map_err(|_| PairErr::Final("The host could not be saved".into()))?;
        Ok(RemoteHost {
            id: rec.id,
            name: rec.name,
            role: rec.role,
            online: false,
            last_seen_at: rec.last_seen,
            pending_links: 0,
            pending_error: None,
        })
    }

    fn valid_addresses(&self, list: &[String]) -> Vec<String> {
        list.iter()
            .take(8)
            .filter_map(|a| a.parse::<IpAddr>().ok())
            .filter(|ip| bindable(ip, &self.tuning))
            .map(|ip| ip.to_string())
            .collect()
    }

    async fn invoke_links(
        self: &Arc<Self>,
        host: &HostRecord,
        mut args: Value,
    ) -> Result<Value, String> {
        let Some(o) = args.as_object_mut() else {
            return Err("Invalid arguments for add_links_text".into());
        };
        if !o.get("text").is_some_and(|t| t.is_string()) {
            return Err("Invalid arguments for add_links_text".into());
        }
        o.remove("requestId");
        let rid = new_request_id();
        let mut send = args.clone();
        send["requestId"] = Value::String(rid.clone());
        match self.ensure_conn(host).await {
            Ok(conn) => match conn
                .request(ADD_LINKS_CMD, send, self.tuning.long_request_timeout)
                .await
            {
                Ok(v) => return Ok(v),
                Err(ReqErr::Remote(e)) => return Err(e),
                Err(ReqErr::Lost(_)) => (),
            },
            Err(e) if e == REMOVED => return Err(e),
            Err(_) => (),
        }
        self.store.add_pending(&PendingRecord {
            host_id: host.id.clone(),
            request_id: rid,
            args,
            made_at: now(),
        })?;
        self.notify.emit("remote:hosts", Value::Null);
        self.wake.notify_one();
        Ok(json!({ "queued": 0, "skipped": 0, "deferred": true }))
    }

    /// A live session to the host, made if needed: stored addresses in
    /// order, a 5 s connect timeout each.
    async fn ensure_conn(self: &Arc<Self>, host: &HostRecord) -> Result<Arc<Conn>, String> {
        let link = self.link(&host.id);
        *link.last_invoke.lock().unwrap() = Instant::now();
        if let Some(c) = link.live() {
            let quiet = c.last_rx.lock().unwrap().elapsed() > self.tuning.stale_after;
            // Nothing heard for a while: is the PC still there? If not, a
            // new connection is made (once) instead of a request into the void.
            if !quiet || c.ping(self.tuning.stale_ping_timeout).await {
                self.ensure_maintainer(&link, host);
                return Ok(c);
            }
            c.close();
        }
        let _g = link.connect_lock.lock().await;
        if let Some(c) = link.live() {
            return Ok(c);
        }
        let token = self
            .identity
            .access_token(&host.id)
            .ok_or("This PC is not paired")?;
        let mut last = UNREACHABLE.to_string();
        let mut cur = host.clone();
        if let Ok(Some(fresh)) = self.store.host(&host.id) {
            cur = fresh;
        }
        for a in cur.addresses.clone() {
            let Ok(ip) = a.parse::<IpAddr>() else {
                continue;
            };
            match self.connect_once(&cur, &ip, &token, &link).await {
                Ok(c) => {
                    self.notify.emit("remote:hosts", Value::Null);
                    self.ensure_maintainer(&link, &cur);
                    return Ok(c);
                }
                Err(e) => {
                    let removed = e == REMOVED;
                    last = e;
                    if removed {
                        break;
                    }
                }
            }
        }
        Err(last)
    }

    async fn connect_once(
        self: &Arc<Self>,
        host: &HostRecord,
        ip: &IpAddr,
        token: &str,
        link: &Arc<Link>,
    ) -> Result<Arc<Conn>, String> {
        let t = &self.tuning;
        let mut ws = open_socket(ip, host.port, token, t).await?;
        let keys = self.identity.keys();
        let mut hs = wire::kk_initiator(keys, &host.public_key, &host.id)?;
        let hello = Hello1 {
            name: self.name.lock().unwrap().clone(),
            kind: self.kind,
            app: crate::APP_VERSION.to_string(),
        };
        let m1 = wire::hs_write(
            &mut hs,
            &serde_json::to_vec(&hello).map_err(|_| UNREACHABLE)?,
        )
        .map_err(|_| UNREACHABLE.to_string())?;
        ws.send(Message::Binary(wire::with_type(wire::T_HS1, &m1).into()))
            .await
            .map_err(|_| UNREACHABLE.to_string())?;
        let r = next_binary(&mut ws, t.handshake_timeout)
            .await
            .ok_or(UNREACHABLE)?;
        if r.first() != Some(&wire::T_HS2) {
            return Err(UNREACHABLE.into());
        }
        let payload = wire::hs_read(&mut hs, &r[1..]).map_err(|_| UNREACHABLE.to_string())?;
        let h2: Hello2 = serde_json::from_slice(&payload).map_err(|_| UNREACHABLE.to_string())?;
        let session = Session::new(
            hs.into_transport_mode()
                .map_err(|_| UNREACHABLE.to_string())?,
        );

        // What the host says about itself: current addresses, role, name.
        let mut rec = host.clone();
        let addrs = self.valid_addresses(&h2.addresses);
        if !addrs.is_empty() {
            rec.addresses = addrs;
        }
        if h2.port >= 1024 {
            rec.port = h2.port;
        }
        rec.role = h2.role;
        let n = clean_name(&h2.name);
        if !n.is_empty() {
            rec.name = n;
        }
        rec.last_seen = Some(now());
        let _ = self.store.update_host(&rec);

        let (out_tx, out_rx) = mpsc::channel::<Out>(64);
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let (closed_tx, _) = watch::channel(false);
        let conn = Arc::new(Conn {
            out: out_tx,
            pending: pending.clone(),
            next_id: AtomicU32::new(1),
            closed: closed_tx,
            task: Mutex::new(None),
            last_rx: Mutex::new(Instant::now()),
            pong_seq: AtomicU64::new(0),
            pong_notify: Notify::new(),
        });
        *link.last_ok.lock().unwrap() = Some(Instant::now());
        *link.conn.lock().unwrap() = Some(conn.clone());
        let task = tokio::spawn(conn_task(
            self.clone(),
            ws,
            session,
            link.clone(),
            conn.clone(),
            out_rx,
        ));
        *conn.task.lock().unwrap() = Some(task);
        Ok(conn)
    }

    /// While a screen operates a host (it is attached), the connection is
    /// kept up, with backoff 1 s → 60 s and jitter.
    fn ensure_maintainer(self: &Arc<Self>, link: &Arc<Link>, host: &HostRecord) {
        if !self.is_attached(&host.id) {
            return;
        }
        let mut m = link.maintainer.lock().unwrap();
        if m.as_ref().is_some_and(|h| !h.is_finished()) {
            return;
        }
        let (inner, link2, id) = (self.clone(), link.clone(), host.id.clone());
        *m = Some(tokio::spawn(async move {
            let mut backoff = inner.tuning.backoff_min;
            loop {
                if !inner.enabled.load(Ordering::SeqCst) || !inner.is_attached(&id) {
                    return;
                }
                let live = link2.live();
                match live {
                    Some(c) => {
                        backoff = inner.tuning.backoff_min;
                        let mut rx = c.closed.subscribe();
                        while !*rx.borrow() {
                            if rx.changed().await.is_err() {
                                break;
                            }
                        }
                    }
                    None => {
                        let Ok(Some(h)) = inner.store.host(&id) else {
                            return;
                        };
                        if inner.ensure_conn_for_maintainer(&h).await.is_err() {
                            let jitter =
                                rand_bytes::<1>()[0] as u64 * backoff.as_millis() as u64 / 1024;
                            tokio::time::sleep(backoff + Duration::from_millis(jitter)).await;
                            backoff = (backoff * 2).min(inner.tuning.backoff_max);
                        }
                    }
                }
            }
        }));
    }

    async fn ensure_conn_for_maintainer(self: &Arc<Self>, host: &HostRecord) -> Result<(), String> {
        // Not through `ensure_conn`: that would refresh `last_invoke`.
        let link = self.link(&host.id);
        let _g = link.connect_lock.lock().await;
        if link.live().is_some() {
            return Ok(());
        }
        let token = self
            .identity
            .access_token(&host.id)
            .ok_or("This PC is not paired")?;
        let mut last = UNREACHABLE.to_string();
        for a in host.addresses.clone() {
            let Ok(ip) = a.parse::<IpAddr>() else {
                continue;
            };
            match self.connect_once(host, &ip, &token, &link).await {
                Ok(_) => {
                    self.notify.emit("remote:hosts", Value::Null);
                    return Ok(());
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

async fn send_app(
    sink: &mut SplitSink<Ws, Message>,
    s: &mut Session,
    app: &App,
    limit: Duration,
) -> bool {
    let Ok(parts) = s.seal(&app.to_bytes()) else {
        return false;
    };
    for p in parts {
        if !matches!(
            tokio::time::timeout(limit, sink.send(Message::Binary(p.into()))).await,
            Ok(Ok(()))
        ) {
            return false;
        }
    }
    true
}

async fn conn_task(
    inner: Arc<Inner>,
    ws: Ws,
    mut session: Session,
    link: Arc<Link>,
    conn: Arc<Conn>,
    mut out_rx: mpsc::Receiver<Out>,
) {
    let (mut sink, mut stream) = ws.split();
    let limit = inner.tuning.send_timeout;
    if inner.is_attached(&link.host_id)
        && !send_app(&mut sink, &mut session, &App::Attach { on: true }, limit).await
    {
        conn.close();
        return;
    }
    let mut ping = tokio::time::interval(inner.tuning.ping_interval);
    ping.tick().await;
    let mut idle =
        tokio::time::interval(Duration::from_millis(500).min(inner.tuning.ping_interval));
    // When a session ping was sent and not yet answered.
    let mut ping_sent: Option<(Instant, Duration)> = None;
    loop {
        tokio::select! {
            msg = stream.next() => {
                let Some(Ok(Message::Binary(b))) = msg else {
                    if let Some(Ok(Message::Ping(_) | Message::Pong(_))) = msg {
                        *conn.last_rx.lock().unwrap() = Instant::now();
                        continue;
                    }
                    break;
                };
                *conn.last_rx.lock().unwrap() = Instant::now();
                *link.last_ok.lock().unwrap() = Some(Instant::now());
                match b.split_first() {
                    Some((&wire::T_DATA, body)) => {
                        let plain = match session.open(body) {
                            Ok(Some(p)) => p,
                            Ok(None) => continue,
                            Err(_) => break,
                        };
                        match App::from_bytes(&plain) {
                            Some(App::Res { id, ok, result, error }) => {
                                if let Some(tx) = conn.pending.lock().unwrap().remove(&id) {
                                    let _ = tx.send(if ok {
                                        Ok(result.unwrap_or(Value::Null))
                                    } else {
                                        Err(ReqErr::Remote(error.unwrap_or_else(|| "The PC refused the request".into())))
                                    });
                                }
                            }
                            Some(App::Evt { name, payload }) => {
                                // Only the host the screens operate.
                                if inner.is_attached(&link.host_id)
                                    && !name.starts_with("remote:")
                                    && !name.starts_with("share:")
                                    && name != "clipboard:links"
                                {
                                    inner.notify.emit("remote:event", json!({ "hostId": link.host_id, "name": name, "payload": payload }));
                                }
                            }
                            Some(App::Ping) => {
                                if !send_app(&mut sink, &mut session, &App::Pong, limit).await { break }
                            }
                            Some(App::Pong) => {
                                ping_sent = None;
                                conn.pong_seq.fetch_add(1, Ordering::SeqCst);
                                conn.pong_notify.notify_waiters();
                            }
                            Some(_) => {}
                            None => break,
                        }
                    }
                    // The host dropped the session (revoked, role changed).
                    Some((&wire::T_CLOSED, _)) => break,
                    _ => break,
                }
            }
            out = out_rx.recv() => {
                match out {
                    Some(Out::App(app)) => {
                        if matches!(app, App::Ping) && ping_sent.is_none() {
                            ping_sent = Some((Instant::now(), inner.tuning.pong_deadline));
                        }
                        if !send_app(&mut sink, &mut session, &app, limit).await { break }
                    }
                    None => break,
                }
            }
            _ = ping.tick() => {
                if inner.is_attached(&link.host_id) {
                    if ping_sent.is_none() {
                        ping_sent = Some((Instant::now(), inner.tuning.pong_deadline));
                    }
                    if !send_app(&mut sink, &mut session, &App::Ping, limit).await { break }
                }
            }
            _ = idle.tick() => {
                // No pong in time: the connection is dead, whatever TCP says.
                if ping_sent.is_some_and(|(t, limit)| t.elapsed() > limit) { break }
                // A request is waiting and nothing has come for a while: is
                // the PC still there? No pong in time fails the waiting
                // requests (`add_links_text` is kept and sent again, safe
                // through its request id) and drops the connection.
                if ping_sent.is_none()
                    && !conn.pending.lock().unwrap().is_empty()
                    && conn.last_rx.lock().unwrap().elapsed() >= inner.tuning.busy_ping_after
                {
                    ping_sent = Some((Instant::now(), inner.tuning.busy_pong_deadline));
                    if !send_app(&mut sink, &mut session, &App::Ping, limit).await { break }
                }
                if !inner.is_attached(&link.host_id)
                    && link.last_invoke.lock().unwrap().elapsed() > inner.tuning.idle_timeout { break }
            }
        }
    }
    conn.closed.send_replace(true);
    fail_all(&conn.pending);
    let _ = sink.close().await;
    inner.notify.emit("remote:hosts", Value::Null);
}

/// Sends kept requests when their host can be reached; drops those older
/// than 7 days.
async fn delivery_loop(inner: Arc<Inner>) {
    loop {
        if inner.enabled.load(Ordering::SeqCst) {
            deliver_pass(&inner).await;
        }
        tokio::select! {
            _ = tokio::time::sleep(inner.tuning.pending_interval) => {}
            _ = inner.wake.notified() => {}
        }
    }
}

async fn deliver_pass(inner: &Arc<Inner>) {
    let Ok(hosts) = inner.store.hosts() else {
        return;
    };
    for host in hosts {
        let Ok(list) = inner.store.pending(&host.id) else {
            continue;
        };
        if list.is_empty() {
            continue;
        }
        let mut changed = false;
        // What was dropped in this pass (the user is told) and whether
        // anything was delivered.
        let mut dropped: Vec<String> = vec![];
        let mut delivered = false;
        // Expired: dropped, and the user is told.
        let mut expired = 0usize;
        let mut live: Vec<PendingRecord> = vec![];
        for p in list {
            if now() - p.made_at > inner.tuning.pending_max_age {
                let _ = inner.store.remove_pending(&host.id, &p.request_id);
                inner
                    .retries
                    .lock()
                    .unwrap()
                    .remove(&(host.id.clone(), p.request_id.clone()));
                let links = p
                    .args
                    .get("text")
                    .and_then(|t| t.as_str())
                    .map(|t| t.matches("://").count())
                    .unwrap_or(0);
                expired += links.max(1);
                changed = true;
            } else {
                live.push(p);
            }
        }
        if expired > 0 {
            dropped.push(if expired == 1 {
                "1 link could not be delivered within 7 days and was dropped".to_string()
            } else {
                format!("{expired} links could not be delivered within 7 days and were dropped")
            });
        }
        // Those whose retry time has come.
        let due: Vec<PendingRecord> = live
            .into_iter()
            .filter(|p| {
                inner
                    .retries
                    .lock()
                    .unwrap()
                    .get(&(host.id.clone(), p.request_id.clone()))
                    .is_none_or(|r| r.next_at <= Instant::now())
            })
            .collect();
        if !due.is_empty() {
            match inner.ensure_conn(&host).await {
                Ok(conn) => {
                    for p in due {
                        let key = (host.id.clone(), p.request_id.clone());
                        let mut args = p.args.clone();
                        args["requestId"] = Value::String(p.request_id.clone());
                        match conn
                            .request(ADD_LINKS_CMD, args, inner.tuning.long_request_timeout)
                            .await
                        {
                            Ok(_) => {
                                let _ = inner.store.remove_pending(&host.id, &p.request_id);
                                inner.retries.lock().unwrap().remove(&key);
                                delivered = true;
                                changed = true;
                            }
                            // The PC answered with an error: kept, tried
                            // again later (1 min, doubling, at most 1 h),
                            // dropped after the fifth failure.
                            Err(ReqErr::Remote(e)) => {
                                let failures = {
                                    let mut m = inner.retries.lock().unwrap();
                                    let r = m.entry(key.clone()).or_insert(Retry {
                                        failures: 0,
                                        next_at: Instant::now(),
                                    });
                                    r.failures += 1;
                                    let wait = inner
                                        .tuning
                                        .retry_base
                                        .saturating_mul(1u32 << (r.failures - 1).min(20))
                                        .min(inner.tuning.retry_max);
                                    r.next_at = Instant::now() + wait;
                                    r.failures
                                };
                                if failures >= inner.tuning.max_failed_deliveries {
                                    let _ = inner.store.remove_pending(&host.id, &p.request_id);
                                    inner.retries.lock().unwrap().remove(&key);
                                    dropped.push(e);
                                    changed = true;
                                }
                            }
                            // No answer: sent again later with the same id.
                            Err(ReqErr::Lost(_)) => break,
                        }
                    }
                }
                // The PC no longer accepts this device: nothing kept for it
                // can ever be delivered.
                Err(e) if e == REMOVED => {
                    for p in &due {
                        let _ = inner.store.remove_pending(&host.id, &p.request_id);
                        inner
                            .retries
                            .lock()
                            .unwrap()
                            .remove(&(host.id.clone(), p.request_id.clone()));
                    }
                    dropped.push(REMOVED.to_string());
                    changed = true;
                }
                Err(_) => {}
            }
        }
        // What was dropped is told after what was delivered, so a delivery
        // in the same pass does not wipe the reason; with nothing dropped, a
        // delivery clears the error.
        if !dropped.is_empty() {
            inner.set_pending_error(&host.id, Some(dropped.join("; ")));
        } else if delivered {
            inner.set_pending_error(&host.id, None);
        }
        if changed {
            inner.notify.emit("remote:hosts", Value::Null);
        }
    }
}
