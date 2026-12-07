//! The app side of remote control against a real engine on the mock
//! Rapidgator server: two in-process apps over loopback, the dispatcher and
//! the browser-extension endpoint.

#[path = "../../crates/core/tests/common/mod.rs"]
mod common;

use common::*;
use mydownloader_core::*;
use mydownloader_lib::commands::{Ctx, Late};
use mydownloader_lib::remote_app::{spawn_event_bridge, RemoteApp};
use mydownloader_remote::mem::MemSecrets;
use mydownloader_remote::{
    Caller, FixedAddresses, Notifier, Role, Tuning, MSG_ADD_ONLY, MSG_NOT_ALLOWED,
};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Default)]
struct Notes(Mutex<Vec<(String, Value)>>);

impl Notifier for Notes {
    fn emit(&self, name: &str, payload: Value) {
        self.0.lock().unwrap().push((name.to_string(), payload));
    }
}

impl Notes {
    fn named(&self, n: &str) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|(k, _)| k == n)
            .map(|(_, v)| v.clone())
            .collect()
    }
}

struct App {
    env: Env,
    ctx: Ctx,
    notes: Arc<Notes>,
}

fn tuning() -> Tuning {
    Tuning {
        allow_loopback: true,
        recheck: Duration::from_millis(100),
        connect_timeout: Duration::from_secs(2),
        handshake_timeout: Duration::from_secs(5),
        request_timeout: Duration::from_secs(30),
        long_request_timeout: Duration::from_secs(60),
        ping_interval: Duration::from_millis(500),
        pending_interval: Duration::from_millis(200),
        backoff_min: Duration::from_millis(100),
        backoff_max: Duration::from_millis(400),
        ..Tuning::default()
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn app(login: bool) -> App {
    let env = setup(Opts {
        login,
        tweak: Some(Box::new(|s| {
            s.package_subfolder = false;
            s.auto_extract = false;
        })),
        ..Default::default()
    })
    .await;
    let notes = Arc::new(Notes::default());
    let late = Arc::new(Late::default());
    let remote = RemoteApp::new(
        &env.core,
        Arc::new(MemSecrets::default()),
        notes.clone(),
        tuning(),
        Arc::new(FixedAddresses(Mutex::new(vec!["127.0.0.1"
            .parse()
            .unwrap()]))),
        late.clone(),
        late.clone(),
    );
    let ctx = Ctx {
        core: env.core.clone(),
        remote: remote.clone(),
        app: None,
        notifier: notes.clone(),
    };
    late.set(ctx.clone());
    spawn_event_bridge(&env.core, remote);
    App { env, ctx, notes }
}

impl App {
    async fn cmd(&self, cmd: &str, args: Value) -> Result<Value, String> {
        self.ctx.dispatch(Caller::Local, cmd, args).await
    }

    async fn turn_on(&self, ext: bool) -> (u16, u16) {
        let (lp, ep) = (free_port(), free_port());
        self.cmd(
            "set_remote_config",
            json!({"config": {"enabled": true, "listenPort": lp, "deviceName": "Desk PC", "deviceId": "ignored",
                              "extensionEnabled": ext, "extensionPort": ep}}),
        )
        .await
        .unwrap();
        for _ in 0..100 {
            let st = self.cmd("get_remote_status", json!({})).await.unwrap();
            if st["state"] == json!("listening") {
                return (lp, ep);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("not listening");
    }

    async fn pair_to(&self, host: &App, role: &str) -> String {
        let offer = host
            .cmd("start_pairing", json!({"role": role}))
            .await
            .unwrap();
        let h = self
            .cmd(
                "pair_with_host",
                json!({"code": offer["code"], "name": "Laptop"}),
            )
            .await
            .unwrap();
        h["id"].as_str().unwrap().to_string()
    }

    async fn wait_for(&self, what: &str, f: impl Fn(&App) -> bool) {
        let t = Instant::now();
        while !f(self) {
            assert!(t.elapsed() < Duration::from_secs(25), "timeout: {what}");
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }
}

fn link(id: &str, name: &str) -> String {
    format!("https://rapidgator.net/file/{id}/{name}.html")
}

#[tokio::test]
async fn a_real_command_runs_on_the_host_through_a_remote_session() {
    let host = app(true).await;
    let ctl = app(false).await;
    host.env
        .mock
        .state
        .add_file("9001", "Moon Garden 第01巻.zip", payload(3000, 1));
    host.env
        .mock
        .state
        .add_file("9002", "Moon Garden 第02巻.zip", payload(3000, 2));
    host.turn_on(false).await;
    ctl.turn_on(false).await;
    let host_id = ctl.pair_to(&host, "full").await;

    // The controller is listed on the host, the host on the controller.
    let devs = host.cmd("list_devices", json!({})).await.unwrap();
    assert_eq!(devs[0]["name"], json!("Laptop"));
    assert_eq!(devs[0]["role"], json!("full"));
    let hosts = ctl.cmd("list_hosts", json!({})).await.unwrap();
    assert_eq!(hosts[0]["id"], json!(host_id));
    assert_eq!(hosts[0]["name"], json!("Desk PC"));

    // add_links_text runs on the host, with the host's account and engine.
    let text = format!("{}\n{}", link("9001", "a"), link("9002", "b"));
    let r = ctl
        .cmd(
            "remote_invoke",
            json!({"hostId": host_id, "cmd": "add_links_text",
                   "args": {"text": text, "destDir": null, "packageName": "Garden", "sourceUrl": null}}),
        )
        .await
        .unwrap();
    assert_eq!(r, json!({"queued": 2, "skipped": 0, "deferred": false}));
    let n = host.notes.named("remote:links-added");
    assert_eq!(n.len(), 1);
    assert_eq!(n[0]["from"], json!("Laptop"));
    assert_eq!(n[0]["queued"], json!(2));
    host.env.wait_state("9001", ItemState::Completed).await;
    host.env.wait_state("9002", ItemState::Completed).await;
    assert!(host.env.dest().join("Moon Garden 第01巻.zip").exists());
    assert!(
        ctl.env.items().is_empty(),
        "the controller downloaded nothing"
    );

    // list_packages through the session is the host's own list.
    let remote_list = ctl
        .cmd(
            "remote_invoke",
            json!({"hostId": host_id, "cmd": "list_packages", "args": {}}),
        )
        .await
        .unwrap();
    let local_list = host.cmd("list_packages", json!({})).await.unwrap();
    assert_eq!(remote_list, local_list);
    assert_eq!(remote_list[0]["name"], json!("Garden"));
    assert_eq!(remote_list[0]["items"].as_array().unwrap().len(), 2);

    // get_host_info is allowed for everyone and describes the host.
    let info = ctl
        .cmd(
            "remote_invoke",
            json!({"hostId": host_id, "cmd": "get_host_info", "args": null}),
        )
        .await
        .unwrap();
    assert_eq!(info["name"], json!("Desk PC"));
    assert_eq!(info["defaultDestDir"], json!(host.env.dest_str()));

    // Events of the host reach the screen that operates it, once attached.
    ctl.cmd("remote_attach", json!({"hostId": host_id}))
        .await
        .unwrap();
    host.env
        .mock
        .state
        .add_file("9003", "Moon Garden 第03巻.zip", payload(3000, 3));
    host.cmd("add_package", json!({"name": "x", "destDir": host.env.dest_str(), "password": null,
        "links": [{"url": link("9003", "c"), "fileId": "9003", "name": "Moon Garden 第03巻.zip", "size": 3000}],
        "autoStart": true, "packageSubfolder": false})).await.unwrap();
    ctl.wait_for("a remote:event", |a| {
        a.notes
            .named("remote:event")
            .iter()
            .any(|e| e["hostId"] == json!(host_id) && e["name"] == json!("downloads:changed"))
    })
    .await;
}

#[tokio::test]
async fn an_item_is_paused_remotely() {
    let host = app(true).await;
    let ctl = app(false).await;
    host.env
        .mock
        .state
        .chunk_delay_ms
        .store(40, std::sync::atomic::Ordering::SeqCst);
    host.env
        .mock
        .state
        .add_file("9101", "Tide Songs 第01巻.zip", payload(3_000_000, 5));
    host.turn_on(false).await;
    ctl.turn_on(false).await;
    let host_id = ctl.pair_to(&host, "full").await;
    ctl.cmd(
        "remote_invoke",
        json!({"hostId": host_id, "cmd": "add_links_text",
               "args": {"text": link("9101", "a"), "destDir": null, "packageName": null, "sourceUrl": null}}),
    )
    .await
    .unwrap();
    let it = host.env.wait_state("9101", ItemState::Downloading).await;
    ctl.cmd(
        "remote_invoke",
        json!({"hostId": host_id, "cmd": "pause_items", "args": {"ids": [it.id]}}),
    )
    .await
    .unwrap();
    host.env.wait_state("9101", ItemState::Paused).await;
    // And the controller sees it the same way.
    let list = ctl
        .cmd(
            "remote_invoke",
            json!({"hostId": host_id, "cmd": "list_packages", "args": {}}),
        )
        .await
        .unwrap();
    assert_eq!(list[0]["items"][0]["state"], json!("paused"));
}

#[tokio::test]
async fn the_dispatcher_refuses_remote_callers_a_second_time() {
    let host = app(true).await;
    // Straight into the dispatcher, as a remote caller.
    for cmd in mydownloader_remote::REMOTE_DENIED {
        for role in [Role::Full, Role::AddOnly] {
            let e = host
                .ctx
                .dispatch(Caller::Remote(role), cmd, json!({}))
                .await
                .unwrap_err();
            assert_eq!(e, MSG_NOT_ALLOWED, "{cmd}");
        }
    }
    let e = host
        .ctx
        .dispatch(Caller::Remote(Role::AddOnly), "list_packages", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e, MSG_ADD_ONLY);
    assert!(host
        .ctx
        .dispatch(Caller::Remote(Role::Full), "list_packages", json!({}))
        .await
        .is_ok());
    // Nothing was changed by the refused calls.
    assert!(host.env.core.get_account().logged_in);
    assert_eq!(
        host.env.core.get_ai_key_status(),
        AiKeyStatus {
            anthropic: false,
            openai_compatible: false
        }
    );
}

#[tokio::test]
async fn my_files_may_be_browsed_remotely_but_not_by_an_add_only_controller() {
    let host = app(true).await;
    let r = host
        .ctx
        .dispatch(
            Caller::Remote(Role::Full),
            "browse_folder",
            json!({"folderId": null, "page": 1, "sortColumn": "name", "sortDirection": "asc"}),
        )
        .await;
    // (whatever the engine answers, it was not refused as a remote call)
    if let Err(e) = r {
        assert_ne!(e, MSG_NOT_ALLOWED);
        assert_ne!(e, MSG_ADD_ONLY);
    }
    let e = host
        .ctx
        .dispatch(Caller::Remote(Role::AddOnly), "browse_folder", json!({}))
        .await
        .unwrap_err();
    assert_eq!(e, MSG_ADD_ONLY);
}

#[tokio::test]
async fn inspect_pairing_code_and_remote_attach_work_without_secrets() {
    let host = app(true).await;
    let ctl = app(false).await;
    host.turn_on(false).await;
    let offer = host
        .cmd("start_pairing", json!({"role": "addOnly"}))
        .await
        .unwrap();
    // Controller side, even before it is switched on: nothing is contacted.
    let info = ctl
        .cmd("inspect_pairing_code", json!({"code": offer["code"]}))
        .await
        .unwrap();
    assert_eq!(info["hostName"], json!("Desk PC"));
    assert_eq!(info["role"], json!("addOnly"));
    assert_eq!(info["addresses"], json!(["127.0.0.1"]));
    assert_eq!(info["expiresAt"], offer["expiresAt"]);
    assert_eq!(info["hostId"].as_str().unwrap().len(), 26);
    let shown = info.to_string();
    let raw = String::from_utf8(
        mydownloader_remote::util::unb64(
            offer["code"]
                .as_str()
                .unwrap()
                .strip_prefix("mydl1:")
                .unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let j: Value = serde_json::from_str(&raw).unwrap();
    assert!(
        !shown.contains(j["token"].as_str().unwrap())
            && !shown.contains(j["psk"].as_str().unwrap())
    );
    assert!(
        !info.as_object().unwrap().contains_key("token")
            && !info.as_object().unwrap().contains_key("psk")
    );
    assert!(host
        .cmd("list_devices", json!({}))
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    assert!(ctl
        .cmd("inspect_pairing_code", json!({"code": "mydl1:garbage"}))
        .await
        .is_err());
    // Both are local-only.
    for cmd in ["inspect_pairing_code", "remote_attach"] {
        let e = host
            .ctx
            .dispatch(Caller::Remote(Role::Full), cmd, json!({}))
            .await
            .unwrap_err();
        assert_eq!(e, MSG_NOT_ALLOWED, "{cmd}");
    }
    // Attach: unknown host is an error, null is fine.
    ctl.turn_on(false).await;
    assert!(ctl
        .cmd("remote_attach", json!({"hostId": "nobody"}))
        .await
        .is_err());
    ctl.cmd("remote_attach", json!({"hostId": null}))
        .await
        .unwrap();
}

#[tokio::test]
async fn an_add_only_controller_adds_links_and_nothing_else_on_a_real_host() {
    let host = app(true).await;
    let ctl = app(false).await;
    host.env
        .mock
        .state
        .add_file("9201", "Glass Orchard 第01巻.zip", payload(3000, 1));
    host.turn_on(false).await;
    ctl.turn_on(false).await;
    let host_id = ctl.pair_to(&host, "addOnly").await;
    let e = ctl
        .cmd(
            "remote_invoke",
            json!({"hostId": host_id, "cmd": "list_packages", "args": {}}),
        )
        .await
        .unwrap_err();
    assert_eq!(e, MSG_ADD_ONLY);
    let e = ctl
        .cmd("remote_invoke", json!({"hostId": host_id, "cmd": "login", "args": {"email":"a","password":"b","remember":true}}))
        .await
        .unwrap_err();
    assert_eq!(e, MSG_NOT_ALLOWED);
    let r = ctl
        .cmd("remote_invoke", json!({"hostId": host_id, "cmd": "add_links_text",
            "args": {"text": link("9201", "a"), "destDir": null, "packageName": null, "sourceUrl": null}}))
        .await
        .unwrap();
    assert_eq!(r["queued"], json!(1));
    host.env.wait_state("9201", ItemState::Completed).await;
}

#[tokio::test]
async fn links_kept_for_an_unreachable_host_are_added_when_it_is_back() {
    let host = app(true).await;
    let ctl = app(false).await;
    host.env
        .mock
        .state
        .add_file("9301", "Paper Lanterns 第01巻.zip", payload(3000, 1));
    let (lp, _) = host.turn_on(false).await;
    ctl.turn_on(false).await;
    let host_id = ctl.pair_to(&host, "addOnly").await;
    // The host stops listening.
    host.cmd(
        "set_remote_config",
        json!({"config": {"enabled": false, "listenPort": lp, "deviceName": "Desk PC",
        "deviceId": "", "extensionEnabled": false, "extensionPort": free_port()}}),
    )
    .await
    .unwrap();
    let r = ctl
        .cmd("remote_invoke", json!({"hostId": host_id, "cmd": "add_links_text",
            "args": {"text": link("9301", "a"), "destDir": null, "packageName": null, "sourceUrl": null}}))
        .await
        .unwrap();
    assert_eq!(r, json!({"queued": 0, "skipped": 0, "deferred": true}));
    let hosts = ctl.cmd("list_hosts", json!({})).await.unwrap();
    assert_eq!(hosts[0]["pendingLinks"], json!(1));
    assert!(host.env.items().is_empty());
    // It comes back: the links are added once.
    host.cmd(
        "set_remote_config",
        json!({"config": {"enabled": true, "listenPort": lp, "deviceName": "Desk PC",
        "deviceId": "", "extensionEnabled": false, "extensionPort": free_port()}}),
    )
    .await
    .unwrap();
    host.env.wait_state("9301", ItemState::Completed).await;
    ctl.wait_for("the kept request to be cleared", |a| {
        a.ctx
            .remote
            .list_hosts()
            .map(|h| h[0].pending_links == 0)
            .unwrap_or(false)
    })
    .await;
    assert_eq!(host.env.items().len(), 1);
}

#[tokio::test]
async fn a_revoked_controller_can_do_nothing_further() {
    let host = app(true).await;
    let ctl = app(false).await;
    host.turn_on(false).await;
    ctl.turn_on(false).await;
    let host_id = ctl.pair_to(&host, "full").await;
    ctl.cmd(
        "remote_invoke",
        json!({"hostId": host_id, "cmd": "list_packages", "args": {}}),
    )
    .await
    .unwrap();
    let id = host.cmd("list_devices", json!({})).await.unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    host.cmd("revoke_device", json!({"id": id})).await.unwrap();
    let e = ctl
        .cmd(
            "remote_invoke",
            json!({"hostId": host_id, "cmd": "list_packages", "args": {}}),
        )
        .await
        .unwrap_err();
    assert!(
        e.contains("no longer accepts") || e.contains("lost") || e.contains("could not be reached"),
        "{e}"
    );
    assert_eq!(
        host.cmd("list_devices", json!({})).await.unwrap(),
        json!([])
    );
    // The controller forgets the host.
    ctl.cmd("forget_host", json!({"hostId": host_id}))
        .await
        .unwrap();
    assert_eq!(ctl.cmd("list_hosts", json!({})).await.unwrap(), json!([]));
}

#[tokio::test]
async fn the_remote_settings_are_validated_stored_and_off_by_default() {
    let a = app(false).await;
    let cfg = a.cmd("get_remote_config", json!({})).await.unwrap();
    assert_eq!(cfg["enabled"], json!(false));
    assert_eq!(cfg["listenPort"], json!(47822));
    assert_eq!(cfg["extensionPort"], json!(47821));
    assert_eq!(cfg["extensionEnabled"], json!(false));
    assert_eq!(cfg["deviceId"].as_str().unwrap().len(), 26);
    assert_eq!(
        a.cmd("get_remote_status", json!({})).await.unwrap()["state"],
        json!("off")
    );
    let mut bad = cfg.clone();
    bad["listenPort"] = json!(80);
    assert!(a
        .cmd("set_remote_config", json!({"config": bad}))
        .await
        .is_err());
    let mut bad = cfg.clone();
    bad["extensionPort"] = bad["listenPort"].clone();
    assert!(a
        .cmd("set_remote_config", json!({"config": bad}))
        .await
        .is_err());
    // Off: no pairing offer, no extension code.
    assert!(a
        .cmd("start_pairing", json!({"role": "full"}))
        .await
        .is_err());
    assert!(a.cmd("start_extension_pairing", json!({})).await.is_err());
    let mut ok = cfg.clone();
    ok["deviceName"] = json!("Study");
    ok["deviceId"] = json!("x");
    let saved = a
        .cmd("set_remote_config", json!({"config": ok}))
        .await
        .unwrap();
    assert_eq!(saved["deviceName"], json!("Study"));
    assert_eq!(saved["deviceId"], cfg["deviceId"], "deviceId is ignored");
    let info = a.cmd("get_app_info", json!({})).await.unwrap();
    assert_eq!(
        info,
        json!({"version": env!("CARGO_PKG_VERSION"), "platform": "desktop", "canDownload": true})
    );
    assert_eq!(env!("CARGO_PKG_VERSION"), "0.3.1");
}

#[tokio::test]
async fn every_command_name_is_handled_by_the_dispatcher() {
    let a = app(false).await;
    for cmd in mydownloader_lib::commands::COMMANDS {
        let r = a.ctx.dispatch(Caller::Local, cmd, json!({"__": 1})).await;
        if let Err(e) = r {
            assert_ne!(e, "Unknown command", "{cmd}");
            assert!(!e.contains("__"), "{cmd}: errors do not echo arguments");
        }
    }
    assert_eq!(
        a.ctx
            .dispatch(Caller::Local, "no_such_command", json!({}))
            .await
            .unwrap_err(),
        "Unknown command"
    );
    // Bad arguments say which command and nothing more.
    let e = a
        .cmd("pause_items", json!({"ids": "SECRET-VALUE"}))
        .await
        .unwrap_err();
    assert_eq!(e, "Invalid arguments for pause_items");
}

// ---------------------------------------------------- browser extension

struct Resp {
    status: u16,
    headers: String,
    body: String,
}

async fn http(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, String)],
    body: Option<&[u8]>,
) -> Resp {
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    if let Some(b) = body {
        let _ = s.write_all(b).await;
    }
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    Resp {
        status,
        headers: head.to_ascii_lowercase(),
        body: body.to_string(),
    }
}

fn hdrs(port: u16, origin: &str, token: Option<&str>) -> Vec<(&'static str, String)> {
    let mut h = vec![
        ("Host", format!("127.0.0.1:{port}")),
        ("Origin", origin.to_string()),
        ("Content-Type", "application/json".to_string()),
    ];
    if let Some(t) = token {
        h.push(("Authorization", format!("Bearer {t}")));
    }
    h
}

const CHROME: &str = "chrome-extension://abcdefghijklmnop";

async fn paired_extension(a: &App, port: u16) -> String {
    let c = a.cmd("start_extension_pairing", json!({})).await.unwrap();
    let code = c["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 8);
    let r = http(
        port,
        "POST",
        "/v1/pair",
        &hdrs(port, CHROME, None),
        Some(
            json!({"code": code, "name": "Chrome"})
                .to_string()
                .as_bytes(),
        ),
    )
    .await;
    assert_eq!(r.status, 200, "{}", r.body);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    v["token"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn the_extension_endpoint_checks_host_origin_token_and_body() {
    let a = app(true).await;
    let (_, port) = a.turn_on(true).await;
    let token = paired_extension(&a, port).await;
    let ok = |t: &str| hdrs(port, CHROME, Some(t));

    // Control: a good request works and sends no CORS headers.
    let r = http(port, "POST", "/v1/targets", &ok(&token), Some(b"{}")).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(!r.headers.contains("access-control"), "{}", r.headers);
    assert_eq!(
        serde_json::from_str::<Value>(&r.body).unwrap()[0]["id"],
        json!("local")
    );

    // Wrong Host (DNS rebinding), also with a good token.
    for host in [
        "evil.example",
        "evil.example:80",
        &format!("evil.example:{port}"),
        &format!("127.0.0.1:{}", port.wrapping_add(1)),
        "127.0.0.1",
        "",
    ] {
        let mut h = ok(&token);
        h[0].1 = host.to_string();
        let r = http(port, "POST", "/v1/targets", &h, Some(b"{}")).await;
        assert_eq!(r.status, 403, "host {host:?}");
        assert!(r.body.is_empty());
    }
    let mut h = ok(&token);
    h[0].1 = format!("localhost:{port}");
    assert_eq!(
        http(port, "POST", "/v1/targets", &h, Some(b"{}"))
            .await
            .status,
        200,
        "localhost is allowed"
    );

    // A web page's origin, whatever the token; none; null.
    for o in [
        "https://example.com",
        "http://localhost:3000",
        &format!("http://127.0.0.1:{port}"),
        "null",
        "chrome-extension:/",
        "ftp://x",
    ] {
        for path_method in [("POST", "/v1/targets"), ("POST", "/v1/pair")] {
            let r = http(
                port,
                path_method.0,
                path_method.1,
                &hdrs(port, o, Some(&token)),
                Some(b"{}"),
            )
            .await;
            assert_eq!(r.status, 403, "origin {o}");
        }
    }
    let mut h = ok(&token);
    h.retain(|(k, _)| *k != "Origin");
    assert_eq!(
        http(port, "POST", "/v1/targets", &h, Some(b"{}"))
            .await
            .status,
        403
    );

    // Missing or wrong token.
    assert_eq!(
        http(
            port,
            "POST",
            "/v1/targets",
            &hdrs(port, CHROME, None),
            Some(b"{}")
        )
        .await
        .status,
        403
    );
    assert_eq!(
        http(port, "POST", "/v1/targets", &ok("nope"), Some(b"{}"))
            .await
            .status,
        403
    );
    let mut tampered = token.clone();
    tampered.replace_range(0..1, if token.starts_with('A') { "B" } else { "A" });
    assert_eq!(
        http(port, "POST", "/v1/targets", &ok(&tampered), Some(b"{}"))
            .await
            .status,
        403
    );

    // A token from another origin (another extension, or the same id in Firefox).
    for o in [
        "chrome-extension://zzzzzzzz",
        "moz-extension://abcdefghijklmnop",
    ] {
        let r = http(
            port,
            "POST",
            "/v1/targets",
            &hdrs(port, o, Some(&token)),
            Some(b"{}"),
        )
        .await;
        assert_eq!(r.status, 403, "{o}");
    }

    // Content type and size of a POST.
    let body = json!({"target":"local","text":"nothing","sourceUrl":null}).to_string();
    for ct in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data",
        "",
    ] {
        let mut h = ok(&token);
        h.retain(|(k, _)| *k != "Content-Type");
        if !ct.is_empty() {
            h.push(("Content-Type", ct.to_string()));
        }
        assert_eq!(
            http(port, "POST", "/v1/links", &h, Some(body.as_bytes()))
                .await
                .status,
            403,
            "{ct:?}"
        );
    }
    let big = json!({"target":"local","text":"a".repeat(70 * 1024),"sourceUrl":null}).to_string();
    assert_eq!(
        http(port, "POST", "/v1/links", &ok(&token), Some(big.as_bytes()))
            .await
            .status,
        403
    );
    assert!(a.env.items().is_empty());
    // ... and a body just under the limit gets past the checks (and fails on its content).
    let near = json!({"target":"local","text":"a".repeat(60 * 1024),"sourceUrl":null}).to_string();
    let r = http(
        port,
        "POST",
        "/v1/links",
        &ok(&token),
        Some(near.as_bytes()),
    )
    .await;
    assert_eq!(r.status, 400, "{}", r.body);

    // Unknown paths and methods of an authorised client are plain 404s.
    assert_eq!(
        http(port, "GET", "/v1/nothing", &ok(&token), None)
            .await
            .status,
        404
    );
    assert_eq!(
        http(port, "GET", "/v1/targets", &ok(&token), None)
            .await
            .status,
        404
    );
}

#[tokio::test]
async fn a_pairing_code_works_once_and_wrong_guesses_cannot_end_it() {
    let a = app(true).await;
    let (_, port) = a.turn_on(true).await;
    // (shorter waits than the real 1 s / 10 s)
    a.ctx.remote.ext.set_wrong_delay(Duration::from_millis(60));
    let pair = |code: String| {
        let h = hdrs(port, CHROME, None);
        async move {
            http(
                port,
                "POST",
                "/v1/pair",
                &h,
                Some(
                    json!({"code": code, "name": "Chrome"})
                        .to_string()
                        .as_bytes(),
                ),
            )
            .await
        }
    };
    // A web page cannot pair, even with the right code; the code survives.
    let code = a.cmd("start_extension_pairing", json!({})).await.unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    for o in ["https://example.com", "null", "http://localhost:1"] {
        let r = http(
            port,
            "POST",
            "/v1/pair",
            &hdrs(port, o, None),
            Some(json!({"code": code, "name": "Web"}).to_string().as_bytes()),
        )
        .await;
        assert_eq!(r.status, 403, "{o}");
    }
    assert!(a
        .cmd("list_extensions", json!({}))
        .await
        .unwrap()
        .as_array()
        .unwrap()
        .is_empty());
    // Once.
    assert_eq!(pair(code.clone()).await.status, 200);
    assert_eq!(pair(code.clone()).await.status, 403, "used");
    assert_eq!(
        a.cmd("list_extensions", json!({}))
            .await
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Forged wrong guesses, as many as a local process likes, do not end the
    // code: they only slow the guessing down; the right code still works.
    let code = a.cmd("start_extension_pairing", json!({})).await.unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    for i in 0..12 {
        assert_eq!(pair(format!("WRONG{i:03}")).await.status, 403);
        tokio::time::sleep(Duration::from_millis(70)).await;
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(
        pair(code).await.status,
        200,
        "the code outlived the wrong guesses"
    );
    // The pairing records the origin and a name.
    let list = a.cmd("list_extensions", json!({})).await.unwrap();
    assert_eq!(list[0]["origin"], json!(CHROME));
    assert_eq!(list[0]["name"], json!("Chrome"));
}

#[tokio::test]
async fn extension_links_are_added_here_or_sent_to_a_host_and_a_revoked_token_stops_at_once() {
    let a = app(true).await;
    let host = app(true).await;
    a.env
        .mock
        .state
        .add_file("9401", "Moon Garden 第01巻.zip", payload(3000, 1));
    host.env
        .mock
        .state
        .add_file("9402", "Tide Songs 第01巻.zip", payload(3000, 2));
    let (_, port) = a.turn_on(true).await;
    host.turn_on(false).await;
    let host_id = a.pair_to(&host, "addOnly").await;
    let token = paired_extension(&a, port).await;
    let h = hdrs(port, CHROME, Some(&token));

    let t = http(port, "POST", "/v1/targets", &h, Some(b"{}")).await;
    let t: Value = serde_json::from_str(&t.body).unwrap();
    assert_eq!(
        t[0],
        json!({"id": "local", "name": "Desk PC", "online": true})
    );
    assert_eq!(t[1]["id"], json!(host_id));
    assert_eq!(t[1]["role"], json!("addOnly"));
    assert_eq!(t[1]["online"], json!(true));

    // Local.
    let body =
        json!({"target": "local", "text": link("9401", "a"), "sourceUrl": "https://example.com/p"})
            .to_string();
    let r = http(port, "POST", "/v1/links", &h, Some(body.as_bytes())).await;
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(
        serde_json::from_str::<Value>(&r.body).unwrap(),
        json!({"queued":1,"skipped":0,"deferred":false})
    );
    a.env.wait_state("9401", ItemState::Completed).await;
    let n = a.notes.named("remote:links-added");
    assert_eq!(n.last().unwrap()["from"], json!("Chrome"));

    // To the host.
    let body = json!({"target": host_id, "text": link("9402", "b"), "sourceUrl": null}).to_string();
    let r = http(port, "POST", "/v1/links", &h, Some(body.as_bytes())).await;
    assert_eq!(r.status, 200, "{}", r.body);
    host.env.wait_state("9402", ItemState::Completed).await;
    assert!(a.env.items().iter().all(|i| i.file_id != "9402"));

    // Unknown target and a text without links.
    let body = json!({"target": "nobody", "text": "x", "sourceUrl": null}).to_string();
    assert_eq!(
        http(port, "POST", "/v1/links", &h, Some(body.as_bytes()))
            .await
            .status,
        404
    );
    let body = json!({"target": "local", "text": "no links", "sourceUrl": null}).to_string();
    assert_eq!(
        http(port, "POST", "/v1/links", &h, Some(body.as_bytes()))
            .await
            .status,
        400
    );

    // Revoked: rejected at once.
    let id = a.cmd("list_extensions", json!({})).await.unwrap()[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    a.cmd("revoke_extension", json!({"id": id})).await.unwrap();
    assert_eq!(
        http(port, "POST", "/v1/targets", &h, Some(b"{}"))
            .await
            .status,
        403
    );
    assert!(a.cmd("revoke_extension", json!({"id": id})).await.is_err());
}

#[tokio::test]
async fn the_extension_endpoint_listens_on_loopback_only_and_stops_when_turned_off() {
    let a = app(true).await;
    let (lp, port) = a.turn_on(true).await;
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok());
    // Not on any other local address.
    for ip in if_addrs_v4() {
        if !ip.is_loopback() {
            assert!(
                tokio::time::timeout(
                    Duration::from_secs(2),
                    tokio::net::TcpStream::connect((ip, port))
                )
                .await
                .map(|r| r.is_err())
                .unwrap_or(true),
                "{ip}"
            );
        }
    }
    a.cmd(
        "set_remote_config",
        json!({"config": {"enabled": true, "listenPort": lp, "deviceName": "Desk PC",
        "deviceId": "", "extensionEnabled": false, "extensionPort": port}}),
    )
    .await
    .unwrap();
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err());
    assert!(a.cmd("start_extension_pairing", json!({})).await.is_err());
}

fn if_addrs_v4() -> Vec<std::net::Ipv4Addr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(v) => Some(v),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn wrong_codes_are_held_back_but_the_right_one_is_never_kept_waiting() {
    let a = app(true).await;
    let (_, port) = a.turn_on(true).await;
    let attempt = move |c: String| async move {
        http(
            port,
            "POST",
            "/v1/pair",
            &hdrs(port, CHROME, None),
            Some(json!({"code": c, "name": "Chrome"}).to_string().as_bytes()),
        )
        .await
        .status
    };
    a.cmd("start_extension_pairing", json!({})).await.unwrap();
    // A wrong answer takes a second, and they go one at a time.
    let t0 = Instant::now();
    assert_eq!(attempt("WRONG000".into()).await, 403);
    assert!(
        t0.elapsed() >= Duration::from_millis(900),
        "{:?}",
        t0.elapsed()
    );
    let t0 = Instant::now();
    let (x, y) = tokio::join!(attempt("WRONG001".into()), attempt("WRONG002".into()));
    assert_eq!((x, y), (403, 403));
    assert!(
        t0.elapsed() >= Duration::from_millis(1800),
        "serialized: {:?}",
        t0.elapsed()
    );
    // A process hammering wrong codes in parallel, a few at a time and with
    // a crowd, for as long as it likes ...
    let mut paired = 0;
    for crowd in [4usize, 40] {
        let code = a.cmd("start_extension_pairing", json!({})).await.unwrap()["code"]
            .as_str()
            .unwrap()
            .to_string();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut hammer = vec![];
        for n in 0..crowd {
            let (stop, attempt) = (stop.clone(), attempt);
            hammer.push(tokio::spawn(async move {
                let mut i = 0;
                while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                    attempt(format!("HAMMER{n:02}{i}")).await;
                    i += 1;
                }
            }));
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // ... does not keep the owner's right code waiting or refused.
        let t0 = Instant::now();
        assert_eq!(attempt(code).await, 200, "crowd of {crowd}");
        assert!(
            t0.elapsed() < Duration::from_millis(1000),
            "crowd of {crowd}: {:?}",
            t0.elapsed()
        );
        paired += 1;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        for h in hammer {
            h.abort();
        }
    }
    assert_eq!(
        a.cmd("list_extensions", json!({}))
            .await
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        paired
    );
}

// ------------------------------------------------- pages read for others

struct Internal {
    port: u16,
    hits: Arc<std::sync::atomic::AtomicUsize>,
}

async fn internal_service() -> Internal {
    use axum::response::IntoResponse;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h2 = hits.clone();
    let app = axum::Router::new().fallback(move || {
        let h2 = h2.clone();
        async move {
            h2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            axum::response::Html("<title>router admin</title>").into_response()
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    Internal { port, hits }
}

const BLOCKED: &str = "This page cannot be read (internal address)";

#[tokio::test]
async fn pages_are_read_at_public_addresses_only_for_remote_callers_and_the_extension() {
    let a = app(true).await;
    let s = internal_service().await;
    let page = format!("http://127.0.0.1:{}/admin", s.port);
    let args = json!({"text": page, "destDir": null, "packageName": null, "sourceUrl": null});
    // A remote caller, either role: one error, the service is not touched.
    for role in [Role::Full, Role::AddOnly] {
        let e = a
            .ctx
            .dispatch(Caller::Remote(role), "add_links_text", args.clone())
            .await
            .unwrap_err();
        assert_eq!(e, BLOCKED);
    }
    let e = a
        .ctx
        .dispatch(
            Caller::Remote(Role::Full),
            "check_links",
            json!({"text": page, "destDir": null, "readPages": true}),
        )
        .await
        .unwrap();
    assert_eq!(e["pages"][0]["error"], json!(BLOCKED));
    assert_eq!(s.hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    // The extension, through its endpoint.
    let (_, port) = a.turn_on(true).await;
    let token = paired_extension(&a, port).await;
    let body = json!({"target": "local", "text": page, "sourceUrl": null}).to_string();
    let r = http(
        port,
        "POST",
        "/v1/links",
        &hdrs(port, CHROME, Some(&token)),
        Some(body.as_bytes()),
    )
    .await;
    assert_eq!(r.status, 400);
    assert!(r.body.contains(BLOCKED), "{}", r.body);
    assert_eq!(
        s.hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the extension cannot probe this PC"
    );
    // A watch is a page read again and again: from a remote controller it is
    // refused at once, and one it changes is read the same way afterwards.
    let wargs = json!({"url": page, "destDir": a.env.dest_str(), "intervalMinutes": 15, "downloadExisting": false});
    let e = a
        .ctx
        .dispatch(Caller::Remote(Role::Full), "add_watch", wargs.clone())
        .await
        .unwrap_err();
    assert!(e.contains(BLOCKED), "{e}");
    assert_eq!(s.hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    let w = a.cmd("add_watch", wargs).await.unwrap();
    let hits = s.hits.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(hits, 1, "the owner's watch reads the page");
    a.ctx
        .dispatch(
            Caller::Remote(Role::Full),
            "update_watch",
            json!({"id": w["id"], "destDir": a.env.dest_str(), "intervalMinutes": 30, "enabled": true}),
        )
        .await
        .unwrap();
    let w = a
        .cmd("check_watch_now", json!({"id": w["id"]}))
        .await
        .unwrap();
    assert_eq!(w["lastError"], json!(BLOCKED));
    assert_eq!(s.hits.load(std::sync::atomic::Ordering::SeqCst), hits);
    // The owner at this PC: unchanged, the page is read (and has no links).
    let e = a.cmd("add_links_text", args).await.unwrap_err();
    assert_ne!(e, BLOCKED);
    assert!(s.hits.load(std::sync::atomic::Ordering::SeqCst) >= 1);
}

#[tokio::test]
async fn a_second_send_of_the_same_links_adds_nothing_through_the_remote_path() {
    let host = app(true).await;
    let ctl = app(false).await;
    host.env
        .mock
        .state
        .add_file("9701", "Salt Road 第01巻.zip", payload(3000, 1));
    host.turn_on(false).await;
    ctl.turn_on(false).await;
    let host_id = ctl.pair_to(&host, "addOnly").await;
    let send = || {
        ctl.cmd("remote_invoke", json!({"hostId": host_id, "cmd": "add_links_text",
            "args": {"text": link("9701", "a"), "destDir": null, "packageName": null, "sourceUrl": null}}))
    };
    assert_eq!(send().await.unwrap()["queued"], json!(1));
    let r = send().await.unwrap();
    assert_eq!(
        (r["queued"].clone(), r["skipped"].clone()),
        (json!(0), json!(1))
    );
    host.env.wait_state("9701", ItemState::Completed).await;
    assert_eq!(host.env.items().len(), 1);
}

#[tokio::test]
async fn kept_rows_that_do_not_parse_are_deleted_and_the_error_can_be_dismissed() {
    let host = app(true).await;
    let ctl = app(false).await;
    host.turn_on(false).await;
    ctl.turn_on(false).await;
    let host_id = ctl.pair_to(&host, "addOnly").await;
    let db = ctl.env.core.remote_db();
    for (rid, args) in [
        ("0000000000000000000000000000000a", "not json"),
        ("0000000000000000000000000000000b", "[1,2]"),
    ] {
        db.add_pending(&PendingRow {
            host_id: host_id.clone(),
            request_id: rid.into(),
            args: args.into(),
            made_at: 1,
        })
        .unwrap();
    }
    let hosts = ctl.cmd("list_hosts", json!({})).await.unwrap();
    assert_eq!(hosts[0]["pendingLinks"], json!(0), "not counted");
    assert_eq!(hosts[0]["pendingError"], Value::Null);
    assert!(db.pending(&host_id).unwrap().is_empty(), "and deleted");
    // dismiss_pending_error is a local command, not callable remotely.
    assert_eq!(
        ctl.cmd("dismiss_pending_error", json!({"hostId": host_id}))
            .await
            .unwrap(),
        Value::Null
    );
    let e = host
        .ctx
        .dispatch(
            Caller::Remote(Role::Full),
            "dismiss_pending_error",
            json!({"hostId": "x"}),
        )
        .await
        .unwrap_err();
    assert_eq!(e, MSG_NOT_ALLOWED);
}

// ------------------------------------------------ watches with package settings

#[tokio::test]
async fn watch_arguments_go_through_the_dispatcher_as_the_contract_says() {
    use common::web::*;
    let a = app(true).await;
    let pages = start_pages().await;
    a.env
        .mock
        .state
        .add_file("9801", "Salt Road 第01巻.zip", payload(3000, 1));
    a.env
        .mock
        .state
        .add_file("9802", "Salt Road 第02巻.zip", payload(3000, 2));
    let html = |ids: &[&str]| {
        let mut s = String::from("<html><head><title>Salt Road</title></head><body>");
        for id in ids {
            s.push_str(&format!(
                "<a href=\"https://rapidgator.net/file/{id}/f.zip.html\">x</a>"
            ));
        }
        s + "</body></html>"
    };
    pages.set("w", PageSpec::html(&html(&["9801", "9802"])));
    let w = a
        .cmd(
            "add_watch",
            json!({"url": pages.url("w"), "destDir": a.env.dest_str(), "intervalMinutes": 129600,
                   "downloadExisting": false, "packageName": " Salt Road ", "packageSubfolder": true,
                   "password": "pw", "seenLinks": ["https://rapidgator.net/file/9802"]}),
        )
        .await
        .unwrap();
    assert_eq!(w["packageName"], json!("Salt Road"));
    assert_eq!(w["packageSubfolder"], json!(true));
    assert_eq!(w["password"], json!("pw"));
    assert_eq!(w["intervalMinutes"], json!(129600));
    assert_eq!(
        (w["addedLinks"].clone(), w["knownLinks"].clone()),
        (json!(1), json!(2))
    );
    let items = a.env.items();
    assert_eq!(items.len(), 1, "the link given as seen is not queued");
    assert_eq!(items[0].file_id, "9801");
    // Absent package fields on an update leave them; null clears.
    let u = a
        .cmd("update_watch", json!({"id": w["id"], "destDir": a.env.dest_str(), "intervalMinutes": 30, "enabled": true}))
        .await
        .unwrap();
    assert_eq!(
        (u["packageName"].clone(), u["password"].clone()),
        (json!("Salt Road"), json!("pw"))
    );
    let u = a
        .cmd(
            "update_watch",
            json!({"id": w["id"], "destDir": a.env.dest_str(), "intervalMinutes": 30, "enabled": true,
                   "packageName": null, "packageSubfolder": false, "password": null}),
        )
        .await
        .unwrap();
    assert_eq!(
        (
            u["packageName"].clone(),
            u["packageSubfolder"].clone(),
            u["password"].clone()
        ),
        (Value::Null, json!(false), Value::Null)
    );
    // Intervals outside 15 ..= 527040.
    for bad in [14, 527041] {
        let e = a
            .cmd("update_watch", json!({"id": w["id"], "destDir": a.env.dest_str(), "intervalMinutes": bad, "enabled": true}))
            .await
            .unwrap_err();
        assert!(e.contains("interval"), "{e}");
    }
    // From a remote controller the same arguments are accepted and the watch is restricted.
    let remote = a
        .ctx
        .dispatch(
            Caller::Remote(Role::Full),
            "add_watch",
            json!({"url": pages.url("w"), "destDir": a.env.dest_str(), "intervalMinutes": 15,
                   "downloadExisting": false, "packageName": null, "packageSubfolder": true, "password": null, "seenLinks": null}),
        )
        .await;
    assert!(
        remote.unwrap_err().contains("already being watched"),
        "the page is watched already"
    );
}
