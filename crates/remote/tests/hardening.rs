//! Findings of the security review: caps before the upgrade, newest socket
//! wins, liveness in both directions, kept links that do not get lost, and
//! the smaller leaks. Loopback only.

mod common;

use common::*;
use futures_util::SinkExt;
use mydownloader_remote::wire::{self, Hello1, Session};
use mydownloader_remote::{
    Caller, ControllerStore, DeviceKind, Dispatcher, FixedInterfaces, HostStore, IfAddr,
    ListenState, PendingRecord, Role, Tuning,
};
use serde_json::{json, Value};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio_tungstenite::tungstenite::Message;

fn add_args(text: &str) -> Value {
    json!({"text": text, "destDir": null, "packageName": null, "sourceUrl": null})
}

fn open_now(s: &TcpStream) -> bool {
    let mut b = [0u8; 1];
    match s.try_read(&mut b) {
        Ok(0) => false,
        Ok(_) => true,
        Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
    }
}

async fn from_source(src: &str, port: u16) -> TcpStream {
    let sock = TcpSocket::new_v4().unwrap();
    sock.bind(format!("{src}:0").parse().unwrap()).unwrap();
    sock.connect(format!("127.0.0.1:{port}").parse().unwrap())
        .await
        .unwrap()
}

// ------------------------------------------------------------------- M1

