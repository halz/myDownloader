//! The protocol end to end over loopback sockets (the test-only bind):
//! pairing, sessions, roles, revocation, kept links and the listener rules.

mod common;

use common::*;
use futures_util::SinkExt;
use mydownloader_remote::util::{b64, rand_bytes, unb64};
use mydownloader_remote::wire::{self, Hello1};
use mydownloader_remote::{
    ControllerStore, DeviceKind, HostStore, ListenState, PendingRecord, Role, Tuning, MSG_ADD_ONLY,
    MSG_NOT_ALLOWED, REMOTE_DENIED,
};
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

fn code_json(code: &str) -> Value {
    serde_json::from_slice(&unb64(code.strip_prefix("mydl1:").unwrap()).unwrap()).unwrap()
}

fn with_field(code: &str, field: &str, v: Value) -> String {
    let mut j = code_json(code);
    j[field] = v;
    format!("mydl1:{}", b64(&serde_json::to_vec(&j).unwrap()))
}

fn add_args(text: &str) -> Value {
    json!({"text": text, "destDir": null, "packageName": null, "sourceUrl": null})
}

// ------------------------------------------------------------- pairing

#[tokio::test]
async fn pairing_with_the_offer_text_then_a_session_works() {
    let h = start_host().await;
    let c = new_controller().await;
    let host = pair(&h, &c, Role::Full).await;
    assert_eq!(host.name, "Desk");
    assert_eq!(host.role, Role::Full);
    assert_eq!(host.id, h.id());

    let devs = h.host.list_devices().unwrap();
    assert_eq!(devs.len(), 1);
    assert_eq!(devs[0].name, "Phone");
    assert_eq!(devs[0].kind, DeviceKind::Android);
    assert_eq!(devs[0].id, c.identity.device_id());
    // Only the hash of the access token is kept on the host.
    let token = c.identity.access_token(&h.id()).unwrap();
    let rec = h.store.device(&devs[0].id).unwrap().unwrap();
    assert_ne!(rec.token_hash.to_vec(), token.as_bytes().to_vec());
    assert_eq!(rec.public_key, *c.identity.keys().public());
    assert!(!h.host.pairing_open(), "one success ends the offer");

    let r = c
        .ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap();
    assert_eq!(r, json!([]));
    c.ctl
        .invoke(&h.id(), "pause_items", json!({"ids": [1, 2]}))
        .await
        .unwrap();
    assert_eq!(h.disp.calls_of("pause_items"), vec![json!({"ids":[1,2]})]);
    let hosts = c.ctl.list_hosts().unwrap();
    assert!(hosts[0].online);
}

#[tokio::test]
async fn a_wrong_psk_pairs_nothing() {
    let h = start_host().await;
    let c = new_controller().await;
    let offer = offer_of(&h, Role::Full);
    let j = code_json(&offer.code);
    let bad = with_field(&offer.code, "psk", json!(b64(&rand_bytes::<32>())));
    let e = c.ctl.pair_with_host(&bad, "Phone").await.unwrap_err();
    assert!(e.contains("Pairing failed"), "{e}");
    for secret in [
        j["psk"].as_str().unwrap(),
        j["token"].as_str().unwrap(),
        &bad,
    ] {
        assert!(!e.contains(secret));
    }
    // The host never listed the device: it cannot tell a wrong PSK from the
    // message alone, so it stores nothing before the controller proves it.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(h.host.list_devices().unwrap().is_empty());
    assert!(c.ctl.list_hosts().unwrap().is_empty());
    assert!(c.identity.access_token(&h.id()).is_none());
}

