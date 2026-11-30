//! Shared test setup: a host and controllers over loopback (the test-only
//! bind), in-memory stores and a recording dispatcher.
#![allow(dead_code)]

use futures_util::{SinkExt, StreamExt};
use mydownloader_remote::mem::{MemControllerStore, MemHostStore, MemSecrets};
use mydownloader_remote::wire::{self, Hello1, Hello2, Session};
use mydownloader_remote::{
    Caller, Controller, DeviceKind, Dispatcher, FixedAddresses, Host, Identity, Notifier,
    PairingOffer, RemoteHost, Role, Tuning, REMOTE_DENIED,
};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{client_async, WebSocketStream};

pub type Ws = WebSocketStream<TcpStream>;

pub fn tuning() -> Tuning {
    Tuning {
        allow_loopback: true,
        recheck: Duration::from_millis(100),
        connect_timeout: Duration::from_secs(2),
        handshake_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_secs(20),
        long_request_timeout: Duration::from_secs(30),
        idle_timeout: Duration::from_secs(600),
        ping_interval: Duration::from_millis(500),
        online_window: Duration::from_secs(60),
        pairing_ttl: Duration::from_secs(600),
        pending_interval: Duration::from_millis(200),
        backoff_min: Duration::from_millis(100),
        backoff_max: Duration::from_millis(400),
        progress_interval: Duration::from_secs(1),
        messages_per_minute: 600,
        pending_max_age: 7 * 86400,
        request_memory: 8 * 86400,
        ..Tuning::default()
    }
}

pub fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

#[derive(Default)]
pub struct Notes(pub Mutex<Vec<(String, Value)>>);

impl Notifier for Notes {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

impl Notes {
    pub fn named(&self, name: &str) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .collect()
    }
    pub async fn wait_for(&self, name: &str, pred: impl Fn(&Value) -> bool) -> Value {
        for _ in 0..200 {
            if let Some(v) = self.named(name).into_iter().find(|v| pred(v)) {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no {name} event arrived");
    }
}

pub const KNOWN: &[&str] = &[
    "list_packages",
    "pause_items",
    "add_links_text",
    "get_host_info",
    "big_echo",
];

#[derive(Default)]
pub struct MockDisp {
    pub calls: Mutex<Vec<(String, Value)>>,
    pub adds: AtomicU32,
}

impl MockDisp {
    pub fn calls_of(&self, cmd: &str) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(c, _)| c == cmd)
            .map(|(_, a)| a.clone())
            .collect()
    }
    pub fn total(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

#[async_trait::async_trait]
impl Dispatcher for MockDisp {
    fn knows(&self, cmd: &str) -> bool {
        KNOWN.contains(&cmd) || REMOTE_DENIED.contains(&cmd)
    }
    async fn call(&self, _caller: Caller, cmd: &str, args: Value) -> Result<Value, String> {
        self.calls
            .lock()
            .unwrap()
            .push((cmd.to_string(), args.clone()));
        match cmd {
            "list_packages" => Ok(json!([])),
            "pause_items" => Ok(Value::Null),
            "big_echo" => {
                let n = args["n"].as_u64().unwrap_or(0) as usize;
                Ok(Value::String("x".repeat(n)))
            }
            "add_links_text" => {
                self.adds.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"queued": 1, "skipped": 0, "deferred": false}))
            }
            "get_host_info" => Ok(json!({"name":"Desk","defaultDestDir":"/d","recentDestDirs":[]})),
            // A denied command that got this far would hand out a secret.
            _ => Ok(json!("SECRET")),
        }
    }
}

pub struct H {
    pub host: Host,
    pub store: Arc<MemHostStore>,
    pub identity: Arc<Identity>,
    pub disp: Arc<MockDisp>,
    pub notes: Arc<Notes>,
    pub addrs: Arc<FixedAddresses>,
    pub port: u16,
}

