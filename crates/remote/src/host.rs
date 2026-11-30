//! The host side: listens on the tailnet addresses, pairs controllers and
//! serves their sessions. See `docs/remote-protocol.md`.
//!
//! Nothing here logs tokens, keys, offers or message contents; frames that
//! fail any check close the socket without an answer.

use crate::identity::{new_token, Identity};
use crate::keys::device_id;
use crate::net::{bindable, select_bind_addresses, AddressSource, Os};
use crate::offer::Offer;
use crate::store::{DeviceRecord, HostStore};
use crate::util::{b64, ct_eq, hex, now, rand_bytes, sha256};
use crate::wire::{self, App, Hello1, Hello2, PairReply, PairRequest, Session};
use crate::{
    clean_name, policy, Caller, Dispatcher, ListenState, Notifier, PairedDevice, PairingOffer,
    RemoteStatus, Role, Tuning, ADD_LINKS_CMD,
};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, mpsc, watch, Notify};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{accept_hdr_async_with_config, WebSocketStream};
use zeroize::Zeroize;

const MAX_SOCKETS_PER_TOKEN: usize = 4;
/// Sockets that have not finished the HTTP upgrade, in all and per address.
const MAX_PRE_UPGRADE: usize = 32;
const MAX_PRE_UPGRADE_PER_IP: usize = 8;
const MAX_SOCKETS: usize = 64;
const MAX_IN_FLIGHT: usize = 32;
const MAX_PAIR_FAILURES: u32 = 5;
const PAIR_STEP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Host {
    inner: Arc<Inner>,
}

struct Inner {
    identity: Arc<Identity>,
    store: Arc<dyn HostStore>,
    dispatcher: Arc<dyn Dispatcher>,
    notify: Arc<dyn Notifier>,
    tuning: Tuning,
    addrs: Arc<dyn AddressSource>,
    device_name: Mutex<String>,
    st: Mutex<State>,
    events: broadcast::Sender<(String, Value)>,
    wake: Notify,
}

struct State {
    /// The configured port while remote control is on (0: pick one, tests).
    port: Option<u16>,
    actual_port: u16,
    status: RemoteStatus,
    supervisor: Option<JoinHandle<()>>,
    listeners: HashMap<IpAddr, JoinHandle<()>>,
    offer: Option<OpenOffer>,
    offer_seq: u64,
    conns: HashMap<u64, ConnEntry>,
    next_conn: u64,
    total_sockets: usize,
    /// Connections that have not finished the upgrade, by age.
    pre: BTreeMap<u64, PreEntry>,
    pre_seq: u64,
    /// Per controller: serializes its requests that carry a request id.
    dedupe: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
}

struct OpenOffer {
    id: u64,
    token_hash: [u8; 32],
    psk: [u8; 32],
    role: Role,
    exp: i64,
    failures: u32,
}

impl Drop for OpenOffer {
    fn drop(&mut self) {
        self.psk.zeroize();
        self.token_hash.zeroize();
    }
}

struct ConnEntry {
    device: Option<String>,
    /// SHA-256 of the token this socket was opened with.
    token: [u8; 32],
    ctl: mpsc::UnboundedSender<Ctl>,
    /// Set when the socket must go now, also while a send is blocked.
    kill: watch::Sender<bool>,
    session: Arc<AtomicBool>,
}

enum Ctl {
    /// Send `0x07` and close (revocation).
    Revoke,
    /// Send `0x07` and drop the session (role change).
    DropSession,
    /// Close: a newer socket of the same token took its place.
    Evict,
}

enum Auth {
    Device { id: String, hash: [u8; 32] },
    Pairing { offer_id: u64, hash: [u8; 32] },
}

impl Auth {
    fn hash(&self) -> [u8; 32] {
        match self {
            Auth::Device { hash, .. } | Auth::Pairing { hash, .. } => *hash,
        }
    }
}

/// Counts a socket against the overall cap.
struct Slot {
    inner: Arc<Inner>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut st = self.inner.st.lock().unwrap();
        st.total_sockets = st.total_sockets.saturating_sub(1);
    }
}

struct PreEntry {
    ip: IpAddr,
    /// Wakes the connection's task: it was evicted.
    evict: Arc<Notify>,
}

/// A connection that has not finished the upgrade.
struct PreSlot {
    inner: Arc<Inner>,
    id: u64,
    evict: Arc<Notify>,
}

impl Drop for PreSlot {
    fn drop(&mut self) {
        self.inner.st.lock().unwrap().pre.remove(&self.id);
    }
}

fn off_status(port: u16) -> RemoteStatus {
    RemoteStatus {
        state: ListenState::Off,
        error: None,
        addresses: vec![],
        port,
    }
}

impl Host {
    pub fn new(
        identity: Arc<Identity>,
        store: Arc<dyn HostStore>,
        dispatcher: Arc<dyn Dispatcher>,
        notify: Arc<dyn Notifier>,
        tuning: Tuning,
        addrs: Arc<dyn AddressSource>,
        device_name: String,
    ) -> Host {
        let (events, _) = broadcast::channel(256);
        Host {
            inner: Arc::new(Inner {
                identity,
                store,
                dispatcher,
                notify,
                tuning,
                addrs,
                device_name: Mutex::new(device_name),
                st: Mutex::new(State {
                    port: None,
                    actual_port: 0,
                    status: off_status(0),
                    supervisor: None,
                    listeners: HashMap::new(),
                    offer: None,
                    offer_seq: 0,
                    conns: HashMap::new(),
                    next_conn: 1,
                    total_sockets: 0,
                    pre: BTreeMap::new(),
                    pre_seq: 0,
                    dedupe: HashMap::new(),
                }),
                events,
                wake: Notify::new(),
            }),
        }
    }