#[tokio::test]
async fn an_expired_offer_is_refused_by_both_sides() {
    let t = Tuning {
        pairing_ttl: Duration::from_secs(1),
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let c = new_controller().await;
    let offer = offer_of(&h, Role::Full);
    let token = code_json(&offer.code)["token"]
        .as_str()
        .unwrap()
        .to_string();
    tokio::time::sleep(Duration::from_millis(2200)).await;
    // The controller reads the expiry.
    let e = c
        .ctl
        .pair_with_host(&offer.code, "Phone")
        .await
        .unwrap_err();
    assert!(e.contains("expired"), "{e}");
    // The host does not accept the token any more either.
    assert_eq!(
        raw_connect(h.port, Some(&token), None).await.err(),
        Some(401)
    );
    assert!(h.host.list_devices().unwrap().is_empty());
}

#[tokio::test]
async fn a_used_offer_cannot_pair_a_second_device() {
    let h = start_host().await;
    let c1 = new_controller().await;
    let c2 = new_controller().await;
    let offer = offer_of(&h, Role::Full);
    c1.ctl.pair_with_host(&offer.code, "One").await.unwrap();
    let e = c2.ctl.pair_with_host(&offer.code, "Two").await.unwrap_err();
    assert!(e.contains("expired or was already used"), "{e}");
    assert_eq!(h.host.list_devices().unwrap().len(), 1);
}

#[tokio::test]
async fn five_failures_end_the_offer() {
    let h = start_host().await;
    let c = new_controller().await;
    let offer = offer_of(&h, Role::Full);
    let bad = with_field(&offer.code, "psk", json!(b64(&rand_bytes::<32>())));
    for _ in 0..5 {
        assert!(c.ctl.pair_with_host(&bad, "Phone").await.is_err());
    }
    wait_until("the offer to end", || !h.host.pairing_open()).await;
    // Even the right code is useless now.
    assert!(c.ctl.pair_with_host(&offer.code, "Phone").await.is_err());
    assert!(h.host.list_devices().unwrap().is_empty());
}

#[tokio::test]
async fn four_failures_do_not_end_the_offer() {
    let h = start_host().await;
    let c = new_controller().await;
    let offer = offer_of(&h, Role::Full);
    let bad = with_field(&offer.code, "psk", json!(b64(&rand_bytes::<32>())));
    for _ in 0..4 {
        assert!(c.ctl.pair_with_host(&bad, "Phone").await.is_err());
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(h.host.pairing_open());
    c.ctl.pair_with_host(&offer.code, "Phone").await.unwrap();
}

#[tokio::test]
async fn an_offer_with_a_foreign_address_is_refused_by_the_controller() {
    let h = start_host().await;
    let c = new_controller().await;
    let offer = offer_of(&h, Role::Full);
    let bad = with_field(&offer.code, "addresses", json!(["192.168.1.20"]));
    let e = c.ctl.pair_with_host(&bad, "Phone").await.unwrap_err();
    assert!(e.contains("outside the tailnet"), "{e}");
}

#[tokio::test]
async fn pairing_again_replaces_the_device_and_its_old_token() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    let old = c.identity.access_token(&h.id()).unwrap();
    let host = pair(&h, &c, Role::Full).await;
    assert_eq!(host.role, Role::Full);
    assert_eq!(h.host.list_devices().unwrap().len(), 1);
    assert_ne!(c.identity.access_token(&h.id()).unwrap(), old);
    assert_eq!(raw_connect(h.port, Some(&old), None).await.err(), Some(401));
}

// ------------------------------------------------------------- sessions

#[tokio::test]
async fn a_message_larger_than_60000_bytes_travels_in_chunks_both_ways() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let r = c
        .ctl
        .invoke(&h.id(), "big_echo", json!({"n": 400_000}))
        .await
        .unwrap();
    assert_eq!(r.as_str().unwrap().len(), 400_000);
    let big = "a".repeat(150_000);
    c.ctl
        .invoke(&h.id(), "add_links_text", add_args(&big))
        .await
        .unwrap();
    let got = h.disp.calls_of("add_links_text");
    assert_eq!(got[0]["text"].as_str().unwrap().len(), 150_000);
}

#[tokio::test]
async fn an_add_only_controller_may_call_only_its_two_commands() {
    let h = start_host().await;
    let c = new_controller().await;
    let host = pair(&h, &c, Role::AddOnly).await;
    assert_eq!(host.role, Role::AddOnly);
    for cmd in ["list_packages", "pause_items", "big_echo"] {
        let e = c.ctl.invoke(&h.id(), cmd, json!({})).await.unwrap_err();
        assert_eq!(e, MSG_ADD_ONLY, "{cmd}");
    }
    assert_eq!(h.disp.total(), 0, "nothing ran");
    c.ctl
        .invoke(&h.id(), "get_host_info", json!({}))
        .await
        .unwrap();
    c.ctl
        .invoke(&h.id(), "add_links_text", add_args("x"))
        .await
        .unwrap();
    assert_eq!(h.disp.total(), 2);
    // Straight over a hand-made session too: the check is the host's.
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":9,"cmd":"list_packages","args":{}}),
    )
    .await;
    let r = raw_recv(&mut ws, &mut s).await.unwrap();
    assert_eq!(r["ok"], json!(false));
    assert_eq!(r["error"], json!(MSG_ADD_ONLY));
    assert_eq!(h.disp.total(), 2);
}