pub fn loopback() -> Vec<IpAddr> {
    vec!["127.0.0.1".parse().unwrap()]
}

pub async fn start_host_with(t: Tuning, addrs: Vec<IpAddr>, port: u16) -> H {
    let identity = Arc::new(Identity::load_or_create(Arc::new(MemSecrets::default())).unwrap());
    let store = Arc::new(MemHostStore::default());
    let disp = Arc::new(MockDisp::default());
    let notes = Arc::new(Notes::default());
    let addrs = Arc::new(FixedAddresses(Mutex::new(addrs)));
    let host = Host::new(
        identity.clone(),
        store.clone(),
        disp.clone(),
        notes.clone(),
        t,
        addrs.clone(),
        "Desk".into(),
    );
    host.configure(Some(port)).await;
    let h = H {
        host,
        store,
        identity,
        disp,
        notes,
        addrs,
        port,
    };
    h.wait_listening().await;
    h
}

pub async fn start_host() -> H {
    start_host_with(tuning(), loopback(), free_port()).await
}

impl H {
    pub async fn wait_listening(&self) {
        for _ in 0..100 {
            if self.host.status().state == mydownloader_remote::ListenState::Listening {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("host is not listening: {:?}", self.host.status());
    }
    pub fn id(&self) -> String {
        self.identity.device_id()
    }
}

pub struct C {
    pub ctl: Controller,
    pub identity: Arc<Identity>,
    pub store: Arc<MemControllerStore>,
    pub notes: Arc<Notes>,
}

pub async fn new_controller_with(t: Tuning) -> C {
    let identity = Arc::new(Identity::load_or_create(Arc::new(MemSecrets::default())).unwrap());
    let store = Arc::new(MemControllerStore::default());
    let notes = Arc::new(Notes::default());
    let ctl = Controller::new(
        identity.clone(),
        store.clone(),
        notes.clone(),
        t,
        "Phone".into(),
        DeviceKind::Android,
    );
    ctl.set_enabled(true).await;
    C {
        ctl,
        identity,
        store,
        notes,
    }
}

pub async fn new_controller() -> C {
    new_controller_with(tuning()).await
}

pub async fn pair(h: &H, c: &C, role: Role) -> RemoteHost {
    let offer = h.host.start_pairing(role).expect("offer");
    c.ctl
        .pair_with_host(&offer.code, "Phone")
        .await
        .expect("pairing")
}

pub fn offer_of(h: &H, role: Role) -> PairingOffer {
    h.host.start_pairing(role).expect("offer")
}

// ---------------------------------------------------------- raw sockets

pub async fn raw_connect(port: u16, token: Option<&str>, origin: Option<&str>) -> Result<Ws, u16> {
    let s = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|_| 0u16)?;
    let mut req = format!("ws://127.0.0.1:{port}/v1/ws")
        .into_client_request()
        .unwrap();
    if let Some(t) = token {
        req.headers_mut()
            .insert("authorization", format!("Bearer {t}").parse().unwrap());
    }
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse().unwrap());
    }
    match client_async(req, s).await {
        Ok((ws, _)) => Ok(ws),
        Err(WsError::Http(r)) => Err(r.status().as_u16()),
        Err(_) => Err(1),
    }
}

pub async fn recv_bin(ws: &mut Ws) -> Option<Vec<u8>> {
    loop {
        match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
            Ok(Some(Ok(Message::Binary(b)))) => return Some(b.to_vec()),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            _ => return None,
        }
    }
}

/// Did the host close this socket (or is it already gone)?
pub async fn is_closed(ws: &mut Ws) -> bool {
    for _ in 0..40 {
        match tokio::time::timeout(Duration::from_millis(250), ws.next()).await {
            Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_)))) => return true,
            Ok(Some(Ok(_))) => continue,
            Err(_) => continue,
        }
    }
    false
}