    pub fn set_device_name(&self, name: &str) {
        *self.inner.device_name.lock().unwrap() = clean_name(name);
    }

    /// Turns listening on (`Some(port)`) or off. Turning off closes every
    /// socket and ends the open offer.
    pub async fn configure(&self, port: Option<u16>) {
        let i = &self.inner;
        let (old_sup, old_listeners): (_, Vec<JoinHandle<()>>) = {
            let mut st = i.st.lock().unwrap();
            if st.port == port && st.supervisor.is_some() == port.is_some() {
                return;
            }
            st.port = port;
            st.actual_port = 0;
            let sup = st.supervisor.take();
            let ls: Vec<_> = st.listeners.drain().map(|(_, h)| h).collect();
            st.offer = None;
            // Every socket goes, also one whose send is blocked.
            for c in st.conns.values() {
                c.kill.send_replace(true);
                let _ = c.ctl.send(Ctl::Revoke);
            }
            (sup, ls)
        };
        if let Some(h) = old_sup {
            h.abort();
        }
        for h in old_listeners {
            h.abort();
        }
        match port {
            None => i.set_status(off_status(0)),
            Some(p) => {
                i.set_status(RemoteStatus {
                    state: ListenState::NoTailnet,
                    error: None,
                    addresses: vec![],
                    port: p,
                });
                let inner = i.clone();
                let h = tokio::spawn(async move { supervise(inner, p).await });
                i.st.lock().unwrap().supervisor = Some(h);
            }
        }
    }

    pub fn status(&self) -> RemoteStatus {
        self.inner.st.lock().unwrap().status.clone()
    }

    /// The port actually listened on (for port 0 in tests).
    pub fn port(&self) -> u16 {
        self.inner.st.lock().unwrap().status.port
    }

    pub async fn shutdown(&self) {
        self.configure(None).await;
    }

    // ---------------------------------------------------------- pairing

    pub fn start_pairing(&self, role: Role) -> Result<PairingOffer, String> {
        let i = &self.inner;
        let mut st = i.st.lock().unwrap();
        if st.port.is_none() {
            return Err("Remote control is off".into());
        }
        if st.status.state != ListenState::Listening || st.status.addresses.is_empty() {
            return Err(
                "This PC is not listening on a tailnet address (is Tailscale running?)".into(),
            );
        }
        let token = new_token();
        let psk = rand_bytes::<32>();
        let exp = now() + i.tuning.pairing_ttl.as_secs() as i64;
        let keys = i.identity.keys();
        let offer = Offer {
            v: 1,
            host: keys.device_id(),
            host_key: b64(keys.public()),
            host_name: i.device_name.lock().unwrap().clone(),
            addresses: st.status.addresses.clone(),
            port: st.status.port,
            token: token.clone(),
            psk: b64(&psk),
            role,
            exp,
        };
        st.offer_seq += 1;
        let id = st.offer_seq;
        st.offer = Some(OpenOffer {
            id,
            token_hash: sha256(token.as_bytes()),
            psk,
            role,
            exp,
            failures: 0,
        });
        Ok(PairingOffer {
            code: offer.encode(),
            role,
            expires_at: exp,
        })
    }

    pub fn cancel_pairing(&self) {
        self.inner.st.lock().unwrap().offer = None;
    }

    /// Is an offer open (not used, expired, cancelled or failed out)?
    pub fn pairing_open(&self) -> bool {
        let st = self.inner.st.lock().unwrap();
        st.offer.as_ref().is_some_and(|o| o.exp > now())
    }

    // ---------------------------------------------------------- devices

    pub fn list_devices(&self) -> Result<Vec<PairedDevice>, String> {
        let connected = self.inner.connected();
        Ok(self
            .inner
            .store
            .devices()?
            .into_iter()
            .map(|d| to_dto(&d, connected.contains(&d.id)))
            .collect())
    }

    pub fn update_device(&self, id: &str, name: &str, role: Role) -> Result<PairedDevice, String> {
        let name = clean_name(name);
        if name.is_empty() {
            return Err("The name must not be empty".into());
        }
        let i = &self.inner;
        let before = i.store.device(id)?.ok_or("This device is not paired")?;
        let d = i
            .store
            .update_device(id, &name, role)?
            .ok_or("This device is not paired")?;
        if before.role != role {
            i.ctl_device(id, || Ctl::DropSession);
        }
        i.notify.emit("remote:devices", Value::Null);
        let connected = i.connected().contains(id);
        Ok(to_dto(&d, connected))
    }

    pub fn revoke_device(&self, id: &str) -> Result<(), String> {
        let i = &self.inner;
        if !i.store.remove_device(id)? {
            return Err("This device is not paired".into());
        }
        i.ctl_device(id, || Ctl::Revoke);
        i.st.lock().unwrap().dedupe.remove(id);
        i.notify.emit("remote:devices", Value::Null);
        Ok(())
    }

    // ----------------------------------------------------------- events

    /// Offers one event of this PC to the attached sessions. `remote:*`,
    /// `share:*` and `clipboard:links` (this PC's clipboard) are never
    /// forwarded.
    pub fn publish_event(&self, name: &str, payload: &Value) {
        if name.starts_with("remote:") || name.starts_with("share:") || name == "clipboard:links" {
            return;
        }
        let _ = self.inner.events.send((name.to_string(), payload.clone()));
    }