#[tokio::test]
async fn every_denied_command_is_refused_remotely_whatever_the_role() {
    let h = start_host().await;
    let full = new_controller().await;
    let add = new_controller().await;
    pair(&h, &full, Role::Full).await;
    pair(&h, &add, Role::AddOnly).await;
    for c in [&full, &add] {
        let (mut ws, mut s) = raw_session(c, &h, &h.id()).await;
        let mut id = 0;
        let mut names: Vec<String> = REMOTE_DENIED.iter().map(|s| s.to_string()).collect();
        // Spellings of denied names are no command at all.
        for c in ["login", "logout", "set_ai_key"] {
            names.push(c.to_uppercase());
            names.push(format!(" {c}"));
            names.push(format!("{c} "));
            names.push(format!("{c}\0"));
            names.push(format!("{c}\n"));
            names.push(format!("{c}/../login"));
        }
        for cmd in names {
            id += 1;
            raw_send(
                &mut ws,
                &mut s,
                json!({"t":"req","id":id,"cmd":cmd,"args":{}}),
            )
            .await;
            let r = raw_recv(&mut ws, &mut s).await.unwrap();
            assert_eq!(r["ok"], json!(false), "{cmd:?}");
            let e = r["error"].as_str().unwrap();
            assert!(e == MSG_NOT_ALLOWED || e == MSG_ADD_ONLY, "{cmd:?}: {e}");
            assert!(!r.to_string().contains("SECRET"));
        }
    }
    assert_eq!(
        h.disp.total(),
        0,
        "no denied command reached the dispatcher"
    );
    // The controller refuses them before sending, too.
    for cmd in REMOTE_DENIED {
        assert_eq!(
            full.ctl.invoke(&h.id(), cmd, json!({})).await.unwrap_err(),
            MSG_NOT_ALLOWED
        );
    }
}

#[tokio::test]
async fn the_role_always_comes_from_the_hosts_list() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":1,"cmd":"pause_items","args":{"ids":[1]}}),
    )
    .await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["ok"], json!(true));
    // Changed behind the session's back (no 0x07 yet): the next request is
    // judged by the list, not by what the session started with.
    h.store
        .update_device(&c.identity.device_id(), "Phone", Role::AddOnly)
        .unwrap();
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":2,"cmd":"pause_items","args":{"ids":[1]}}),
    )
    .await;
    let r = raw_recv(&mut ws, &mut s).await.unwrap();
    assert_eq!(r["error"], json!(MSG_ADD_ONLY));
    assert_eq!(h.disp.calls_of("pause_items").len(), 1);
}

// ---------------------------------------------------------- revocation

#[tokio::test]
async fn a_revoked_controller_is_refused_at_the_socket_and_its_session_closed() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    c.ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap();
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":1,"cmd":"list_packages","args":{}}),
    )
    .await;
    assert!(raw_recv(&mut ws, &mut s).await.is_some());
    let token = c.identity.access_token(&h.id()).unwrap();
    let before = h.disp.total();

    h.host.revoke_device(&c.identity.device_id()).unwrap();

    // The open session gets 0x07 and its socket is closed.
    let m = recv_bin(&mut ws).await.expect("a closed message");
    assert_eq!(m, vec![wire::T_CLOSED]);
    assert!(is_closed(&mut ws).await);
    // The token opens nothing any more.
    assert_eq!(
        raw_connect(h.port, Some(&token), None).await.err(),
        Some(401)
    );
    // (the controller notices the closed session a moment later)
    wait_until("the controller to see the close", || {
        !c.ctl.list_hosts().unwrap()[0].online
    })
    .await;
    let e = c
        .ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap_err();
    assert!(e.contains("no longer accepts"), "{e}");
    assert_eq!(h.disp.total(), before);
    assert!(h.host.list_devices().unwrap().is_empty());
}

#[tokio::test]
async fn the_host_drops_a_listed_out_device_even_on_an_open_socket() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    // Removed from the list without the host's own revoke: the socket stays.
    h.store.remove_device(&c.identity.device_id()).unwrap();
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":1,"cmd":"list_packages","args":{}}),
    )
    .await;
    let r = raw_recv(&mut ws, &mut s).await.unwrap();
    assert_eq!(r["error"], json!(MSG_NOT_ALLOWED));
    assert_eq!(h.disp.total(), 0);
}

#[tokio::test]
async fn a_role_change_closes_the_session_and_the_next_one_has_the_new_role() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    c.ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap();
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    let dev = c.identity.device_id();
    let d = h
        .host
        .update_device(&dev, "Phone 2", Role::AddOnly)
        .unwrap();
    assert_eq!(d.role, Role::AddOnly);
    assert_eq!(d.name, "Phone 2");
    assert_eq!(recv_bin(&mut ws).await.unwrap(), vec![wire::T_CLOSED]);
    // The old session is gone on the host: more traffic on it closes the socket.
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert!(is_closed(&mut ws).await);
    // The controller's own session was dropped and the next gets the new role.
    wait_until("the controller to see the close", || {
        !c.ctl.list_hosts().unwrap()[0].online
    })
    .await;
    let e = c
        .ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e, MSG_ADD_ONLY);
    c.ctl
        .invoke(&h.id(), "get_host_info", json!({}))
        .await
        .unwrap();
    assert_eq!(c.ctl.list_hosts().unwrap()[0].role, Role::AddOnly);
}