/// A session socket opened by hand with the controller's real token and key.
pub async fn raw_session(c: &C, h: &H, host_id: &str) -> (Ws, Session) {
    let token = c.identity.access_token(host_id).unwrap();
    let mut ws = raw_connect(h.port, Some(&token), None)
        .await
        .expect("upgrade");
    let keys = c.identity.keys();
    let mut hs = wire::kk_initiator(keys, h.identity.keys().public(), host_id).unwrap();
    let hello = Hello1 {
        name: "Raw".into(),
        kind: DeviceKind::Android,
        app: "0".into(),
    };
    let m1 = wire::hs_write(&mut hs, &serde_json::to_vec(&hello).unwrap()).unwrap();
    ws.send(Message::Binary(wire::with_type(wire::T_HS1, &m1).into()))
        .await
        .unwrap();
    let r = recv_bin(&mut ws).await.expect("handshake answer");
    assert_eq!(r[0], wire::T_HS2);
    let p = wire::hs_read(&mut hs, &r[1..]).unwrap();
    let _h2: Hello2 = serde_json::from_slice(&p).unwrap();
    (ws, Session::new(hs.into_transport_mode().unwrap()))
}

pub async fn raw_send(ws: &mut Ws, s: &mut Session, v: Value) {
    for p in s.seal(&serde_json::to_vec(&v).unwrap()).unwrap() {
        ws.send(Message::Binary(p.into())).await.unwrap();
    }
}

pub async fn raw_recv(ws: &mut Ws, s: &mut Session) -> Option<Value> {
    loop {
        let b = recv_bin(ws).await?;
        if b[0] != wire::T_DATA {
            return None;
        }
        if let Some(p) = s.open(&b[1..]).ok()? {
            return serde_json::from_slice(&p).ok();
        }
    }
}

/// A host with a dispatcher of the test's own (its `disp` field stays unused).
pub async fn start_host_with_dispatcher(t: Tuning, d: Arc<dyn Dispatcher>, port: u16) -> H {
    let identity = Arc::new(Identity::load_or_create(Arc::new(MemSecrets::default())).unwrap());
    let store = Arc::new(MemHostStore::default());
    let notes = Arc::new(Notes::default());
    let addrs = Arc::new(FixedAddresses(Mutex::new(loopback())));
    let host = Host::new(
        identity.clone(),
        store.clone(),
        d,
        notes.clone(),
        t,
        addrs.clone(),
        "Desk".into(),
    );
    host.configure(Some(port)).await;
    let h = H {
        host,
        store,
        identity,
        disp: Arc::new(MockDisp::default()),
        notes,
        addrs,
        port,
    };
    h.wait_listening().await;
    h
}

/// A TCP forwarder in front of a host that can stop forwarding without
/// closing anything (a path that died). Returns (port, frozen, accepted).
pub async fn freezable_proxy(
    host_port: u16,
) -> (u16, Arc<std::sync::atomic::AtomicBool>, Arc<AtomicU32>) {
    use std::sync::atomic::AtomicBool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let frozen = Arc::new(AtomicBool::new(false));
    let accepted = Arc::new(AtomicU32::new(0));
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let (f2, a2) = (frozen.clone(), accepted.clone());
    tokio::spawn(async move {
        loop {
            let Ok((a, _)) = l.accept().await else { return };
            a2.fetch_add(1, Ordering::SeqCst);
            let Ok(b) = TcpStream::connect(("127.0.0.1", host_port)).await else {
                continue;
            };
            let (mut ar, mut aw) = a.into_split();
            let (mut br, mut bw) = b.into_split();
            let fa = f2.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                loop {
                    let Ok(n) = ar.read(&mut buf).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    while fa.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    if bw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
            let fb = f2.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                loop {
                    let Ok(n) = br.read(&mut buf).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    while fb.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    if aw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (port, frozen, accepted)
}

pub async fn wait_until(what: &str, f: impl Fn() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for: {what}");
}