    /// Number of open sockets (tests).
    pub fn socket_count(&self) -> usize {
        self.inner.st.lock().unwrap().total_sockets
    }
}

fn to_dto(d: &DeviceRecord, connected: bool) -> PairedDevice {
    PairedDevice {
        id: d.id.clone(),
        name: d.name.clone(),
        kind: d.kind,
        role: d.role,
        paired_at: d.paired_at,
        last_seen_at: d.last_seen,
        connected,
    }
}

impl Inner {
    fn set_status(&self, s: RemoteStatus) {
        {
            let mut st = self.st.lock().unwrap();
            if st.status == s {
                return;
            }
            st.status = s.clone();
        }
        self.notify.emit(
            "remote:status",
            serde_json::to_value(&s).unwrap_or(Value::Null),
        );
    }

    fn connected(&self) -> HashSet<String> {
        let st = self.st.lock().unwrap();
        st.conns
            .values()
            .filter(|c| c.session.load(Ordering::SeqCst))
            .filter_map(|c| c.device.clone())
            .collect()
    }

    fn ctl_device(&self, id: &str, msg: impl Fn() -> Ctl) {
        let st = self.st.lock().unwrap();
        for c in st.conns.values() {
            if c.device.as_deref() == Some(id) {
                let m = msg();
                if matches!(m, Ctl::Revoke) {
                    c.kill.send_replace(true);
                }
                let _ = c.ctl.send(m);
            }
        }
    }

    fn addresses_and_port(&self) -> (Vec<String>, u16) {
        let st = self.st.lock().unwrap();
        (st.status.addresses.clone(), st.status.port)
    }

    /// Identifies a bearer token: a listed controller's access token or the
    /// open offer's pairing token. Every candidate is compared, in constant
    /// time, whatever matches.
    fn authenticate(&self, bearer: &str) -> Option<Auth> {
        let h = sha256(bearer.as_bytes());
        let devices = self.store.devices().ok()?;
        let mut dev: Option<String> = None;
        for d in &devices {
            if ct_eq(&d.token_hash, &h) {
                dev = Some(d.id.clone());
            }
        }
        let st = self.st.lock().unwrap();
        let mut pair = None;
        if let Some(o) = &st.offer {
            if ct_eq(&o.token_hash, &h) && o.exp > now() {
                pair = Some(o.id);
            }
        }
        match (dev, pair) {
            (Some(id), _) => Some(Auth::Device { id, hash: h }),
            (None, Some(offer_id)) => Some(Auth::Pairing { offer_id, hash: h }),
            _ => None,
        }
    }

    /// A socket that passed the token check counts against the overall cap.
    /// (The per-token cap is applied when the socket registers: the newest
    /// socket wins and the oldest of that token is closed.)
    fn reserve(self: &Arc<Self>) -> Option<Slot> {
        let mut st = self.st.lock().unwrap();
        if st.total_sockets >= MAX_SOCKETS {
            return None;
        }
        st.total_sockets += 1;
        Some(Slot {
            inner: self.clone(),
        })
    }

    /// A connection that has not finished the upgrade is always taken in;
    /// when a cap is full an older one is evicted instead, so connections
    /// that never send anything cannot keep the owner out:
    /// - one source address holds at most 8: its oldest goes (newest wins);
    /// - 32 in all: the oldest of the address holding the most goes.
    fn reserve_pre(self: &Arc<Self>, ip: IpAddr) -> PreSlot {
        let mut st = self.st.lock().unwrap();
        let victim = {
            let of_ip: Vec<u64> = st
                .pre
                .iter()
                .filter(|(_, e)| e.ip == ip)
                .map(|(id, _)| *id)
                .collect();
            if of_ip.len() >= MAX_PRE_UPGRADE_PER_IP {
                of_ip.first().copied()
            } else if st.pre.len() >= MAX_PRE_UPGRADE {
                let mut count: HashMap<IpAddr, (usize, u64)> = HashMap::new();
                for (id, e) in st.pre.iter() {
                    let c = count.entry(e.ip).or_insert((0, *id));
                    c.0 += 1;
                }
                // Most slots; among equals the one with the oldest connection.
                count
                    .into_iter()
                    .max_by_key(|(_, (n, oldest))| (*n, std::cmp::Reverse(*oldest)))
                    .map(|(_, (_, oldest))| oldest)
            } else {
                None
            }
        };
        if let Some(v) = victim {
            if let Some(e) = st.pre.remove(&v) {
                e.evict.notify_one();
            }
        }
        st.pre_seq += 1;
        let id = st.pre_seq;
        let evict = Arc::new(Notify::new());
        st.pre.insert(
            id,
            PreEntry {
                ip,
                evict: evict.clone(),
            },
        );
        PreSlot {
            inner: self.clone(),
            id,
            evict,
        }
    }

    fn pair_failed(&self, offer_id: u64) {
        let mut st = self.st.lock().unwrap();
        let end = match st.offer.as_mut() {
            Some(o) if o.id == offer_id => {
                o.failures += 1;
                o.failures >= MAX_PAIR_FAILURES
            }
            _ => false,
        };
        if end {
            st.offer = None;
        }
    }
}

// ------------------------------------------------------------ listening