// ---------------------------------------------- sockets and the wire

#[tokio::test]
async fn sockets_without_a_token_with_a_wrong_token_or_with_an_origin_are_refused() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let token = c.identity.access_token(&h.id()).unwrap();
    assert_eq!(raw_connect(h.port, None, None).await.err(), Some(401));
    assert_eq!(
        raw_connect(h.port, Some("nope"), None).await.err(),
        Some(401)
    );
    assert_eq!(
        raw_connect(h.port, Some(&b64(&rand_bytes::<32>())), None)
            .await
            .err(),
        Some(401)
    );
    // A browser's request carries an Origin, whatever the token.
    for o in ["https://example.com", "null", "http://127.0.0.1"] {
        assert_eq!(
            raw_connect(h.port, Some(&token), Some(o)).await.err(),
            Some(403),
            "{o}"
        );
    }
    // Control: the same token without an Origin works.
    assert!(raw_connect(h.port, Some(&token), None).await.is_ok());
    assert_eq!(h.disp.total(), 0);
}

#[tokio::test]
async fn a_valid_token_with_another_devices_key_gets_no_session() {
    let h = start_host().await;
    let a = new_controller().await;
    let thief = new_controller().await;
    pair(&h, &a, Role::Full).await;
    let token = a.identity.access_token(&h.id()).unwrap();
    // The thief has A's token but its own static key.
    let mut ws = raw_connect(h.port, Some(&token), None)
        .await
        .expect("upgrade is allowed");
    let mut hs =
        wire::kk_initiator(thief.identity.keys(), h.identity.keys().public(), &h.id()).unwrap();
    let hello = Hello1 {
        name: "x".into(),
        kind: DeviceKind::Desktop,
        app: "0".into(),
    };
    let m1 = wire::hs_write(&mut hs, &serde_json::to_vec(&hello).unwrap()).unwrap();
    ws.send(Message::Binary(wire::with_type(wire::T_HS1, &m1).into()))
        .await
        .unwrap();
    assert!(recv_bin(&mut ws).await.is_none(), "no answer");
    assert!(is_closed(&mut ws).await);
    assert_eq!(h.disp.total(), 0);
}

#[tokio::test]
async fn a_pairing_token_cannot_open_a_session() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let offer = offer_of(&h, Role::Full);
    let token = code_json(&offer.code)["token"]
        .as_str()
        .unwrap()
        .to_string();
    let mut ws = raw_connect(h.port, Some(&token), None)
        .await
        .expect("a pairing socket");
    let mut hs =
        wire::kk_initiator(c.identity.keys(), h.identity.keys().public(), &h.id()).unwrap();
    let hello = Hello1 {
        name: "x".into(),
        kind: DeviceKind::Desktop,
        app: "0".into(),
    };
    let m1 = wire::hs_write(&mut hs, &serde_json::to_vec(&hello).unwrap()).unwrap();
    ws.send(Message::Binary(wire::with_type(wire::T_HS1, &m1).into()))
        .await
        .unwrap();
    assert!(recv_bin(&mut ws).await.is_none());
    assert!(is_closed(&mut ws).await);
}

#[tokio::test]
async fn a_tampered_ciphertext_is_dropped_and_ends_the_socket() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    let req = serde_json::to_vec(&json!({"t":"req","id":1,"cmd":"pause_items","args":{"ids":[1]}}))
        .unwrap();
    let mut msg = s.seal(&req).unwrap().remove(0);
    let n = msg.len();
    msg[n - 3] ^= 0x40;
    ws.send(Message::Binary(msg.into())).await.unwrap();
    assert!(recv_bin(&mut ws).await.is_none(), "no answer to a forgery");
    assert!(is_closed(&mut ws).await);
    assert_eq!(h.disp.total(), 0);
}

#[tokio::test]
async fn unknown_and_misplaced_message_types_end_the_socket_silently() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    for first in [0x04u8, 0x09, 0x06, 0x02] {
        let (mut ws, _s) = raw_session(&c, &h, &h.id()).await;
        ws.send(Message::Binary(vec![first, 1, 2, 3].into()))
            .await
            .unwrap();
        assert!(recv_bin(&mut ws).await.is_none());
        assert!(is_closed(&mut ws).await, "{first:#x}");
    }
    // A text message is not our protocol either.
    let (mut ws, _s) = raw_session(&c, &h, &h.id()).await;
    ws.send(Message::Text("{\"t\":\"req\"}".into()))
        .await
        .unwrap();
    assert!(is_closed(&mut ws).await);
}