#[tokio::test(flavor = "multi_thread")]
async fn sockets_that_never_upgrade_are_capped_per_address_and_cut_early() {
    let t = Tuning {
        pre_upgrade_timeout: Duration::from_millis(1500),
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let mut socks = vec![];
    for _ in 0..200 {
        socks.push(TcpStream::connect(("127.0.0.1", h.port)).await.unwrap());
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let held = socks.iter().filter(|s| open_now(s)).count();
    assert!(held <= 8, "{held} silent sockets of one address were held");
    // Newest wins within an address: the last ones are the ones held.
    assert!(
        open_now(socks.last().unwrap()),
        "the newest connection was dropped"
    );
    assert!(!open_now(&socks[0]), "the oldest connection was kept");
    // The rest of them go at the (short) timeout.
    tokio::time::sleep(Duration::from_millis(2200)).await;
    assert_eq!(socks.iter().filter(|s| open_now(s)).count(), 0);
    // An owner who connects after that is not locked out.
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    c.ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn sockets_that_never_upgrade_are_capped_in_all() {
    let t = Tuning {
        pre_upgrade_timeout: Duration::from_secs(4),
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let mut socks = vec![];
    for n in 2..9 {
        for _ in 0..8 {
            socks.push(from_source(&format!("127.0.0.{n}"), h.port).await);
        }
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let held = socks.iter().filter(|s| open_now(s)).count();
    assert!(held <= 32, "{held} of 56 silent sockets held");
    assert!(
        held > 8,
        "the per-address cap is not the global one ({held})"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_header_without_an_end_is_cut_at_a_small_size() {
    let t = Tuning {
        pre_upgrade_timeout: Duration::from_secs(20),
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let mut s = TcpStream::connect(("127.0.0.1", h.port)).await.unwrap();
    s.write_all(b"GET /v1/ws HTTP/1.1\r\nX-A: ").await.unwrap();
    // 512 KiB of one header line, in small pieces: far more than any request
    // needs (the WebSocket library stops reading a request at 64 KiB).
    let piece = vec![b'a'; 8 * 1024];
    for _ in 0..64 {
        if s.write_all(&piece).await.is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let mut b = [0u8; 16];
    let closed = matches!(
        tokio::time::timeout(Duration::from_secs(2), s.read(&mut b)).await,
        Ok(Ok(0)) | Ok(Err(_))
    );
    assert!(closed, "the host went on reading a header of 512 KiB");
}

// ------------------------------------------------------------------- M4

#[tokio::test(flavor = "multi_thread")]
async fn a_stolen_token_cannot_lock_the_owner_out() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let token = c.identity.access_token(&h.id()).unwrap();
    // The thief holds sockets with the token, never handshaking.
    let mut thief = vec![];
    for _ in 0..4 {
        thief.push(
            raw_connect(h.port, Some(&token), None)
                .await
                .expect("upgrade"),
        );
    }
    let r = c.ctl.invoke(&h.id(), "list_packages", json!({})).await;
    assert!(r.is_ok(), "the owner is locked out: {r:?}");
    assert!(
        is_closed(&mut thief[0]).await,
        "the oldest socket of the token was closed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_socket_must_complete_the_handshake_in_time() {
    let t = Tuning {
        session_deadline: Duration::from_secs(1),
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let token = c.identity.access_token(&h.id()).unwrap();
    let mut lazy = raw_connect(h.port, Some(&token), None).await.unwrap();
    assert!(is_closed(&mut lazy).await, "no handshake: closed");
    // One that handshakes stays.
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["t"], json!("pong"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_message_without_a_session_does_not_keep_a_socket_alive() {
    let t = Tuning {
        idle_timeout: Duration::from_millis(1500),
        session_deadline: Duration::from_secs(60),
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let token = c.identity.access_token(&h.id()).unwrap();
    let mut ws = raw_connect(h.port, Some(&token), None).await.unwrap();
    // Sending `0x07` all the time: the socket is still cut at the idle timeout.
    let t0 = Instant::now();
    while h.host.socket_count() == 1 {
        assert!(t0.elapsed() < Duration::from_secs(4), "kept alive by 0x07");
        let _ = ws.send(Message::Binary(vec![wire::T_CLOSED].into())).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_socket_that_does_not_answer_pings_is_closed_and_a_live_one_is_not() {
    let t = Tuning {
        ws_ping_interval: Duration::from_millis(300),
        ws_pong_timeout: Duration::from_millis(1500),
        ..tuning()
    };
    let h = start_host_with(t.clone(), loopback(), free_port()).await;
    let c = new_controller_with(t).await;
    pair(&h, &c, Role::Full).await;
    c.ctl.attach(Some(&h.id())).await.unwrap();
    // A raw client that never reads cannot answer a ping.
    let token = c.identity.access_token(&h.id()).unwrap();
    let dead = raw_connect(h.port, Some(&token), None).await.unwrap();
    wait_until("sockets", || h.host.socket_count() == 2).await;
    wait_until("the unresponsive socket to go", || {
        h.host.socket_count() == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(3000)).await;
    assert_eq!(h.host.socket_count(), 1, "the live controller is kept");
    c.ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap();
    drop(dead);
}

// ------------------------------------------------------------------- M5

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_path_is_noticed_by_the_pong_deadline() {
    let t = Tuning {
        ping_interval: Duration::from_millis(300),
        pong_deadline: Duration::from_millis(1000),
        handshake_timeout: Duration::from_secs(1),
        ..tuning()
    };
    let h = start_host_with(t.clone(), loopback(), free_port()).await;
    let c = new_controller_with(t).await;
    pair(&h, &c, Role::Full).await;
    let (pport, frozen, _acc) = freezable_proxy(h.port).await;
    let mut rec = c.store.host(&h.id()).unwrap().unwrap();
    rec.port = pport;
    c.store.update_host(&rec).unwrap();
    c.ctl.attach(Some(&h.id())).await.unwrap();
    wait_until("online through the proxy", || {
        c.ctl.list_hosts().unwrap()[0].online
    })
    .await;
    c.store.update_host(&rec).unwrap(); // see above: the handshake corrected the port
    frozen.store(true, Ordering::SeqCst);
    wait_until("the dead connection to be dropped", || {
        !c.ctl.list_hosts().unwrap()[0].online
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_connection_is_pinged_before_a_request_and_replaced_when_dead() {
    let t = Tuning {
        stale_after: Duration::from_millis(300),
        stale_ping_timeout: Duration::from_millis(500),
        handshake_timeout: Duration::from_secs(1),
        request_timeout: Duration::from_secs(30),
        long_request_timeout: Duration::from_secs(30),
        ..tuning()
    };
    let h = start_host_with(t.clone(), loopback(), free_port()).await;
    let c = new_controller_with(t).await;
    pair(&h, &c, Role::AddOnly).await;
    let (pport, frozen, accepted) = freezable_proxy(h.port).await;
    let mut rec = c.store.host(&h.id()).unwrap().unwrap();
    rec.port = pport;
    c.store.update_host(&rec).unwrap();
    c.ctl
        .invoke(&h.id(), "get_host_info", json!({}))
        .await
        .unwrap();
    assert_eq!(accepted.load(Ordering::SeqCst), 1);
    // (the handshake told the controller the host's real port: back to the
    // proxy, so that a reconnect goes through the dead path too)
    c.store.update_host(&rec).unwrap();
    // Quiet, and the path dies without a reset.
    tokio::time::sleep(Duration::from_millis(500)).await;
    frozen.store(true, Ordering::SeqCst);
    let t0 = Instant::now();
    let r = tokio::time::timeout(
        Duration::from_secs(10),
        c.ctl.invoke(&h.id(), "get_host_info", json!({})),
    )
    .await
    .expect("answered before the 30 s request timeout");
    assert!(r.is_err(), "{r:?}");
    assert!(t0.elapsed() < Duration::from_secs(6), "{:?}", t0.elapsed());
    assert!(
        accepted.load(Ordering::SeqCst) >= 2,
        "one reconnect was tried"
    );
    // add_links_text is kept instead.
    let r = c
        .ctl
        .invoke(&h.id(), "add_links_text", add_args("x"))
        .await
        .unwrap();
    assert_eq!(r["deferred"], json!(true));
    // The path is back: the next request works.
    frozen.store(false, Ordering::SeqCst);
    c.ctl
        .invoke(&h.id(), "get_host_info", json!({}))
        .await
        .unwrap();
}

// ------------------------------------------------------------------- L1

async fn handshake_on(ws: &mut Ws, c: &C, h: &H) -> Session {
    let keys = c.identity.keys();
    let mut hs = wire::kk_initiator(keys, h.identity.keys().public(), &h.id()).unwrap();
    let hello = Hello1 {
        name: "Raw".into(),
        kind: DeviceKind::Android,
        app: "0".into(),
    };
    let m1 = wire::hs_write(&mut hs, &serde_json::to_vec(&hello).unwrap()).unwrap();
    ws.send(Message::Binary(wire::with_type(wire::T_HS1, &m1).into()))
        .await
        .unwrap();
    loop {
        let r = recv_bin(ws).await.expect("an answer");
        if r[0] == wire::T_HS2 {
            wire::hs_read(&mut hs, &r[1..]).unwrap();
            return Session::new(hs.into_transport_mode().unwrap());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_of_an_old_session_reaches_the_next_one_before_it_attaches() {
    for attempt in 0..6u64 {
        let h = start_host().await;
        let c = new_controller().await;
        pair(&h, &c, Role::Full).await;
        let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
        raw_send(&mut ws, &mut s, json!({"t":"attach","on":true})).await;
        raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
        assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["t"], json!("pong"));
        tokio::time::sleep(Duration::from_millis(150 * attempt)).await;
        h.host.publish_event(
            "downloads:progress",
            &json!({"items":[{"id":7,"downloaded":123456,"speed":999,"state":"downloading"}],"totalSpeed":999}),
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        // A new handshake on the same socket, no attach.
        let mut s2 = handshake_on(&mut ws, &c, &h).await;
        raw_send(
            &mut ws,
            &mut s2,
            json!({"t":"req","id":1,"cmd":"list_packages","args":{}}),
        )
        .await;
        let mut got = vec![];
        for _ in 0..2 {
            match tokio::time::timeout(Duration::from_millis(1300), raw_recv(&mut ws, &mut s2))
                .await
            {
                Ok(Some(v)) => got.push(v),
                _ => break,
            }
        }
        assert!(
            got.iter().all(|v| v["t"] != json!("evt")),
            "an event reached a session that never attached: {got:?}"
        );
    }
}

// ------------------------------------------------------------------- L2

#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_stops_reading_is_cut_by_the_send_timeout() {
    let t = Tuning {
        send_timeout: Duration::from_secs(1),
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    raw_send(&mut ws, &mut s, json!({"t":"attach","on":true})).await;
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["t"], json!("pong"));
    let big = json!({"pad": "x".repeat(50_000)});
    let t0 = Instant::now();
    while h.host.socket_count() == 1 && t0.elapsed() < Duration::from_secs(40) {
        h.host.publish_event("downloads:changed", &big);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(
        h.host.socket_count(),
        0,
        "a socket that nobody reads is still held"
    );
    drop(ws);
}

#[tokio::test(flavor = "multi_thread")]
async fn revocation_and_turning_off_end_a_socket_even_while_a_send_is_blocked() {
    let t = Tuning {
        send_timeout: Duration::from_secs(60),
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    raw_send(&mut ws, &mut s, json!({"t":"attach","on":true})).await;
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["t"], json!("pong"));
    // Fill the pipe until the host's send blocks (it stops taking events).
    let big = json!({"pad": "x".repeat(50_000)});
    for _ in 0..3000 {
        h.host.publish_event("downloads:changed", &big);
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert_eq!(h.host.socket_count(), 1);
    h.host.revoke_device(&c.identity.device_id()).unwrap();
    wait_until(
        "the revoked socket to go although its send was blocked",
        || h.host.socket_count() == 0,
    )
    .await;
    drop(ws);

    // The same for turning remote control off.
    let c2 = new_controller().await;
    pair(&h, &c2, Role::Full).await;
    let (mut ws, mut s) = raw_session(&c2, &h, &h.id()).await;
    raw_send(&mut ws, &mut s, json!({"t":"attach","on":true})).await;
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["t"], json!("pong"));
    for _ in 0..3000 {
        h.host.publish_event("downloads:changed", &big);
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    h.host.configure(None).await;
    wait_until("the socket to go when remote control is turned off", || {
        h.host.socket_count() == 0
    })
    .await;
    drop(ws);
}

// ------------------------------------------------------- M2, L3, L6: kept links

struct Flaky {
    fail_first: u32,
    calls: AtomicU32,
    message: &'static str,
}

#[async_trait::async_trait]
impl Dispatcher for Flaky {
    fn knows(&self, cmd: &str) -> bool {
        KNOWN.contains(&cmd)
    }
    async fn call(&self, _c: Caller, _cmd: &str, _args: Value) -> Result<Value, String> {
        if self.calls.fetch_add(1, Ordering::SeqCst) < self.fail_first {
            Err(self.message.into())
        } else {
            Ok(json!({"queued": 1, "skipped": 0, "deferred": false}))
        }
    }
}

fn retry_tuning() -> Tuning {
    Tuning {
        retry_base: Duration::from_millis(100),
        retry_max: Duration::from_millis(200),
        ..tuning()
    }
}

async fn kept_with(d: Arc<Flaky>) -> (H, C) {
    let h = start_host_with_dispatcher(retry_tuning(), d, free_port()).await;
    let c = new_controller_with(retry_tuning()).await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    let r = c
        .ctl
        .invoke(
            &h.id(),
            "add_links_text",
            add_args("https://rapidgator.net/file/abc"),
        )
        .await
        .unwrap();
    assert_eq!(r["deferred"], json!(true));
    (h, c)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_request_the_host_fails_once_is_retried_and_delivered() {
    let d = Arc::new(Flaky {
        fail_first: 1,
        calls: AtomicU32::new(0),
        message: "Not logged in to Rapidgator",
    });
    let (h, c) = kept_with(d.clone()).await;
    h.host.configure(Some(h.port)).await;
    wait_until("the retry", || d.calls.load(Ordering::SeqCst) == 2).await;
    wait_until("nothing kept", || {
        c.ctl.list_hosts().unwrap()[0].pending_links == 0
    })
    .await;
    assert_eq!(c.ctl.list_hosts().unwrap()[0].pending_error, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_request_the_host_keeps_failing_is_dropped_after_five_tries_with_its_error() {
    let d = Arc::new(Flaky {
        fail_first: 100,
        calls: AtomicU32::new(0),
        message: "No Rapidgator link found",
    });
    let (h, c) = kept_with(d.clone()).await;
    h.host.configure(Some(h.port)).await;
    // Kept through the first failures.
    wait_until("a first failed delivery", || {
        d.calls.load(Ordering::SeqCst) >= 1
    })
    .await;
    assert_eq!(
        c.ctl.list_hosts().unwrap()[0].pending_links,
        1,
        "kept after a failure"
    );
    wait_until("dropped", || {
        c.ctl.list_hosts().unwrap()[0].pending_links == 0
    })
    .await;
    assert_eq!(d.calls.load(Ordering::SeqCst), 5, "five deliveries");
    let hosts = c.ctl.list_hosts().unwrap();
    assert_eq!(
        hosts[0].pending_error.as_deref(),
        Some("No Rapidgator link found")
    );
    assert!(c.notes.named("remote:hosts").len() >= 2);
    let before = c.notes.named("remote:hosts").len();
    c.ctl.dismiss_pending_error(&h.id());
    assert_eq!(c.ctl.list_hosts().unwrap()[0].pending_error, None);
    assert!(
        c.notes.named("remote:hosts").len() > before,
        "a change of pendingError is announced"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_request_for_a_host_that_removed_this_device_is_dropped_with_the_reason() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    c.ctl
        .invoke(&h.id(), "add_links_text", add_args("x"))
        .await
        .unwrap();
    h.store.remove_device(&c.identity.device_id()).unwrap();
    h.host.configure(Some(h.port)).await;
    wait_until("dropped", || {
        c.ctl.list_hosts().unwrap()[0].pending_links == 0
    })
    .await;
    let e = c.ctl.list_hosts().unwrap()[0]
        .pending_error
        .clone()
        .unwrap();
    assert!(e.contains("no longer accepts this device"), "{e}");
    assert_eq!(h.disp.adds.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn kept_requests_that_expired_are_reported_when_dropped() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    c.store
        .add_pending(&PendingRecord {
            host_id: h.id(),
            request_id: "0000000000000000000000000000000a".into(),
            args: add_args("https://rapidgator.net/file/1 and https://rapidgator.net/file/2"),
            made_at: mydownloader_remote::util::now() - 8 * 86400,
        })
        .unwrap();
    c.ctl.deliver_now();
    wait_until("expired", || {
        c.ctl.list_hosts().unwrap()[0].pending_links == 0
    })
    .await;
    assert_eq!(
        c.ctl.list_hosts().unwrap()[0].pending_error.as_deref(),
        Some("2 links could not be delivered within 7 days and were dropped")
    );
}

// ------------------------------------------------------------------- L5

struct Slow {
    started: Mutex<Vec<Instant>>,
    finished: AtomicUsize,
}

#[async_trait::async_trait]
impl Dispatcher for Slow {
    fn knows(&self, cmd: &str) -> bool {
        KNOWN.contains(&cmd)
    }
    async fn call(&self, _c: Caller, _cmd: &str, _args: Value) -> Result<Value, String> {
        self.started.lock().unwrap().push(Instant::now());
        tokio::time::sleep(Duration::from_millis(1200)).await;
        self.finished.fetch_add(1, Ordering::SeqCst);
        Ok(json!({"queued": 1, "skipped": 0, "deferred": false}))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn remembered_request_ids_are_capped_per_device() {
    let t = Tuning {
        max_request_ids: 20,
        messages_per_minute: 10_000,
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    for i in 0..50u32 {
        let mut a = add_args("x");
        a["requestId"] = json!(format!("{i:032x}"));
        raw_send(
            &mut ws,
            &mut s,
            json!({"t":"req","id":i,"cmd":"add_links_text","args":a}),
        )
        .await;
        raw_recv(&mut ws, &mut s).await.unwrap();
    }
    assert!(
        h.store.request_count() <= 20,
        "{} ids remembered",
        h.store.request_count()
    );
    assert_eq!(h.disp.adds.load(Ordering::SeqCst), 50);
    // The newest are still remembered, the oldest are not.
    let mut a = add_args("x");
    a["requestId"] = json!(format!("{:032x}", 49));
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":100,"cmd":"add_links_text","args":a}),
    )
    .await;
    raw_recv(&mut ws, &mut s).await.unwrap();
    assert_eq!(
        h.disp.adds.load(Ordering::SeqCst),
        50,
        "the newest id is still answered from memory"
    );
    let mut a = add_args("x");
    a["requestId"] = json!(format!("{:032x}", 0));
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":101,"cmd":"add_links_text","args":a}),
    )
    .await;
    raw_recv(&mut ws, &mut s).await.unwrap();
    assert_eq!(
        h.disp.adds.load(Ordering::SeqCst),
        51,
        "the oldest id was forgotten"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn one_controllers_slow_request_does_not_hold_up_anothers_and_a_revoke_leaves_no_ids() {
    let d = Arc::new(Slow {
        started: Mutex::new(vec![]),
        finished: AtomicUsize::new(0),
    });
    let h = start_host_with_dispatcher(tuning(), d.clone(), free_port()).await;
    let a = new_controller().await;
    let b = new_controller().await;
    pair(&h, &a, Role::AddOnly).await;
    pair(&h, &b, Role::AddOnly).await;
    let (mut wa, mut sa) = raw_session(&a, &h, &h.id()).await;
    let (mut wb, mut sb) = raw_session(&b, &h, &h.id()).await;
    let mut args = add_args("x");
    args["requestId"] = json!("000000000000000000000000000000aa");
    raw_send(
        &mut wa,
        &mut sa,
        json!({"t":"req","id":1,"cmd":"add_links_text","args":args}),
    )
    .await;
    wait_until("A's request to start", || {
        !d.started.lock().unwrap().is_empty()
    })
    .await;
    // A is revoked while its request runs.
    h.host.revoke_device(&a.identity.device_id()).unwrap();
    // B is not held up by A's request, whatever it carries.
    let mut args = add_args("y");
    args["requestId"] = json!("000000000000000000000000000000bb");
    let t0 = Instant::now();
    raw_send(
        &mut wb,
        &mut sb,
        json!({"t":"req","id":1,"cmd":"add_links_text","args":args}),
    )
    .await;
    assert_eq!(raw_recv(&mut wb, &mut sb).await.unwrap()["ok"], json!(true));
    assert!(
        t0.elapsed() < Duration::from_millis(1900),
        "B waited for A: {:?}",
        t0.elapsed()
    );
    wait_until("both finished", || d.finished.load(Ordering::SeqCst) >= 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    // When A's request finished, nothing of it was stored.
    assert_eq!(h.store.request_count(), 1, "only B's id is remembered");
}

// ------------------------------------------------------------------- L4

#[tokio::test(flavor = "multi_thread")]
async fn an_address_in_the_tailnet_range_on_another_interface_is_not_used() {
    use mydownloader_remote::mem::{MemHostStore, MemSecrets};
    use mydownloader_remote::{Host, Identity};
    let identity = Arc::new(Identity::load_or_create(Arc::new(MemSecrets::default())).unwrap());
    let ip: IpAddr = "100.64.0.1".parse().unwrap();
    let src = Arc::new(FixedInterfaces(Mutex::new(vec![IfAddr::new("eth0", ip)])));
    let host = Host::new(
        identity,
        Arc::new(MemHostStore::default()),
        Arc::new(MockDisp::default()),
        Arc::new(Notes::default()),
        tuning(),
        src,
        "Desk".into(),
    );
    host.configure(Some(free_port())).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let st = host.status();
    assert_eq!(st.state, ListenState::NoTailnet, "{st:?}");
    assert!(st.addresses.is_empty());
    assert!(host.start_pairing(Role::Full).is_err());
}

// ------------------------------------------------------------------- N1

#[tokio::test(flavor = "multi_thread")]
async fn four_addresses_holding_silent_sockets_cannot_lock_the_owner_out() {
    let h = start_host_with(Tuning::default_for_pairing_tests(), loopback(), free_port()).await;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (s2, port) = (stop.clone(), h.port);
    let attacker = tokio::spawn(async move {
        let mut held: Vec<TcpStream> = vec![];
        while !s2.load(Ordering::SeqCst) {
            held.retain(open_now);
            for a in ["127.0.0.2", "127.0.0.3", "127.0.0.4", "127.0.0.5"] {
                for _ in 0..8 {
                    if let Ok(Ok(s)) = tokio::time::timeout(Duration::from_millis(200), async {
                        let sock = TcpSocket::new_v4().unwrap();
                        sock.bind(format!("{a}:0").parse().unwrap()).unwrap();
                        sock.connect(format!("127.0.0.1:{port}").parse().unwrap())
                            .await
                    })
                    .await
                    {
                        held.push(s);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    // Ten pairings from the owner's own address while the four addresses
    // hold all 32 slots again and again: every one goes through.
    let t0 = Instant::now();
    for n in 0..10 {
        let c = new_controller().await;
        let r = tokio::time::timeout(Duration::from_secs(3), async {
            let offer = h.host.start_pairing(Role::Full).unwrap();
            c.ctl.pair_with_host(&offer.code, "Phone").await
        })
        .await;
        assert!(matches!(r, Ok(Ok(_))), "pairing {n} failed: {r:?}");
    }
    assert!(t0.elapsed() < Duration::from_secs(20));
    stop.store(true, Ordering::SeqCst);
    attacker.await.unwrap();
}

trait PairingTuning {
    fn default_for_pairing_tests() -> Tuning;
}

impl PairingTuning for Tuning {
    /// The shipped limits for sockets before the upgrade.
    fn default_for_pairing_tests() -> Tuning {
        Tuning {
            pre_upgrade_timeout: Tuning::default().pre_upgrade_timeout,
            ..tuning()
        }
    }
}

// ------------------------------------------------------------------- N3

#[tokio::test(flavor = "multi_thread")]
async fn a_token_without_the_key_cannot_cut_the_owners_session_by_opening_sockets() {
    let d = Arc::new(Slow {
        started: Mutex::new(vec![]),
        finished: AtomicUsize::new(0),
    });
    let h = start_host_with_dispatcher(tuning(), d.clone(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let token = c.identity.access_token(&h.id()).unwrap();
    c.ctl
        .invoke(&h.id(), "get_host_info", json!({}))
        .await
        .unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (s2, port) = (stop.clone(), h.port);
    let thief = tokio::spawn(async move {
        let mut keep = std::collections::VecDeque::new();
        while !s2.load(Ordering::SeqCst) {
            for _ in 0..4 {
                if let Ok(w) = raw_connect(port, Some(&token), None).await {
                    keep.push_back(w);
                }
                while keep.len() > 4 {
                    keep.pop_front();
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    });
    // Long requests (1.2 s each, on the session the thief cannot get) across
    // the churn: none is cut.
    for n in 0..3 {
        let r = c.ctl.invoke(&h.id(), "list_packages", json!({})).await;
        assert!(r.is_ok(), "request {n} was cut: {r:?}");
    }
    stop.store(true, Ordering::SeqCst);
    thief.await.unwrap();
    assert_eq!(
        d.started.lock().unwrap().len(),
        4,
        "the first call and three requests"
    );
}

// ------------------------------------------------------------------- N2

struct Selective {
    calls: AtomicU32,
}

#[async_trait::async_trait]
impl Dispatcher for Selective {
    fn knows(&self, cmd: &str) -> bool {
        KNOWN.contains(&cmd)
    }
    async fn call(&self, _c: Caller, _cmd: &str, args: Value) -> Result<Value, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if args["text"].as_str().is_some_and(|t| t.contains("bad")) {
            Err("host says no".into())
        } else {
            Ok(json!({"queued": 1, "skipped": 0, "deferred": false}))
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_delivery_in_the_same_pass_does_not_wipe_the_reason_something_was_dropped() {
    let t = Tuning {
        max_failed_deliveries: 1,
        ..tuning()
    };
    let d = Arc::new(Selective {
        calls: AtomicU32::new(0),
    });
    let h = start_host_with_dispatcher(t.clone(), d.clone(), free_port()).await;
    let c = new_controller_with(t).await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    let now = mydownloader_remote::util::now();
    // The good one is older: it is delivered first, then the bad one is dropped.
    for (rid, text, age) in [
        (
            "0000000000000000000000000000000a",
            "https://rapidgator.net/file/bad",
            10,
        ),
        (
            "0000000000000000000000000000000b",
            "https://rapidgator.net/file/good",
            100,
        ),
    ] {
        c.store
            .add_pending(&PendingRecord {
                host_id: h.id(),
                request_id: rid.into(),
                args: add_args(text),
                made_at: now - age,
            })
            .unwrap();
    }
    h.host.configure(Some(h.port)).await;
    wait_until("both gone", || {
        c.ctl.list_hosts().unwrap()[0].pending_links == 0
    })
    .await;
    assert_eq!(d.calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        c.ctl.list_hosts().unwrap()[0].pending_error.as_deref(),
        Some("host says no")
    );
    // A later clean delivery does not hide it: only dismissing clears it.
    c.ctl
        .invoke(
            &h.id(),
            "add_links_text",
            add_args("https://rapidgator.net/file/good2"),
        )
        .await
        .unwrap();
    h.host.configure(None).await;
    c.ctl
        .invoke(
            &h.id(),
            "add_links_text",
            add_args("https://rapidgator.net/file/good3"),
        )
        .await
        .unwrap();
    h.host.configure(Some(h.port)).await;
    wait_until("delivered", || {
        c.ctl.list_hosts().unwrap()[0].pending_links == 0
    })
    .await;
    assert_eq!(
        c.ctl.list_hosts().unwrap()[0].pending_error.as_deref(),
        Some("host says no"),
        "a later delivery keeps the notice of what was dropped"
    );
    c.ctl.dismiss_pending_error(&h.id());
    assert_eq!(c.ctl.list_hosts().unwrap()[0].pending_error, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_request_and_a_delivery_in_one_pass_keep_the_expiry_message() {
    let d = Arc::new(Selective {
        calls: AtomicU32::new(0),
    });
    let h = start_host_with_dispatcher(tuning(), d.clone(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    let now = mydownloader_remote::util::now();
    for (rid, text, age) in [
        (
            "0000000000000000000000000000000a",
            "https://rapidgator.net/file/old",
            8 * 86400,
        ),
        (
            "0000000000000000000000000000000b",
            "https://rapidgator.net/file/new",
            10,
        ),
    ] {
        c.store
            .add_pending(&PendingRecord {
                host_id: h.id(),
                request_id: rid.into(),
                args: add_args(text),
                made_at: now - age,
            })
            .unwrap();
    }
    h.host.configure(Some(h.port)).await;
    wait_until("delivered", || d.calls.load(Ordering::SeqCst) == 1).await;
    wait_until("none kept", || {
        c.ctl.list_hosts().unwrap()[0].pending_links == 0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        c.ctl.list_hosts().unwrap()[0].pending_error.as_deref(),
        Some("1 link could not be delivered within 7 days and was dropped")
    );
}

// ------------------------------------------------------------------- M5, the rest

#[tokio::test(flavor = "multi_thread")]
async fn a_request_waiting_on_a_path_that_died_fails_in_seconds_and_links_are_kept() {
    let t = Tuning {
        busy_ping_after: Duration::from_millis(400),
        busy_pong_deadline: Duration::from_millis(500),
        handshake_timeout: Duration::from_secs(1),
        request_timeout: Duration::from_secs(60),
        long_request_timeout: Duration::from_secs(60),
        stale_after: Duration::from_secs(600),
        ..tuning()
    };
    let h = start_host_with(t.clone(), loopback(), free_port()).await;
    let c = new_controller_with(t).await;
    pair(&h, &c, Role::Full).await;
    let (pport, frozen, _acc) = freezable_proxy(h.port).await;
    let mut rec = c.store.host(&h.id()).unwrap().unwrap();
    rec.port = pport;
    c.store.update_host(&rec).unwrap();
    c.ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap();
    // The path dies right after: the connection is recent, not "quiet".
    frozen.store(true, Ordering::SeqCst);
    c.store.update_host(&rec).unwrap();
    let t0 = Instant::now();
    let r = tokio::time::timeout(
        Duration::from_secs(15),
        c.ctl.invoke(&h.id(), "list_packages", json!({})),
    )
    .await
    .expect("not the 60 s request timeout");
    assert!(r.is_err(), "{r:?}");
    assert!(t0.elapsed() < Duration::from_secs(8), "{:?}", t0.elapsed());
    // add_links_text in the same situation is kept.
    frozen.store(false, Ordering::SeqCst);
    c.ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap();
    c.store.update_host(&rec).unwrap();
    frozen.store(true, Ordering::SeqCst);
    let r = tokio::time::timeout(
        Duration::from_secs(15),
        c.ctl.invoke(&h.id(), "add_links_text", add_args("x")),
    )
    .await
    .expect("not the 60 s request timeout")
    .unwrap();
    assert_eq!(r["deferred"], json!(true));
    assert_eq!(c.ctl.list_hosts().unwrap()[0].pending_links, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_times_out_does_not_fail_the_others_on_the_connection() {
    let t = Tuning {
        request_timeout: Duration::from_millis(500),
        ..tuning()
    };
    let d = Arc::new(Slow {
        started: Mutex::new(vec![]),
        finished: AtomicUsize::new(0),
    });
    let h = start_host_with_dispatcher(t.clone(), d.clone(), free_port()).await;
    let c = new_controller_with(t).await;
    pair(&h, &c, Role::Full).await;
    c.ctl.invoke(&h.id(), "get_host_info", json!({})).await.ok();
    let id = h.id();
    let (a, b) = tokio::join!(
        c.ctl.invoke(&id, "list_packages", json!({})),
        c.ctl.invoke(&id, "add_links_text", add_args("x")),
    );
    assert!(
        a.unwrap_err().contains("in time"),
        "the short request timed out"
    );
    let b = b.unwrap();
    assert_eq!(
        b["queued"],
        json!(1),
        "the other request was not failed: {b:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn forgetting_a_host_forgets_the_failed_deliveries_being_waited_out() {
    let d = Arc::new(Flaky {
        fail_first: 100,
        calls: AtomicU32::new(0),
        message: "no",
    });
    // (the default retry times: after a failure the request waits a minute)
    let h = start_host_with_dispatcher(tuning(), d.clone(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    c.ctl
        .invoke(
            &h.id(),
            "add_links_text",
            add_args("https://rapidgator.net/file/x"),
        )
        .await
        .unwrap();
    h.host.configure(Some(h.port)).await;
    wait_until("a failed delivery", || c.ctl.retries_waiting() == 1).await;
    c.ctl.forget_host(&h.id()).unwrap();
    assert_eq!(c.ctl.retries_waiting(), 0);
}