async fn supervise(inner: Arc<Inner>, port: u16) {
    loop {
        let desired = select_bind_addresses(&inner.addrs.addresses(), &inner.tuning, Os::current());
        let mut bind_err: Option<String> = None;
        {
            let mut st = inner.st.lock().unwrap();
            st.listeners.retain(|ip, h| {
                if desired.contains(ip) && !h.is_finished() {
                    true
                } else {
                    h.abort();
                    false
                }
            });
        }
        for ip in &desired {
            if inner.st.lock().unwrap().listeners.contains_key(ip) {
                continue;
            }
            // The only bind in this crate: refuse anything not selected.
            if !bindable(ip, &inner.tuning) {
                continue;
            }
            let want = {
                let st = inner.st.lock().unwrap();
                if port == 0 {
                    st.actual_port
                } else {
                    port
                }
            };
            match TcpListener::bind(SocketAddr::new(*ip, want)).await {
                Ok(l) => {
                    let bound = l.local_addr().map(|a| a.port()).unwrap_or(want);
                    let i2 = inner.clone();
                    let h = tokio::spawn(async move { accept_loop(i2, l).await });
                    let mut st = inner.st.lock().unwrap();
                    if port == 0 {
                        st.actual_port = bound;
                    }
                    st.listeners.insert(*ip, h);
                }
                Err(e) => {
                    bind_err = Some(format!("Cannot listen on port {port}: {}", e.kind()));
                }
            }
        }
        let (addresses, shown_port) = {
            let st = inner.st.lock().unwrap();
            let mut a: Vec<IpAddr> = st.listeners.keys().copied().collect();
            a.sort_by_key(|x| (x.is_ipv6(), *x));
            (
                a.iter().map(|x| x.to_string()).collect::<Vec<_>>(),
                if port == 0 { st.actual_port } else { port },
            )
        };
        let status = if !addresses.is_empty() {
            RemoteStatus {
                state: ListenState::Listening,
                error: None,
                addresses,
                port: shown_port,
            }
        } else if let Some(e) = bind_err {
            RemoteStatus {
                state: ListenState::Error,
                error: Some(e),
                addresses: vec![],
                port: shown_port,
            }
        } else {
            RemoteStatus {
                state: ListenState::NoTailnet,
                error: None,
                addresses: vec![],
                port: shown_port,
            }
        };
        inner.set_status(status);
        tokio::select! {
            _ = tokio::time::sleep(inner.tuning.recheck) => {}
            _ = inner.wake.notified() => {}
        }
    }
}

async fn accept_loop(inner: Arc<Inner>, listener: TcpListener) {
    loop {
        match listener.accept().await {
            Ok((s, peer)) => {
                // Not yet upgraded: capped in all and per address; beyond a
                // cap an older such connection is closed instead.
                let pre = inner.reserve_pre(peer.ip());
                let i = inner.clone();
                tokio::spawn(async move { handle_socket(i, s, pre).await });
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
}

fn refuse(code: u16) -> ErrorResponse {
    http::Response::builder()
        .status(code)
        .body(None)
        .expect("static response")
}

fn bearer(req: &Request) -> Option<String> {
    let v = req
        .headers()
        .get(http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    let (scheme, tok) = v.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") || tok.is_empty() || tok.len() > 128 {
        return None;
    }
    Some(tok.trim().to_string())
}

async fn handle_socket(inner: Arc<Inner>, stream: TcpStream, pre: PreSlot) {
    let found: Arc<Mutex<Option<(Auth, Slot)>>> = Arc::new(Mutex::new(None));
    let f2 = found.clone();
    let me = inner.clone();
    #[allow(clippy::result_large_err)]
    let cb = move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        if req.uri().path() != "/v1/ws" || req.method() != http::Method::GET {
            return Err(refuse(404));
        }
        if req.headers().contains_key(http::header::ORIGIN) {
            return Err(refuse(403));
        }
        let Some(tok) = bearer(req) else {
            return Err(refuse(401));
        };
        let Some(auth) = me.authenticate(&tok) else {
            return Err(refuse(401));
        };
        let Some(slot) = me.reserve() else {
            return Err(refuse(403));
        };
        *f2.lock().unwrap() = Some((auth, slot));
        Ok(resp)
    };
    let cfg = WebSocketConfig::default()
        .max_message_size(Some(wire::MAX_WS_MESSAGE))
        .max_frame_size(Some(wire::MAX_WS_MESSAGE));
    let evicted = pre.evict.clone();
    let ws = tokio::select! {
        r = tokio::time::timeout(
            inner.tuning.pre_upgrade_timeout,
            accept_hdr_async_with_config(stream, cb, Some(cfg)),
        ) => match r {
            Ok(Ok(ws)) => ws,
            _ => return,
        },
        _ = evicted.notified() => return,
    };
    drop(pre);
    let Some((auth, slot)) = found.lock().unwrap().take() else {
        return;
    };
    run_conn(inner, ws, auth, slot).await;
}

// --------------------------------------------------------- a connection

type Sock = TcpStream;
type Sink = SplitSink<WebSocketStream<Sock>, Message>;

enum PairState {
    Fresh,
    Await(Box<PairAwait>),
    Done,
}

struct PairAwait {
    st: snow::TransportState,
    device_id: String,
    name: String,
    kind: crate::DeviceKind,
    public_key: [u8; 32],
    token: String,
    offer_id: u64,
    since: Instant,
}

impl Drop for PairAwait {
    fn drop(&mut self) {
        self.token.zeroize();
    }
}

struct Progress {
    items: BTreeMap<i64, Value>,
    total: Value,
    dirty: bool,
}

impl Progress {
    fn merge(&mut self, payload: &Value) {
        if let Some(items) = payload.get("items").and_then(|v| v.as_array()) {
            for it in items {
                if let Some(id) = it.get("id").and_then(|v| v.as_i64()) {
                    self.items.insert(id, it.clone());
                }
            }
        }
        if let Some(t) = payload.get("totalSpeed") {
            self.total = t.clone();
        }
        self.dirty = true;
    }
    fn take(&mut self) -> Value {
        self.dirty = false;
        let items: Vec<Value> = std::mem::take(&mut self.items).into_values().collect();
        json!({ "items": items, "totalSpeed": self.total })
    }
}

/// One send, bounded: a peer that does not read costs a timeout, and a
/// revocation (or a config change) ends the socket even while this blocks.
async fn tx(
    sink: &mut Sink,
    msg: Message,
    limit: Duration,
    kill: &mut watch::Receiver<bool>,
) -> bool {
    if *kill.borrow() {
        return false;
    }
    tokio::select! {
        r = tokio::time::timeout(limit, sink.send(msg)) => matches!(r, Ok(Ok(()))),
        _ = kill.changed() => false,
    }
}

async fn send_close(sink: &mut Sink, code: u16) {
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: CloseCode::from(code),
                reason: "".into(),
            })))
            .await;
        let _ = sink.close().await;
    })
    .await;
}