#[tokio::test]
async fn the_newest_socket_of_a_token_wins_and_the_oldest_is_closed() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let token = c.identity.access_token(&h.id()).unwrap();
    let mut socks = vec![];
    for _ in 0..4 {
        socks.push(
            raw_connect(h.port, Some(&token), None)
                .await
                .expect("within the cap"),
        );
    }
    // A fifth is accepted; the first one goes.
    socks.push(
        raw_connect(h.port, Some(&token), None)
            .await
            .expect("the newest wins"),
    );
    assert!(
        is_closed(&mut socks[0]).await,
        "the oldest socket was closed"
    );
    wait_until("four sockets", || h.host.socket_count() == 4).await;
    assert!(
        !is_closed_quickly(&mut socks[4]).await,
        "the newest is open"
    );
}

async fn is_closed_quickly(ws: &mut Ws) -> bool {
    use futures_util::StreamExt;
    matches!(
        tokio::time::timeout(Duration::from_millis(300), ws.next()).await,
        Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_))))
    )
}

#[tokio::test]
async fn a_socket_over_the_message_rate_is_closed() {
    let t = Tuning {
        messages_per_minute: 30,
        ..tuning()
    };
    let h = start_host_with(t, loopback(), free_port()).await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    for _ in 0..60 {
        if ws
            .send(Message::Binary(
                s.seal(br#"{"t":"ping"}"#).unwrap().remove(0).into(),
            ))
            .await
            .is_err()
        {
            break;
        }
    }
    assert!(is_closed(&mut ws).await);
}

// ------------------------------------------------- request ids, kept links

#[tokio::test]
async fn a_request_id_sent_again_adds_nothing_twice() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let rid = "00112233445566778899aabbccddeeff";
    let mut args = add_args("book one");
    args["requestId"] = json!(rid);

    // The answer is lost: the controller sends and drops the connection.
    {
        let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
        raw_send(
            &mut ws,
            &mut s,
            json!({"t":"req","id":1,"cmd":"add_links_text","args":args}),
        )
        .await;
        wait_until("the first add", || h.disp.adds.load(Ordering::SeqCst) == 1).await;
    }
    // Sent again on a new session: the first result comes back, nothing is added.
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":1,"cmd":"add_links_text","args":args}),
    )
    .await;
    let r = raw_recv(&mut ws, &mut s).await.unwrap();
    assert_eq!(r["ok"], json!(true));
    assert_eq!(r["result"]["queued"], json!(1));
    assert_eq!(h.disp.adds.load(Ordering::SeqCst), 1);
    // The id is not passed on to the command.
    assert!(h.disp.calls_of("add_links_text")[0]
        .get("requestId")
        .is_none());
    // Another id is another request; a malformed one is refused.
    args["requestId"] = json!("ffeeddccbbaa99887766554433221100");
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":2,"cmd":"add_links_text","args":args}),
    )
    .await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["ok"], json!(true));
    assert_eq!(h.disp.adds.load(Ordering::SeqCst), 2);
    args["requestId"] = json!("short");
    raw_send(
        &mut ws,
        &mut s,
        json!({"t":"req","id":3,"cmd":"add_links_text","args":args}),
    )
    .await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["ok"], json!(false));
    assert_eq!(h.disp.adds.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn links_for_an_unreachable_host_are_kept_and_delivered_once_it_is_back() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    assert!(!c.ctl.probe(&h.id()).await);

    let r = c
        .ctl
        .invoke(&h.id(), "add_links_text", add_args("Moon Garden vol.1"))
        .await
        .unwrap();
    assert_eq!(r, json!({"queued": 0, "skipped": 0, "deferred": true}));
    assert_eq!(c.ctl.list_hosts().unwrap()[0].pending_links, 1);
    assert_eq!(h.disp.adds.load(Ordering::SeqCst), 0);

    h.host.configure(Some(h.port)).await;
    wait_until("delivery", || h.disp.adds.load(Ordering::SeqCst) == 1).await;
    wait_until("the kept request to be cleared", || {
        c.ctl.list_hosts().unwrap()[0].pending_links == 0
    })
    .await;
    let got = h.disp.calls_of("add_links_text");
    assert_eq!(got.len(), 1, "delivered once");
    assert_eq!(got[0]["text"], json!("Moon Garden vol.1"));
    let n = h.notes.wait_for("remote:links-added", |_| true).await;
    assert_eq!(n["from"], json!("Phone"));
    assert_eq!(n["queued"], json!(1));
}

