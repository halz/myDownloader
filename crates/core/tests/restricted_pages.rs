//! Pages read on behalf of a remote controller or the browser extension:
//! public addresses only. Loopback only; nothing leaves this machine.

mod common;
use axum::response::IntoResponse;
use common::*;
use mydownloader_core::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const BLOCKED: &str = "This page cannot be read (internal address)";

struct Internal {
    port: u16,
    hits: Arc<AtomicUsize>,
}

/// A service on this PC that a controller must not be able to probe.
async fn internal_service() -> Internal {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let hits = Arc::new(AtomicUsize::new(0));
    let h2 = hits.clone();
    let app = axum::Router::new().fallback(move |req: axum::extract::Request| {
        let h2 = h2.clone();
        async move {
            h2.fetch_add(1, Ordering::SeqCst);
            match req.uri().path() {
                "/admin" => (axum::http::StatusCode::FORBIDDEN, "no").into_response(),
                "/html" => axum::response::Html("<title>router admin</title>").into_response(),
                "/bin" => (
                    [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
                    "x",
                )
                    .into_response(),
                "/redirect" => axum::response::Redirect::temporary("http://169.254.169.254/latest")
                    .into_response(),
                _ => axum::http::StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    Internal { port, hits }
}

async fn core_with(allow_loopback: bool) -> (Core, tempfile::TempDir, Mock) {
    let mock = start_mock().await;
    mock.state.add_user("me@example.com", "secret", None);
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(MemoryCredentialStore::new());
    let mut cfg = config(&mock.api, dir.path(), store, &Opts::default());
    cfg.pages_allow_loopback = allow_loopback;
    let core = Core::open(cfg).await.unwrap();
    core.login("me@example.com".into(), "secret".into(), None, true)
        .await
        .unwrap();
    (core, dir, mock)
}

#[tokio::test(flavor = "multi_thread")]
async fn internal_pages_are_refused_with_one_error_and_never_contacted() {
    let (core, _d, _m) = core_with(false).await;
    let s = internal_service().await;
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let urls = [
        format!("http://127.0.0.1:{closed}/"),
        format!("http://127.0.0.1:{}/nothing", s.port),
        format!("http://127.0.0.1:{}/admin", s.port),
        format!("http://127.0.0.1:{}/html", s.port),
        format!("http://127.0.0.1:{}/bin", s.port),
        format!("http://localhost:{}/html?x=1", s.port),
        format!("http://127.0.0.1:{}/redirect", s.port),
    ];
    for u in &urls {
        let e = core
            .add_links_text_for(u, None, None, None, true)
            .await
            .unwrap_err();
        assert_eq!(e, BLOCKED, "{u}");
        let r = core.check_links_for(u, None, true, true).await.unwrap();
        assert_eq!(r.pages[0].error.as_deref(), Some(BLOCKED), "{u}");
    }
    assert_eq!(
        s.hits.load(Ordering::SeqCst),
        0,
        "the internal service was never contacted"
    );
    // For the owner at this PC nothing changed: the same pages are read.
    let r = core
        .check_links_for(&urls[3], None, true, false)
        .await
        .unwrap();
    assert_ne!(r.pages[0].error.as_deref(), Some(BLOCKED));
    assert_eq!(s.hits.load(Ordering::SeqCst), 1);
    let e = core
        .add_links_text(&urls[2], None, None, None)
        .await
        .unwrap_err();
    assert_ne!(e, BLOCKED);
}

#[tokio::test(flavor = "multi_thread")]
// (bracketed IPv6 hosts are not picked out of text at all: see `page_urls`;
// `literal_blocked` judges them in the unit tests of pages.rs)
async fn private_literal_addresses_in_any_spelling_are_refused() {
    let (core, _d, _m) = core_with(false).await;
    for u in [
        "http://10.0.0.5/",
        "http://192.168.1.1/admin",
        "http://172.16.0.9:8080/",
        "http://169.254.169.254/latest/meta-data",
        "http://100.64.0.1/",
        "http://0.0.0.0/",
        "http://2130706433/",
        "http://0x7f.1/",
        "http://127.1/",
        "http://224.0.0.1/",
        "http://255.255.255.255/",
        "http://foo.localhost/",
        "http://localhost./",
    ] {
        let e = core
            .add_links_text_for(u, None, None, None, true)
            .await
            .unwrap_err();
        assert_eq!(e, BLOCKED, "{u}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_to_a_private_address_is_refused() {
    // (the loopback switch lets the first hop be this test's own server)
    let (core, _d, _m) = core_with(true).await;
    let s = internal_service().await;
    let e = core
        .add_links_text_for(
            &format!("http://127.0.0.1:{}/redirect", s.port),
            None,
            None,
            None,
            true,
        )
        .await
        .unwrap_err();
    assert_eq!(e, BLOCKED);
    assert_eq!(
        s.hits.load(Ordering::SeqCst),
        1,
        "only the first hop was asked"
    );
    // With the switch the first hop itself is allowed: a normal page is read.
    let r = core
        .check_links_for(
            &format!("http://127.0.0.1:{}/html", s.port),
            None,
            true,
            true,
        )
        .await
        .unwrap();
    assert_ne!(r.pages[0].error.as_deref(), Some(BLOCKED));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_that_points_inward_is_refused_when_the_connection_is_made() {
    // A name from the hosts file that is not "localhost" but is this machine.
    let name = std::fs::read_to_string("/etc/hosts")
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let ip = it.next()?;
            (ip == "127.0.0.1" || ip == "127.0.1.1")
                .then(|| it.filter(|n| *n != "localhost").map(str::to_string).next())?
        })
        .next();
    let Some(name) = name else {
        eprintln!("no suitable name in /etc/hosts: skipped");
        return;
    };
    let (core, _d, _m) = core_with(false).await;
    let s = internal_service().await;
    let e = core
        .add_links_text_for(
            &format!("http://{name}:{}/html", s.port),
            None,
            None,
            None,
            true,
        )
        .await
        .unwrap_err();
    assert_eq!(e, BLOCKED, "{name}");
    assert_eq!(s.hits.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_made_or_changed_from_outside_is_read_at_public_addresses_only_on_every_check() {
    let (core, dir, _m) = core_with(false).await;
    let s = internal_service().await;
    let page = format!("http://127.0.0.1:{}/html", s.port);
    let dest = dir.path().join("dl").to_string_lossy().into_owned();
    // From outside, a new watch is refused at once.
    let e = core
        .add_watch_for(&page, &dest, 15, false, WatchOptions::default(), true)
        .await
        .unwrap_err();
    assert!(e.contains(BLOCKED), "{e}");
    assert_eq!(s.hits.load(Ordering::SeqCst), 0);
    assert!(core.list_watches().unwrap().is_empty());
    // The owner's own watch of the same page works as before ...
    let w = core.add_watch(&page, &dest, 15, false).await.unwrap();
    assert_eq!(s.hits.load(Ordering::SeqCst), 1);
    let w = core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.last_error, None);
    assert_eq!(s.hits.load(Ordering::SeqCst), 2);
    // ... until a remote controller changes it: from then on its checks
    // (scheduled ones too, they use the same path) are restricted.
    core.update_watch_for(w.id, &dest, 30, true, WatchPackageUpdate::default(), true)
        .await
        .unwrap();
    let w = core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.last_error.as_deref(), Some(BLOCKED));
    assert_eq!(
        s.hits.load(Ordering::SeqCst),
        2,
        "no further request reached the service"
    );
    // The owner changing it later does not lift the mark.
    core.update_watch(w.id, &dest, 30, true).await.unwrap();
    let w = core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.last_error.as_deref(), Some(BLOCKED));
    assert_eq!(s.hits.load(Ordering::SeqCst), 2);
}