async fn send_app(
    sink: &mut Sink,
    session: &mut Session,
    app: &App,
    limit: Duration,
    kill: &mut watch::Receiver<bool>,
) -> bool {
    let Ok(parts) = session.seal(&app.to_bytes()) else {
        return false;
    };
    for p in parts {
        if !tx(sink, Message::Binary(p.into()), limit, kill).await {
            return false;
        }
    }
    true
}

async fn next_event(
    rx: &mut Option<broadcast::Receiver<(String, Value)>>,
) -> Result<(String, Value), broadcast::error::RecvError> {
    match rx {
        Some(r) => r.recv().await,
        None => std::future::pending().await,
    }
}

fn new_progress() -> Progress {
    Progress {
        items: BTreeMap::new(),
        total: Value::from(0),
        dirty: false,
    }
}

async fn run_conn(inner: Arc<Inner>, ws: WebSocketStream<Sock>, auth: Auth, slot: Slot) {
    let _slot = slot;
    let send_limit = inner.tuning.send_timeout;
    let (mut sink, mut stream) = ws.split();
    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel::<Ctl>();
    let (out_tx, mut out_rx) = mpsc::channel::<(u64, App)>(256);
    let (kill_tx, mut kill) = watch::channel(false);
    let has_session = Arc::new(AtomicBool::new(false));
    let conn_id = {
        let mut st = inner.st.lock().unwrap();
        let id = st.next_conn;
        st.next_conn += 1;
        // Newest wins: a token holds at most MAX_SOCKETS_PER_TOKEN sockets,
        // the oldest ones are closed. (A stolen token cannot lock the
        // owner out by opening sockets first.)
        let mut same: Vec<u64> = st
            .conns
            .iter()
            .filter(|(_, c)| c.token == auth.hash())
            .map(|(k, _)| *k)
            .collect();
        same.sort_unstable();
        // Sockets that never made a session go first, oldest first; one with a
        // session only when all of them have one. (A thief without the key
        // can open sockets but not sessions, so it cannot cut the owner's.)
        let (mut order, with_session): (Vec<u64>, Vec<u64>) = same.into_iter().partition(|k| {
            !st.conns
                .get(k)
                .is_some_and(|c| c.session.load(Ordering::SeqCst))
        });
        order.extend(with_session);
        let excess = (order.len() + 1).saturating_sub(MAX_SOCKETS_PER_TOKEN);
        for old in order.into_iter().take(excess) {
            if let Some(c) = st.conns.get(&old) {
                c.kill.send_replace(true);
                let _ = c.ctl.send(Ctl::Evict);
            }
        }
        st.conns.insert(
            id,
            ConnEntry {
                device: match &auth {
                    Auth::Device { id, .. } => Some(id.clone()),
                    Auth::Pairing { .. } => None,
                },
                token: auth.hash(),
                ctl: ctl_tx,
                kill: kill_tx,
                session: has_session.clone(),
            },
        );
        id
    };

    let mut session: Option<Session> = None;
    let mut generation: u64 = 0;
    let mut attached = false;
    let mut ev_rx: Option<broadcast::Receiver<(String, Value)>> = None;
    let mut progress = new_progress();
    let mut pair = PairState::Fresh;
    let in_flight = Arc::new(AtomicUsize::new(0));
    let mut tick = tokio::time::interval(inner.tuning.progress_interval);
    let mut last_traffic = Instant::now();
    let mut window_start = Instant::now();
    let mut window_count: u32 = 0;
    let opened = Instant::now();
    // A session socket must finish the handshake within the deadline of the
    // upgrade (and again after its session ended).
    let mut without_session_since = opened;
    let mut last_ping = opened;
    let mut last_pong = opened;
    let mut close_code: Option<u16> = None;

    'conn: loop {
        tokio::select! {
            // Commands first: a revocation is not queued behind events.
            biased;
            Some(ctl) = ctl_rx.recv() => {
                match ctl {
                    Ctl::Revoke => {
                        if session.is_some() || matches!(auth, Auth::Device{..}) {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(2),
                                sink.send(Message::Binary(vec![wire::T_CLOSED].into())),
                            )
                            .await;
                        }
                        close_code = Some(wire::CLOSE_REPLACED);
                        break 'conn;
                    }
                    Ctl::Evict => {
                        close_code = Some(wire::CLOSE_REPLACED);
                        break 'conn;
                    }
                    Ctl::DropSession => {
                        if session.take().is_some() {
                            has_session.store(false, Ordering::SeqCst);
                            without_session_since = Instant::now();
                            attached = false;
                            ev_rx = None;
                            progress = new_progress();
                            let _ = tx(&mut sink, Message::Binary(vec![wire::T_CLOSED].into()), send_limit, &mut kill).await;
                            inner.notify.emit("remote:devices", Value::Null);
                        }
                    }
                }
            }
            msg = stream.next() => {
                let Some(Ok(msg)) = msg else { break 'conn };
                let data = match msg {
                    Message::Binary(b) => b,
                    Message::Close(_) => break 'conn,
                    Message::Pong(_) => { last_pong = Instant::now(); continue }
                    Message::Ping(_) => continue,
                    // Text and anything else: not our protocol.
                    _ => { close_code = Some(wire::CLOSE_BAD_MESSAGE); break 'conn }
                };
                if window_start.elapsed() >= Duration::from_secs(60) {
                    window_start = Instant::now();
                    window_count = 0;
                }
                window_count += 1;
                if window_count > inner.tuning.messages_per_minute {
                    close_code = Some(wire::CLOSE_RATE);
                    break 'conn;
                }
                let Some((&ty, body)) = data.split_first() else {
                    close_code = Some(wire::CLOSE_BAD_MESSAGE);
                    break 'conn;
                };
                // `0x07` without a session says nothing and keeps nothing alive.
                if !(ty == wire::T_CLOSED && session.is_none()) {
                    last_traffic = Instant::now();
                }
                match (&auth, ty) {
                    (Auth::Device { id, hash }, wire::T_HS1) => {
                        match inner.session_handshake(id, hash, body) {
                            Some((reply, sess, name)) => {
                                if !tx(&mut sink, Message::Binary(reply.into()), send_limit, &mut kill).await { break 'conn; }
                                session = Some(sess);
                                generation += 1;
                                // A new session starts clean: nothing of the
                                // last one (events, attach) carries over.
                                attached = false;
                                ev_rx = None;
                                progress = new_progress();
                                has_session.store(true, Ordering::SeqCst);
                                let _ = inner.store.touch_device(id, now());
                                let _ = name;
                                inner.notify.emit("remote:devices", Value::Null);
                            }
                            None => { close_code = Some(wire::CLOSE_BAD_IDENTITY); break 'conn }
                        }
                    }
                    (Auth::Device { id, .. }, wire::T_DATA) => {
                        let Some(s) = session.as_mut() else {
                            close_code = Some(wire::CLOSE_BAD_MESSAGE);
                            break 'conn;
                        };
                        let plain = match s.open(body) {
                            Ok(Some(p)) => p,
                            Ok(None) => continue,
                            Err(_) => { close_code = Some(wire::CLOSE_BAD_MESSAGE); break 'conn }
                        };
                        let Some(app) = App::from_bytes(&plain) else {
                            close_code = Some(wire::CLOSE_BAD_MESSAGE);
                            break 'conn;
                        };
                        match app {
                            App::Req { id: rid, cmd, args } => {
                                if in_flight.load(Ordering::SeqCst) >= MAX_IN_FLIGHT {
                                    let _ = out_tx.try_send((generation, App::err(rid, "Too many requests at once".into())));
                                } else {
                                    in_flight.fetch_add(1, Ordering::SeqCst);
                                    let (i2, dev, tx2, gen, fl) = (inner.clone(), id.clone(), out_tx.clone(), generation, in_flight.clone());
                                    tokio::spawn(async move {
                                        let r = i2.handle_request(&dev, &cmd, args).await;
                                        let app = match r {
                                            Ok(v) => App::ok(rid, v),
                                            Err(e) => App::err(rid, e),
                                        };
                                        let _ = tx2.send((gen, app)).await;
                                        fl.fetch_sub(1, Ordering::SeqCst);
                                    });
                                }
                            }
                            App::Attach { on } => {
                                // Events are for a controller that may do
                                // everything; an add-only one gets none.
                                let full = matches!(inner.store.device(id), Ok(Some(d)) if d.role == Role::Full);
                                attached = on && full;
                                ev_rx = attached.then(|| inner.events.subscribe());
                                if !attached {
                                    progress = new_progress();
                                }
                            }
                            App::Ping if !send_app(&mut sink, s, &App::Pong, send_limit, &mut kill).await => break 'conn,
                            // A controller sends nothing else.
                            _ => {}
                        }
                    }
                    (Auth::Device { .. }, wire::T_CLOSED) => {
                        if session.take().is_some() {
                            has_session.store(false, Ordering::SeqCst);
                            without_session_since = Instant::now();
                            attached = false;
                            ev_rx = None;
                            progress = new_progress();
                            inner.notify.emit("remote:devices", Value::Null);
                        }
                    }
                    (Auth::Pairing { offer_id, .. }, wire::T_PAIR1) => {
                        match std::mem::replace(&mut pair, PairState::Done) {
                            PairState::Fresh => match inner.pair_step1(*offer_id, body) {
                                Some((reply, aw)) => {
                                    if !tx(&mut sink, Message::Binary(reply.into()), send_limit, &mut kill).await {
                                        inner.pair_failed(*offer_id);
                                        break 'conn;
                                    }
                                    pair = PairState::Await(Box::new(aw));
                                }
                                None => {
                                    inner.pair_failed(*offer_id);
                                    close_code = Some(wire::CLOSE_BAD_IDENTITY);
                                    break 'conn;
                                }
                            },
                            PairState::Await(mut aw) => {
                                match inner.pair_confirm(&mut aw, body) {
                                    Some(reply) => {
                                        let _ = tx(&mut sink, Message::Binary(reply.into()), send_limit, &mut kill).await;
                                        send_close(&mut sink, 1000).await;
                                        close_code = Some(0);
                                        break 'conn;
                                    }
                                    None => {
                                        inner.pair_failed(*offer_id);
                                        close_code = Some(wire::CLOSE_BAD_IDENTITY);
                                        break 'conn;
                                    }
                                }
                            }
                            PairState::Done => { close_code = Some(wire::CLOSE_BAD_MESSAGE); break 'conn }
                        }
                    }
                    // Sessions on a pairing socket, pairing on a session
                    // socket, unknown types: closed without an answer.
                    _ => { close_code = Some(wire::CLOSE_BAD_IDENTITY); break 'conn }
                }
            }
            Some((gen, app)) = out_rx.recv() => {
                if gen == generation {
                    if let Some(s) = session.as_mut() {
                        if !send_app(&mut sink, s, &app, send_limit, &mut kill).await { break 'conn }
                    }
                }
            }
            ev = next_event(&mut ev_rx) => {
                // Events go only to a session that attached.
                match ev {
                    Ok((name, payload)) if attached => {
                        if name == "downloads:progress" {
                            progress.merge(&payload);
                        } else if let Some(s) = session.as_mut() {
                            let app = App::Evt { name, payload };
                            if !send_app(&mut sink, s, &app, send_limit, &mut kill).await { break 'conn }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) if attached => {
                        // Missed some: make the controller re-read.
                        if let Some(s) = session.as_mut() {
                            let app = App::Evt { name: "downloads:changed".into(), payload: Value::Null };
                            if !send_app(&mut sink, s, &app, send_limit, &mut kill).await { break 'conn }
                        }
                    }
                    _ => { ev_rx = None }
                }
            }
            _ = tick.tick() => {
                if attached && progress.dirty {
                    let payload = progress.take();
                    if let Some(s) = session.as_mut() {
                        let app = App::Evt { name: "downloads:progress".into(), payload };
                        if !send_app(&mut sink, s, &app, send_limit, &mut kill).await { break 'conn }
                    }
                }
                // Liveness of the TCP path: a WebSocket ping, a pong expected.
                if last_ping.elapsed() >= inner.tuning.ws_ping_interval {
                    last_ping = Instant::now();
                    if !tx(&mut sink, Message::Ping(Vec::new().into()), send_limit, &mut kill).await { break 'conn }
                }
                if last_pong.elapsed() > inner.tuning.ws_pong_timeout {
                    break 'conn;
                }
                if last_traffic.elapsed() > inner.tuning.idle_timeout {
                    break 'conn;
                }
                if matches!(auth, Auth::Device{..})
                    && session.is_none()
                    && without_session_since.elapsed() > inner.tuning.session_deadline
                {
                    break 'conn;
                }
                match &pair {
                    PairState::Await(a) if a.since.elapsed() > PAIR_STEP_TIMEOUT => break 'conn,
                    PairState::Fresh if matches!(auth, Auth::Pairing{..}) && opened.elapsed() > PAIR_STEP_TIMEOUT => break 'conn,
                    _ => {}
                }
            }
        }
    }

    // A pairing that was answered but not confirmed counts as a failure.
    if let (PairState::Await(aw), Auth::Pairing { offer_id, .. }) = (&pair, &auth) {
        let _ = aw;
        inner.pair_failed(*offer_id);
    }
    let had_session = session.is_some();
    {
        let mut st = inner.st.lock().unwrap();
        st.conns.remove(&conn_id);
    }
    if had_session {
        inner.notify.emit("remote:devices", Value::Null);
    }
    if let Some(code) = close_code {
        if code != 0 {
            send_close(&mut sink, code).await;
        }
    }
}

impl Inner {
    /// KK message 1 → (`0x02` message, session). `None` for anything wrong:
    /// the controller is not listed, its token is not the one on record, or
    /// the handshake does not prove its static key.
    fn session_handshake(
        &self,
        id: &str,
        hash: &[u8; 32],
        body: &[u8],
    ) -> Option<(Vec<u8>, Session, String)> {
        let dev = self.store.device(id).ok()??;
        if !ct_eq(&dev.token_hash, hash) {
            return None;
        }
        let keys = self.identity.keys();
        let mut hs = wire::kk_responder(keys, &dev.public_key, &keys.device_id()).ok()?;
        let payload = wire::hs_read(&mut hs, body).ok()?;
        let hello: Hello1 = serde_json::from_slice(&payload).ok()?;
        let (addresses, port) = self.addresses_and_port();
        let reply = Hello2 {
            name: self.device_name.lock().unwrap().clone(),
            // The role comes from this PC's own list.
            role: dev.role,
            app: crate::APP_VERSION.to_string(),
            addresses,
            port,
        };
        let msg = wire::hs_write(&mut hs, &serde_json::to_vec(&reply).ok()?).ok()?;
        let st = hs.into_transport_mode().ok()?;
        Some((
            wire::with_type(wire::T_HS2, &msg),
            Session::new(st),
            clean_name(&hello.name),
        ))
    }

    /// `0x05` message 1 → (`0x06` message, state awaiting the confirmation).
    fn pair_step1(&self, offer_id: u64, body: &[u8]) -> Option<(Vec<u8>, PairAwait)> {
        let psk = {
            let st = self.st.lock().unwrap();
            let o = st.offer.as_ref()?;
            if o.id != offer_id || o.exp <= now() || o.failures >= MAX_PAIR_FAILURES {
                return None;
            }
            o.psk
        };
        let keys = self.identity.keys();
        let mut hs = wire::pair_responder(keys, &keys.device_id(), &psk).ok()?;
        let payload = wire::hs_read(&mut hs, body).ok()?;
        let req: PairRequest = serde_json::from_slice(&payload).ok()?;
        let remote: [u8; 32] = hs.get_remote_static()?.try_into().ok()?;
        if device_id(&remote) != req.device_id {
            return None;
        }
        let name = clean_name(&req.name);
        if name.is_empty() {
            return None;
        }
        let token = new_token();
        let role = {
            let st = self.st.lock().unwrap();
            st.offer.as_ref().filter(|o| o.id == offer_id)?.role
        };
        let (addresses, port) = self.addresses_and_port();
        let reply = PairReply {
            access_token: token.clone(),
            host_name: self.device_name.lock().unwrap().clone(),
            role,
            addresses,
            port,
        };
        let msg = wire::hs_write(&mut hs, &serde_json::to_vec(&reply).ok()?).ok()?;
        let st = hs.into_transport_mode().ok()?;
        Some((
            wire::with_type(wire::T_PAIR2, &msg),
            PairAwait {
                st,
                device_id: req.device_id,
                name,
                kind: req.kind,
                public_key: remote,
                token,
                offer_id,
                since: Instant::now(),
            },
        ))
    }

    /// The controller proves it holds the PSK by sending a transport message
    /// under the keys that mixed it in. Only then is the device stored.
    fn pair_confirm(&self, aw: &mut PairAwait, body: &[u8]) -> Option<Vec<u8>> {
        let mut buf = vec![0u8; body.len()];
        let n = aw.st.read_message(body, &mut buf).ok()?;
        let v: Value = serde_json::from_slice(&buf[..n]).ok()?;
        if v.get("t").and_then(|t| t.as_str()) != Some("confirm") {
            return None;
        }
        // One success ends the offer: whoever takes it first wins.
        let role = {
            let mut st = self.st.lock().unwrap();
            match st.offer.as_ref() {
                Some(o) if o.id == aw.offer_id && o.exp > now() => {}
                _ => return None,
            }
            st.offer.take()?.role
        };
        let rec = DeviceRecord {
            id: aw.device_id.clone(),
            name: aw.name.clone(),
            kind: aw.kind,
            role,
            public_key: aw.public_key,
            token_hash: sha256(aw.token.as_bytes()),
            paired_at: now(),
            last_seen: None,
        };
        let replaced = matches!(self.store.device(&rec.id), Ok(Some(_)));
        self.store.put_device(&rec).ok()?;
        if replaced {
            // The old access token is gone: its sockets go too.
            self.ctl_device(&rec.id, || Ctl::Revoke);
        }
        self.notify.emit("remote:devices", Value::Null);
        let mut out = vec![0u8; 64];
        let n = aw.st.write_message(br#"{"t":"ok"}"#, &mut out).ok()?;
        out.truncate(n);
        Some(wire::with_type(wire::T_PAIR2, &out))
    }

    /// Every request, every time, against the current device list.
    async fn handle_request(
        &self,
        device: &str,
        cmd: &str,
        mut args: Value,
    ) -> Result<Value, String> {
        let dev = match self.store.device(device) {
            Ok(Some(d)) => d,
            _ => return Err(crate::MSG_NOT_ALLOWED.into()),
        };
        policy::check(dev.role, cmd, |c| self.dispatcher.knows(c)).map_err(str::to_string)?;
        let _ = self.store.touch_device(device, now());
        if cmd == ADD_LINKS_CMD {
            if let Some(rid) = args
                .get("requestId")
                .and_then(|v| v.as_str())
                .map(str::to_string)
            {
                if rid.len() != 32 || !rid.bytes().all(|c| c.is_ascii_hexdigit()) {
                    return Err("Invalid request id".into());
                }
                if let Some(o) = args.as_object_mut() {
                    o.remove("requestId");
                }
                let lock = self.dedupe_lock(device);
                let _g = lock.lock().await;
                let t = now();
                if let Some(v) =
                    self.store
                        .request_result(device, &rid, t - self.tuning.request_memory)?
                {
                    return Ok(v);
                }
                let r = self
                    .dispatcher
                    .call(Caller::Remote(dev.role), cmd, args)
                    .await;
                if let Ok(v) = &r {
                    // A device revoked while this ran leaves nothing behind.
                    let listed = |s: &Self| matches!(s.store.device(device), Ok(Some(_)));
                    if listed(self) {
                        self.store.put_request(device, &rid, v, t)?;
                        let _ = self
                            .store
                            .trim_requests(device, self.tuning.max_request_ids);
                        let _ = self.store.prune_requests(t - self.tuning.request_memory);
                        if !listed(self) {
                            let _ = self.store.remove_device(device);
                        }
                    }
                    self.links_added(&dev.name, v);
                }
                return r;
            }
        }
        let r = self
            .dispatcher
            .call(Caller::Remote(dev.role), cmd, args)
            .await;
        if cmd == ADD_LINKS_CMD {
            if let Ok(v) = &r {
                self.links_added(&dev.name, v);
            }
        }
        r
    }

    /// The lock of one controller's requests that carry a request id.
    fn dedupe_lock(&self, device: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut st = self.st.lock().unwrap();
        st.dedupe
            .entry(device.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    fn links_added(&self, from: &str, result: &Value) {
        let n = |k: &str| result.get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        self.notify.emit(
            "remote:links-added",
            json!({ "from": from, "queued": n("queued"), "skipped": n("skipped") }),
        );
    }
}

/// A fresh request id, 16 random bytes in hex.
pub fn new_request_id() -> String {
    hex(&rand_bytes::<16>())
}