#[tokio::test]
async fn a_kept_request_older_than_seven_days_is_dropped_not_sent() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    let now = mydownloader_remote::util::now();
    for (rid, age, text) in [
        ("0000000000000000000000000000000a", 8 * 86400, "old"),
        ("0000000000000000000000000000000b", 6 * 86400, "recent"),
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
    c.ctl.deliver_now();
    wait_until("the recent one", || h.disp.adds.load(Ordering::SeqCst) == 1).await;
    wait_until("the queue to empty", || {
        c.store.pending_count(&h.id()).unwrap() == 0
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let got = h.disp.calls_of("add_links_text");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["text"], json!("recent"));
}

#[tokio::test]
async fn a_refused_kept_request_is_not_kept_forever() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    c.ctl
        .invoke(&h.id(), "add_links_text", add_args("x"))
        .await
        .unwrap();
    // The host removed the device while it was away.
    h.store.remove_device(&c.identity.device_id()).unwrap();
    h.host.configure(Some(h.port)).await;
    // The token is no good any more: the request stays until it ages out,
    // but nothing is added.
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(h.disp.adds.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn bad_arguments_for_add_links_text_are_not_kept() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    h.host.configure(None).await;
    assert!(c
        .ctl
        .invoke(&h.id(), "add_links_text", json!({"text": 5}))
        .await
        .is_err());
    assert!(c
        .ctl
        .invoke(&h.id(), "add_links_text", json!("x"))
        .await
        .is_err());
    assert_eq!(c.ctl.list_hosts().unwrap()[0].pending_links, 0);
}

// ----------------------------------------------- presence and reconnect

#[tokio::test]
async fn presence_follows_the_host_and_an_attached_screen_reconnects() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    assert!(!c.ctl.list_hosts().unwrap()[0].online, "nothing sent yet");
    c.ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .unwrap();
    assert!(c.ctl.list_hosts().unwrap()[0].online);

    // Events arrive while a screen operates the host.
    c.ctl.attach(Some(&h.id())).await.unwrap();
    for _ in 0..40 {
        h.host.publish_event("downloads:changed", &Value::Null);
        if !c.notes.named("remote:event").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ev = c.notes.named("remote:event");
    assert_eq!(ev[0]["hostId"], json!(h.id()));
    assert_eq!(ev[0]["name"], json!("downloads:changed"));

    // The host goes away.
    h.host.configure(None).await;
    wait_until("offline", || !c.ctl.list_hosts().unwrap()[0].online).await;
    assert!(c
        .ctl
        .invoke(&h.id(), "list_packages", json!({}))
        .await
        .is_err());

    // And comes back: the screen's connection is made again by itself.
    c.notes.0.lock().unwrap().clear();
    h.host.configure(Some(h.port)).await;
    wait_until("back online", || c.ctl.list_hosts().unwrap()[0].online).await;
    for _ in 0..60 {
        h.host.publish_event("downloads:changed", &Value::Null);
        if !c.notes.named("remote:event").is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no event after the reconnect");
}

#[tokio::test]
async fn progress_is_merged_to_one_event_a_second_and_local_events_are_not_forwarded() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    c.ctl.attach(Some(&h.id())).await.unwrap();
    // Wait for the attach to arrive.
    for _ in 0..40 {
        h.host.publish_event("downloads:changed", &Value::Null);
        if !c.notes.named("remote:event").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    c.notes.0.lock().unwrap().clear();
    for i in 0..100u32 {
        h.host.publish_event(
            "downloads:progress",
            &json!({"items":[{"id":1,"downloaded":i,"speed":1,"state":"downloading"},{"id":2,"downloaded":i*2,"speed":1,"state":"downloading"}],"totalSpeed":i}),
        );
    }
    h.host.publish_event("remote:devices", &Value::Null);
    h.host.publish_event("share:received", &json!({"text":"x"}));
    tokio::time::sleep(Duration::from_millis(2600)).await;
    let ev = c.notes.named("remote:event");
    let progress: Vec<&Value> = ev
        .iter()
        .filter(|e| e["name"] == "downloads:progress")
        .collect();
    assert!(
        !progress.is_empty() && progress.len() <= 3,
        "{} events",
        progress.len()
    );
    let last = progress.last().unwrap()["payload"].clone();
    let item1 = last["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == 1)
        .unwrap();
    assert_eq!(item1["downloaded"], json!(99));
    // (a stray `downloads:changed` from the wait loop above may still arrive)
    assert!(
        ev.iter()
            .all(|e| e["name"] == "downloads:progress" || e["name"] == "downloads:changed"),
        "{ev:?}"
    );
}

// ------------------------------------------------------------- listener

#[tokio::test]
async fn the_host_binds_only_filtered_addresses() {
    // With the loopback switch: only 127.0.0.1 of a mixed list.
    let port = free_port();
    let all: Vec<std::net::IpAddr> = ["0.0.0.0", "192.168.1.9", "127.0.0.1", "::", "fe80::1"]
        .iter()
        .map(|s| s.parse().unwrap())
        .collect();
    let h = start_host_with(tuning(), all.clone(), port).await;
    assert_eq!(h.host.status().addresses, vec!["127.0.0.1".to_string()]);
    drop(h);

    // Without it: nothing is bound, whatever the machine has.
    let port = free_port();
    let strict = Tuning {
        allow_loopback: false,
        ..tuning()
    };
    let h = start_host_with_no_wait(strict, all, port).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let st = h.host.status();
    assert_eq!(st.state, ListenState::NoTailnet);
    assert!(st.addresses.is_empty());
    assert!(
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err(),
        "nothing listens"
    );
    assert!(h.host.start_pairing(Role::Full).is_err());
}

async fn start_host_with_no_wait(t: Tuning, addrs: Vec<std::net::IpAddr>, port: u16) -> H {
    use mydownloader_remote::mem::{MemHostStore, MemSecrets};
    use mydownloader_remote::{FixedAddresses, Host, Identity};
    use std::sync::{Arc, Mutex};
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
    H {
        host,
        store,
        identity,
        disp,
        notes,
        addrs,
        port,
    }
}

#[tokio::test]
async fn addresses_that_appear_and_disappear_are_bound_and_released() {
    let port = free_port();
    let h = start_host_with_no_wait(tuning(), vec![], port).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.host.status().state, ListenState::NoTailnet);
    assert!(h.host.start_pairing(Role::Full).is_err());
    assert!(h.notes.named("remote:status").len() <= 2);

    *h.addrs.0.lock().unwrap() = loopback();
    h.wait_listening().await;
    assert!(h.host.start_pairing(Role::Full).is_ok());
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok());

    h.addrs.0.lock().unwrap().clear();
    wait_until("released", || {
        h.host.status().state == ListenState::NoTailnet
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err());
}

#[tokio::test]
async fn a_port_in_use_is_reported_as_an_error() {
    let blocker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = blocker.local_addr().unwrap().port();
    let h = start_host_with_no_wait(tuning(), loopback(), port).await;
    wait_until("error state", || {
        h.host.status().state == ListenState::Error
    })
    .await;
    assert!(h.host.status().error.unwrap().contains("Cannot listen"));
}

#[tokio::test]
async fn nothing_secret_is_in_the_hosts_device_listing_or_events() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let token = c.identity.access_token(&h.id()).unwrap();
    let listing = serde_json::to_string(&h.host.list_devices().unwrap()).unwrap();
    assert!(!listing.contains(&token));
    let notes = format!("{:?}", h.notes.0.lock().unwrap());
    assert!(!notes.contains(&token));
    let cnotes = format!("{:?}", c.notes.0.lock().unwrap());
    assert!(!cnotes.contains(&token));
    assert!(!format!("{:?}", c.ctl.list_hosts().unwrap()).contains(&token));
}

#[tokio::test]
async fn remote_and_share_events_are_never_forwarded_by_the_host() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::Full).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    raw_send(&mut ws, &mut s, json!({"t":"attach","on":true})).await;
    // The attach is a message of its own: a ping answered means it was handled.
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["t"], json!("pong"));
    h.host.publish_event("remote:devices", &Value::Null);
    h.host
        .publish_event("remote:status", &json!({"state":"off"}));
    h.host.publish_event("share:received", &json!({"text":"x"}));
    h.host.publish_event("downloads:changed", &Value::Null);
    let e = raw_recv(&mut ws, &mut s).await.unwrap();
    assert_eq!(e["t"], json!("evt"));
    assert_eq!(
        e["name"],
        json!("downloads:changed"),
        "the first forwarded event"
    );
}

#[tokio::test]
async fn a_pairing_request_whose_device_id_is_not_its_key_is_refused() {
    use mydownloader_remote::keys::DeviceKeys;
    let h = start_host().await;
    let offer = offer_of(&h, Role::Full);
    let j = code_json(&offer.code);
    let token = j["token"].as_str().unwrap();
    let psk: [u8; 32] = unb64(j["psk"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let mine = DeviceKeys::generate();
    let victim = DeviceKeys::generate();
    let mut ws = raw_connect(h.port, Some(token), None)
        .await
        .expect("pairing socket");
    let mut hs = wire::pair_initiator(&mine, h.identity.keys().public(), &h.id(), &psk).unwrap();
    // Right PSK and key, but claiming another device's id.
    let req = wire::PairRequest {
        name: "Evil".into(),
        kind: DeviceKind::Android,
        device_id: victim.device_id(),
        app: "0".into(),
    };
    let m1 = wire::hs_write(&mut hs, &serde_json::to_vec(&req).unwrap()).unwrap();
    ws.send(Message::Binary(wire::with_type(wire::T_PAIR1, &m1).into()))
        .await
        .unwrap();
    assert!(recv_bin(&mut ws).await.is_none(), "no answer");
    assert!(is_closed(&mut ws).await);
    assert!(h.host.list_devices().unwrap().is_empty());
}

#[tokio::test]
async fn only_the_attached_hosts_events_are_delivered_and_detaching_stops_them() {
    let h1 = start_host().await;
    let h2 = start_host().await;
    let c = new_controller().await;
    pair(&h1, &c, Role::Full).await;
    pair(&h2, &c, Role::Full).await;
    // Nothing attached: nothing delivered, even with sessions open.
    c.ctl
        .invoke(&h1.id(), "list_packages", json!({}))
        .await
        .unwrap();
    c.ctl
        .invoke(&h2.id(), "list_packages", json!({}))
        .await
        .unwrap();
    for _ in 0..5 {
        h1.host.publish_event("downloads:changed", &Value::Null);
        h2.host.publish_event("downloads:changed", &Value::Null);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(c.notes.named("remote:event").is_empty());

    async fn events_from(c: &C, a: &H, b: &H) -> Vec<String> {
        c.notes.0.lock().unwrap().clear();
        for _ in 0..30 {
            a.host
                .publish_event("downloads:changed", &json!({"from": "a"}));
            b.host
                .publish_event("downloads:changed", &json!({"from": "b"}));
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let mut ids: Vec<String> = c
            .notes
            .named("remote:event")
            .iter()
            .map(|e| e["hostId"].as_str().unwrap().to_string())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }
    c.ctl.attach(Some(&h1.id())).await.unwrap();
    assert_eq!(events_from(&c, &h1, &h2).await, vec![h1.id()]);
    // Switching detaches the previous host.
    c.ctl.attach(Some(&h2.id())).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(events_from(&c, &h1, &h2).await, vec![h2.id()]);
    // None: this PC; nothing is delivered.
    c.ctl.attach(None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(events_from(&c, &h1, &h2).await.is_empty());
    assert!(c.ctl.attach(Some("nobody")).await.is_err());
}

#[tokio::test]
async fn an_add_only_controller_gets_no_events_and_the_clipboard_is_never_forwarded() {
    let h = start_host().await;
    let c = new_controller().await;
    pair(&h, &c, Role::AddOnly).await;
    let (mut ws, mut s) = raw_session(&c, &h, &h.id()).await;
    raw_send(&mut ws, &mut s, json!({"t":"attach","on":true})).await;
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["t"], json!("pong"));
    h.host.publish_event("downloads:changed", &Value::Null);
    h.host.publish_event(
        "downloads:package-completed",
        &json!({"name":"secret title"}),
    );
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert_eq!(
        raw_recv(&mut ws, &mut s).await.unwrap()["t"],
        json!("pong"),
        "no event came first"
    );

    // A full controller gets events but never the host's clipboard.
    let f = new_controller().await;
    pair(&h, &f, Role::Full).await;
    let (mut ws, mut s) = raw_session(&f, &h, &h.id()).await;
    raw_send(&mut ws, &mut s, json!({"t":"attach","on":true})).await;
    raw_send(&mut ws, &mut s, json!({"t":"ping"})).await;
    assert_eq!(raw_recv(&mut ws, &mut s).await.unwrap()["t"], json!("pong"));
    h.host
        .publish_event("clipboard:links", &json!({"text":"private"}));
    h.host.publish_event("downloads:changed", &Value::Null);
    let e = raw_recv(&mut ws, &mut s).await.unwrap();
    assert_eq!(e["name"], json!("downloads:changed"));
}

#[tokio::test]
async fn inspecting_a_code_shows_what_it_pairs_with_and_nothing_secret() {
    let h = start_host().await;
    let offer = offer_of(&h, Role::AddOnly);
    let j = code_json(&offer.code);
    let info = mydownloader_remote::offer::inspect(
        &offer.code,
        mydownloader_remote::util::now(),
        &tuning(),
    )
    .unwrap();
    assert_eq!(info.host_id, h.id());
    assert_eq!(info.host_name, "Desk");
    assert_eq!(info.role, Role::AddOnly);
    assert_eq!(info.addresses, vec!["127.0.0.1".to_string()]);
    assert_eq!(info.port, h.port);
    assert_eq!(info.expires_at, offer.expires_at);
    let shown = serde_json::to_string(&info).unwrap();
    assert!(
        !shown.contains(j["token"].as_str().unwrap())
            && !shown.contains(j["psk"].as_str().unwrap())
    );
    // Reading a code is not using it.
    assert!(h.host.pairing_open());
    assert!(mydownloader_remote::offer::inspect("junk", 0, &tuning()).is_err());
    assert!(mydownloader_remote::offer::inspect(
        &offer.code,
        mydownloader_remote::util::now() + 100_000,
        &tuning()
    )
    .unwrap_err()
    .contains("expired"));
}
