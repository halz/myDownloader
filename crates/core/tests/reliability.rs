//! Regression tests for the pre-release review: API hold, login memory,
//! "stop all" churn, error hygiene, name collisions, folder walk limits.

mod common;
use common::*;
use mydownloader_core::*;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn tweak(f: impl Fn(&mut Settings) + 'static) -> Opts {
    Opts {
        tweak: Some(Box::new(f)),
        ..Default::default()
    }
}

fn slots(n: u32) -> Opts {
    tweak(move |s| {
        s.max_concurrent_downloads = n;
        s.connections_per_file = 1;
    })
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(20), "timeout: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn add_n(env: &Env, base: u32, n: u32, size: usize) -> Vec<NewLink> {
    (0..n)
        .map(|i| {
            let id = format!("{}", base + i);
            env.mock
                .state
                .add_file(&id, &format!("f{i}.bin"), payload(size, i as u8));
            env.link(&id, &format!("f{i}.bin"), Some(size as u64))
        })
        .collect()
}

fn states(env: &Env) -> Vec<ItemState> {
    env.items().iter().map(|i| i.state).collect()
}

fn api_events(env: &Env) -> Vec<ApiStatus> {
    env.events_named("api:status")
        .into_iter()
        .map(|e| match e {
            CoreEvent::ApiStatus(s) => s,
            _ => unreachable!(),
        })
        .collect()
}

// ------------------------------------------------------------ finding 1

/// Was: 7 stall retries x 3 client tries per item, then the next items did the
/// same. Now: 3 requests in total, the queue waits, nothing is `failed`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn download_outage_holds_the_queue_with_three_requests() {
    let env = setup(slots(3)).await;
    let links = add_n(&env, 100, 12, 20_000);
    env.mock.state.fail_endpoint("file/download", 503, 100_000);
    env.add(links, true).await;
    until("hold", || !env.core.get_api_status().available).await;
    let st = env.core.get_api_status();
    assert!(st.message.is_some() && st.retry_at.is_some(), "{st:?}");
    assert_eq!(env.mock.state.count("file/download"), 3, "3 tries, no more");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        env.mock.state.count("file/download"),
        3,
        "silent during the hold"
    );
    assert!(
        states(&env).iter().all(|s| *s == ItemState::Queued),
        "{:?}",
        states(&env)
    );
    assert!(env.items().iter().all(|i| i.error.is_none()));
    assert!(api_events(&env).iter().any(|s| !s.available));

    // After the backoff exactly one item probes (3 more tries), still held.
    until("probe", || env.mock.state.count("file/download") >= 6).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(env.mock.state.count("file/download"), 6, "a single probe");
    assert!(states(&env).iter().all(|s| *s == ItemState::Queued));

    // Outage over: the user resumes, everything completes.
    env.mock.state.fail_endpoint("file/download", 503, 0);
    let st = env.core.resume_api();
    assert!(st.retry_at.is_none());
    for i in 0..12 {
        env.wait_state(&format!("{}", 100 + i), ItemState::Completed)
            .await;
    }
    assert!(env.core.get_api_status().available);
    assert!(api_events(&env).last().unwrap().available);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hold_ends_by_itself_and_start_all_lifts_it() {
    let env = setup(slots(2)).await;
    let links = add_n(&env, 200, 4, 5_000);
    env.mock.state.fail_endpoint("file/download", 500, 3);
    env.add(links, true).await;
    // The first probe after the (short) backoff succeeds and releases the queue.
    for i in 0..4 {
        env.wait_state(&format!("{}", 200 + i), ItemState::Completed)
            .await;
    }
    assert!(env.core.get_api_status().available);

    // start_all also lifts a hold.
    let env = setup(slots(2)).await;
    let links = add_n(&env, 300, 2, 5_000);
    env.mock.state.fail_endpoint("file/download", 500, 100_000);
    env.add(links, true).await;
    until("hold", || !env.core.get_api_status().available).await;
    env.mock.state.fail_endpoint("file/download", 500, 0);
    env.core.start_all().unwrap();
    env.wait_state("300", ItemState::Completed).await;
    env.wait_state("301", ItemState::Completed).await;
}

/// 5xx on file/info: held, never recorded as "info done".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn info_outage_keeps_items_queued_and_md5_alive() {
    let env = setup(slots(3)).await;
    let links = add_n(&env, 400, 6, 20_000);
    // What the API will report matches nothing we serve: verification must fail.
    for i in 0..6 {
        env.mock
            .state
            .files
            .lock()
            .unwrap()
            .get_mut(&format!("{}", 400 + i))
            .unwrap()
            .hash = "0".repeat(32);
    }
    env.mock.state.fail_endpoint("file/info", 503, 100_000);
    env.add(links, true).await;
    until("hold", || !env.core.get_api_status().available).await;
    assert_eq!(env.mock.state.count("file/info"), 3);
    assert_eq!(
        env.mock.state.count("file/download"),
        0,
        "no download without info"
    );
    assert!(states(&env).iter().all(|s| *s == ItemState::Queued));
    env.mock.state.fail_endpoint("file/info", 503, 0);
    env.core.resume_api();
    for i in 0..6 {
        let it = env
            .wait_state(&format!("{}", 400 + i), ItemState::Failed)
            .await;
        assert!(
            it.error.unwrap().contains("MD5 mismatch"),
            "verification was not skipped"
        );
        assert!(!it.verified);
    }
}

#[tokio::test]
async fn definitive_info_answer_downloads_unverified_and_verified_flag_is_truthful() {
    let env = setup(slots(1)).await;
    // file/info says "not found" (404) for the first, but download works.
    let data = payload(10_000, 5);
    env.mock.state.add_file("501", "a.bin", data.clone());
    env.mock.state.fail_endpoint("file/info", 404, 1);
    env.add(vec![env.link("501", "a.bin", Some(10_000))], true)
        .await;
    let it = env.wait_state("501", ItemState::Completed).await;
    assert!(!it.verified, "no hash known: not verified");
    assert!(env.core.get_api_status().available);

    // Normal item: hash known, matches => verified.
    env.mock.state.add_file("502", "b.bin", payload(10_000, 6));
    env.add(vec![env.link("502", "b.bin", Some(10_000))], true)
        .await;
    let it = env.wait_state("502", ItemState::Completed).await;
    assert!(it.verified);
    let j = serde_json::to_value(env.item_by_file("502")).unwrap();
    assert_eq!(j["verified"], true);

    // Verification switched off => completed but not verified.
    let mut s = env.core.get_settings();
    s.verify_md5 = false;
    env.core.set_settings(s).unwrap();
    env.mock.state.add_file("503", "c.bin", payload(10_000, 7));
    env.add(vec![env.link("503", "c.bin", Some(10_000))], true)
        .await;
    assert!(!env.wait_state("503", ItemState::Completed).await.verified);
    // The flag survives a restart.
    let mut env = env;
    env.reopen(&Opts::default()).await;
    assert!(env.item_by_file("502").verified);
}

/// Token expired and `user/login` answering 5xx: one login attempt, not one
/// per item and per stall retry (was 8 per item).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_outage_is_one_request_and_a_hold() {
    let env = setup(slots(3)).await;
    // A first item completes so the API counts as verified (no single probe).
    env.mock.state.add_file("600", "w.bin", payload(2_000, 1));
    env.add(vec![env.link("600", "w.bin", None)], true).await;
    env.wait_state("600", ItemState::Completed).await;
    let l0 = env.mock.state.count("user/login");
    let links = add_n(&env, 610, 5, 10_000);
    env.mock.state.expire_tokens();
    env.mock.state.fail_endpoint("user/login", 503, 100_000);
    env.add(links, true).await;
    until("hold", || !env.core.get_api_status().available).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        env.mock.state.count("user/login") - l0,
        1,
        "single-flight, no retry loop"
    );
    assert!(
        states(&env)
            .iter()
            .filter(|s| **s == ItemState::Queued)
            .count()
            == 5
    );
    assert!(
        env.events_named("auth:required").is_empty(),
        "a 5xx is not an auth verdict"
    );
    env.mock.state.fail_endpoint("user/login", 503, 0);
    env.core.resume_api();
    for i in 0..5 {
        env.wait_state(&format!("{}", 610 + i), ItemState::Completed)
            .await;
    }
    assert_eq!(env.mock.state.count("user/login") - l0, 2);
}

// ------------------------------------------------------------ finding 3

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_info_failures_do_not_disable_md5_for_one_item() {
    let env = setup(slots(1)).await;
    env.mock.state.add_file("700", "a.bin", payload(30_000, 1));
    env.mock
        .state
        .files
        .lock()
        .unwrap()
        .get_mut("700")
        .unwrap()
        .hash = "0".repeat(32);
    env.mock.state.fail_endpoint("file/info", 503, 3);
    env.add(vec![env.link("700", "a.bin", Some(30_000))], true)
        .await;
    until("hold", || !env.core.get_api_status().available).await;
    // The outage holds the item back; it does not fail it. The hold is
    // announced an instant before the item is put back to queued, so both
    // states are right here; anything else is not.
    let held = env.item_by_file("700").state;
    assert!(
        matches!(held, ItemState::Queued | ItemState::Resolving),
        "held, not failed: {held:?}"
    );
    // The next try (after the backoff) gets the real info: corrupt data is caught.
    let it = env.wait_state("700", ItemState::Failed).await;
    assert!(it.error.unwrap().contains("MD5 mismatch"));
}

// ------------------------------------------------------------ finding 4

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_stored_password_is_tried_once_not_at_every_launch() {
    let mut env = setup(Opts::default()).await;
    env.mock
        .state
        .add_user("me@example.com", "new-secret", None);
    env.mock.state.expire_tokens();
    let l0 = env.mock.state.count("user/login");
    for launch in 1..=4 {
        let _ = env.core.refresh_account().await;
        let _ = env
            .core
            .check_links("https://rapidgator.net/file/7201", None, true)
            .await;
        assert_eq!(
            env.mock.state.count("user/login") - l0,
            1,
            "launch {launch}: only the very first launch may try the old password"
        );
        assert!(
            env.store
                .load()
                .map(|c| c.password.is_empty())
                .unwrap_or(true),
            "the rejected password is removed"
        );
        env.reopen(&Opts::default()).await;
    }
    assert!(!env.core.get_account().credentials_saved);
    // The UI is told again after a restart, once.
    let _ = env.core.refresh_account().await;
    let _ = env.core.refresh_account().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(env.events_named("auth:required").len(), 1);
    // A manual login ends the block.
    env.mock.state.add_user("me@example.com", "secret", None);
    env.login().await;
    env.mock.state.expire_tokens();
    env.core.refresh_account().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_factor_account_is_never_logged_in_without_a_code() {
    let mut env = setup(Opts {
        login: false,
        ..Default::default()
    })
    .await;
    env.mock
        .state
        .add_user("2fa@example.com", "pw", Some("123456"));
    env.core
        .login(
            "2fa@example.com".into(),
            "pw".into(),
            Some("123456".into()),
            true,
        )
        .await
        .unwrap();
    let l0 = env.mock.state.count("user/login");
    for launch in 1..=3 {
        env.mock.state.expire_tokens();
        assert!(env.core.refresh_account().await.is_err());
        assert_eq!(
            env.mock.state.count("user/login"),
            l0,
            "launch {launch}: no code-less login"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
        let ev = env.events_named("auth:required");
        assert!(
            !ev.is_empty(),
            "launch {launch}: the UI is asked for a code"
        );
        match &ev[0] {
            CoreEvent::AuthRequired(a) => assert_eq!(a.reason, AuthReason::TwoFactor),
            _ => unreachable!(),
        }
        env.reopen(&Opts::default()).await;
    }
    // The flag is persisted: even the very first call after a fresh open.
    env.mock.state.expire_tokens();
    env.reopen(&Opts::default()).await;
    assert!(env.core.refresh_account().await.is_err());
    assert_eq!(env.mock.state.count("user/login"), l0);
}

/// 20 items, the server rejects every token right away: was 7 logins in
/// 21 ms and no `auth:required`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn persistent_401_stops_after_one_login_with_auth_required() {
    let env = setup(slots(3)).await;
    let links = add_n(&env, 800, 20, 2_000);
    let st = env.mock.state.clone();
    let killer = tokio::spawn(async move {
        loop {
            st.expire_tokens();
            tokio::time::sleep(Duration::from_micros(200)).await;
        }
    });
    let l0 = env.mock.state.count("user/login");
    env.add(links, true).await;
    until("all settled", || {
        env.items()
            .iter()
            .all(|i| i.state == ItemState::Failed || i.state == ItemState::Completed)
    })
    .await;
    killer.abort();
    assert_eq!(
        env.mock.state.count("user/login") - l0,
        1,
        "one automatic login, then a hard stop"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    let ev = env.events_named("auth:required");
    assert_eq!(ev.len(), 1, "announced once, not per item");
    match &ev[0] {
        CoreEvent::AuthRequired(a) => assert_eq!(a.reason, AuthReason::SessionExpired),
        _ => unreachable!(),
    }
}

struct StuckStore(MemoryCredentialStore);
impl CredentialStore for StuckStore {
    fn load(&self) -> Option<StoredCredentials> {
        self.0.load()
    }
    fn save(&self, c: &StoredCredentials) -> Result<(), String> {
        self.0.save(c)
    }
    fn clear(&self) -> Result<(), String> {
        Err("keychain locked".into())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn logout_ends_the_session_even_if_the_keychain_cannot_be_cleared() {
    let mock = start_mock().await;
    mock.state.add_user("me@example.com", "secret", None);
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(StuckStore(MemoryCredentialStore::new()));
    let mk = |dir: &std::path::Path| {
        let mut cfg = CoreConfig::new(
            dir.join("data"),
            dir.join("logs"),
            store.clone(),
            dir.join("dl"),
        );
        cfg.api_base = Some(mock.api.clone());
        cfg.tuning = tuning(8192);
        cfg
    };
    let core = Core::open(mk(dir.path())).await.unwrap();
    core.login("me@example.com".into(), "secret".into(), None, true)
        .await
        .unwrap();
    assert!(core.get_account().credentials_saved);
    core.logout();
    let a = core.get_account();
    assert!(!a.logged_in && !a.credentials_saved && a.email.is_none());
    let l = mock.state.count("user/login");
    assert!(core.refresh_account().await.is_err());
    assert_eq!(
        mock.state.count("user/login"),
        l,
        "no silent login with the cached credentials"
    );
    // ... also after a restart.
    core.shutdown().await;
    let core = Core::open(mk(dir.path())).await.unwrap();
    assert!(!core.get_account().logged_in);
    assert!(core.refresh_account().await.is_err());
    assert_eq!(mock.state.count("user/login"), l);
    // A new login with "remember" works again.
    core.login("me@example.com".into(), "secret".into(), None, true)
        .await
        .unwrap();
    assert!(core.get_account().credentials_saved);
}

// ------------------------------------------------------------ finding 5

fn dir_names(p: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(p)
        .map(|rd| {
            rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// Was +17 requests for 40 items / 2 slots.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_all_does_not_start_the_rest_of_the_queue() {
    let env = setup(slots(2)).await;
    let links = add_n(&env, 1000, 40, 400_000);
    env.mock.state.chunk_delay_ms.store(40, Ordering::SeqCst);
    env.add(links, true).await;
    env.wait_state("1000", ItemState::Downloading).await;
    env.wait_state("1001", ItemState::Downloading).await;
    let (i0, d0) = (
        env.mock.state.count("file/info"),
        env.mock.state.count("file/download"),
    );
    env.core.pause_all().await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(env.mock.state.count("file/info"), i0, "no extra file/info");
    assert_eq!(
        env.mock.state.count("file/download"),
        d0,
        "no extra file/download"
    );
    assert!(
        states(&env).iter().all(|s| *s == ItemState::Paused),
        "{:?}",
        states(&env)
    );
    assert_eq!(
        dir_names(&env.dest()).len(),
        2,
        "only the two .part files exist"
    );
}

/// Was +33 requests; and the .part files stayed forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_packages_does_not_start_the_queue_and_deletes_part_files() {
    let env = setup(slots(2)).await;
    let links = add_n(&env, 1100, 40, 400_000);
    env.mock.state.chunk_delay_ms.store(40, Ordering::SeqCst);
    let pid = env.add(links, true).await;
    env.wait_state("1100", ItemState::Downloading).await;
    env.wait_state("1101", ItemState::Downloading).await;
    let (i0, d0) = (
        env.mock.state.count("file/info"),
        env.mock.state.count("file/download"),
    );
    env.core.remove_packages(&[pid], false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(env.mock.state.count("file/info"), i0);
    assert_eq!(env.mock.state.count("file/download"), d0);
    assert!(env.core.list_packages().unwrap().is_empty());
    assert!(
        dir_names(&env.dest()).is_empty(),
        "{:?}",
        dir_names(&env.dest())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_items_without_delete_files_still_removes_part_files_but_keeps_finished() {
    let env = setup(Opts::default()).await; // default: 2 connections
    env.mock
        .state
        .add_file("1200", "done.bin", payload(1_000, 1));
    env.mock
        .state
        .add_file("1201", "big.bin", payload(400_000, 2));
    env.add(vec![env.link("1200", "done.bin", None)], true)
        .await;
    env.wait_state("1200", ItemState::Completed).await;
    env.mock.state.chunk_delay_ms.store(5, Ordering::SeqCst);
    env.add(vec![env.link("1201", "big.bin", None)], true).await;
    until("downloading", || {
        env.item_by_file("1201").downloaded > 50_000
    })
    .await;
    assert!(dir_names(&env.dest()).iter().any(|n| n.ends_with(".part")));
    let ids: Vec<i64> = env.items().iter().map(|i| i.id).collect();
    env.core.remove_items(&ids, false).await.unwrap();
    assert_eq!(dir_names(&env.dest()), vec!["done.bin".to_string()]);
}

// ------------------------------------------------------------ finding 6

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn start_items_and_start_all_restart_failed_items() {
    let env = setup(slots(1)).await;
    env.mock.state.add_file("1300", "a.bin", payload(3_000, 1));
    env.mock.state.add_file("1301", "b.bin", payload(3_000, 2));
    env.mock
        .state
        .files
        .lock()
        .unwrap()
        .get_mut("1300")
        .unwrap()
        .hash = "0".repeat(32);
    env.add(
        vec![
            env.link("1300", "a.bin", None),
            env.link("1301", "b.bin", None),
        ],
        true,
    )
    .await;
    let a = env.wait_state("1300", ItemState::Failed).await; // MD5 mismatch
    env.wait_state("1301", ItemState::Completed).await;
    let d0 = env.mock.state.count("file/download");
    env.core.start_items(&[a.id]).unwrap();
    env.wait_state("1300", ItemState::Failed).await;
    until("second attempt", || {
        env.mock.state.count("file/download") > d0
    })
    .await;
    // Completed items are left alone by start_all.
    env.core.start_all().unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(env.item_by_file("1301").state, ItemState::Completed);
}

#[tokio::test]
async fn reveal_target_and_package_dir_use_real_paths_and_create_nothing() {
    let env = setup(slots(1)).await;
    env.mock.state.add_file("1400", "r.bin", payload(2_000, 1));
    let pid = env.add(vec![env.link("1400", "r.bin", None)], false).await;
    let id = env.item_by_file("1400").id;
    // Nothing downloaded yet, destination does not exist: nearest parent.
    assert!(!env.dest().exists());
    match env.core.reveal_target(id).unwrap() {
        RevealTarget::Dir(d) => assert_eq!(d, env.dir.path()),
        t => panic!("{t:?}"),
    }
    assert_eq!(env.core.package_dir(pid).unwrap(), env.dir.path());
    assert!(!env.dest().exists(), "nothing was created");
    env.core.start_all().unwrap();
    env.wait_state("1400", ItemState::Completed).await;
    assert_eq!(
        env.core.reveal_target(id).unwrap(),
        RevealTarget::File(env.dest().join("r.bin"))
    );
    assert_eq!(env.core.package_dir(pid).unwrap(), env.dest());
    std::fs::remove_file(env.dest().join("r.bin")).unwrap();
    assert_eq!(
        env.core.reveal_target(id).unwrap(),
        RevealTarget::Dir(env.dest())
    );
    assert!(env.core.reveal_target(99_999).is_err());
}

// ------------------------------------------------------------ finding 2

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn check_links_with_japanese_text_settles() {
    let env = setup(Opts::default()).await;
    env.mock.state.add_file("12345", "a.rar", vec![1; 10]);
    let text = "バックアップです。こちら→https://rapidgator.net/file/12345/a.rar.htmlです\n\
                https://rapidgator.net/file/99999/バックアップ\nhttps://rapidgator.net/folder/777/旅行";
    let res = tokio::time::timeout(
        Duration::from_secs(10),
        env.core.check_links(text, None, true),
    )
    .await
    .expect("must not hang")
    .unwrap()
    .links;
    assert_eq!(res.len(), 3);
    assert_eq!(res[0].file_id, "12345");
    assert_eq!(res[0].status, LinkStatus::Online);
    assert_eq!(res[0].name.as_deref(), Some("a.rar"));
}

// ------------------------------------------------------------ finding 7/8

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn segments_are_written_to_their_own_files_and_joined() {
    let env = setup(tweak(|s| {
        s.connections_per_file = 4;
        s.max_concurrent_downloads = 1;
    }))
    .await;
    let data = payload(400_000, 9);
    env.mock.state.add_file("1500", "seg.bin", data.clone());
    env.mock.state.chunk_delay_ms.store(10, Ordering::SeqCst);
    env.add(vec![env.link("1500", "seg.bin", None)], true).await;
    until("progress", || env.item_by_file("1500").downloaded > 100_000).await;
    // Never a full-size (pre-allocated / sparse) file while downloading.
    let part = std::fs::metadata(env.dest().join("seg.bin.part"))
        .unwrap()
        .len();
    assert!(part < 400_000, "no full-size preallocation (len {part})");
    assert!(
        dir_names(&env.dest()).len() > 1,
        "one file per extra segment: {:?}",
        dir_names(&env.dest())
    );
    // Pause in the middle, resume, finish.
    let id = env.item_by_file("1500").id;
    env.core.pause_items(&[id]).await.unwrap();
    env.mock.state.chunk_delay_ms.store(0, Ordering::SeqCst);
    env.core.start_items(&[id]).unwrap();
    env.wait_state("1500", ItemState::Completed).await;
    assert_eq!(std::fs::read(env.dest().join("seg.bin")).unwrap(), data);
    assert_eq!(
        dir_names(&env.dest()),
        vec!["seg.bin".to_string()],
        "segment files are gone"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn error_text_never_contains_the_download_url() {
    let env = setup(Opts::default()).await;
    env.mock.state.add_file("1600", "a.bin", payload(50_000, 1));
    *env.mock.state.base.lock().unwrap() = "http://127.0.0.1:9/SECRET-SESSION-KEY".into();
    env.add(vec![env.link("1600", "a.bin", Some(50_000))], true)
        .await;
    let it = env.wait_state("1600", ItemState::Failed).await;
    let e = it.error.unwrap();
    assert!(e.contains("Network error"), "{e}");
    assert!(
        !e.contains("SECRET") && !e.contains("127.0.0.1") && !e.contains("http"),
        "{e}"
    );
    let db_text: String = std::fs::read_dir(env.data_dir())
        .unwrap()
        .map(|f| String::from_utf8_lossy(&std::fs::read(f.unwrap().path()).unwrap()).into_owned())
        .collect();
    assert!(!db_text.contains("SECRET-SESSION-KEY"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn collisions_keep_archive_sets_together() {
    let env = setup(tweak(|s| {
        s.max_concurrent_downloads = 3;
        s.connections_per_file = 1;
        s.auto_extract = false;
    }))
    .await;
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(env.dest().join("x.part1.rar"), b"old").unwrap();
    std::fs::write(env.dest().join("y.7z.001"), b"old").unwrap();
    std::fs::write(env.dest().join("z.tar.gz"), b"old").unwrap();
    let names = [
        "x.part1.rar",
        "x.part2.rar",
        "x.part3.rar",
        "y.7z.001",
        "y.7z.002",
        "z.tar.gz",
        "p.txt",
    ];
    let mut links = vec![];
    for (i, n) in names.iter().enumerate() {
        let id = format!("{}", 1700 + i);
        env.mock.state.add_file(&id, n, payload(300 + i, i as u8));
        links.push(env.link(&id, n, None));
    }
    std::fs::write(env.dest().join("p.txt"), b"old").unwrap();
    env.add(links, true).await;
    for i in 0..names.len() {
        env.wait_state(&format!("{}", 1700 + i), ItemState::Completed)
            .await;
    }
    let mut got = dir_names(&env.dest());
    got.sort();
    let mut want: Vec<String> = [
        "p (1).txt",
        "p.txt",
        "x (1).part1.rar",
        "x (1).part2.rar",
        "x (1).part3.rar",
        "x.part1.rar",
        "y (1).7z.001",
        "y (1).7z.002",
        "y.7z.001",
        "z (1).tar.gz",
        "z.tar.gz",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    want.sort();
    assert_eq!(got, want);
    // The renamed volumes are still recognised as one archive set.
    let files: Vec<std::path::PathBuf> = ["x (1).part1.rar", "x (1).part2.rar", "x (1).part3.rar"]
        .iter()
        .map(|n| env.dest().join(n))
        .collect();
    let sets = RealExtractor.find_sets(&files);
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0].volumes.len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn collision_set_counter_is_stable_whichever_volume_comes_first() {
    // The second volume is processed while the first has not run yet.
    let env = setup(tweak(|s| {
        s.max_concurrent_downloads = 1;
        s.connections_per_file = 1;
        s.auto_extract = false;
    }))
    .await;
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(env.dest().join("s.part1.rar"), b"old").unwrap();
    for (i, n) in ["s.part2.rar", "s.part1.rar"].iter().enumerate() {
        env.mock
            .state
            .add_file(&format!("{}", 1800 + i), n, payload(100, i as u8));
    }
    env.add(
        vec![
            env.link("1800", "s.part2.rar", None),
            env.link("1801", "s.part1.rar", None),
        ],
        true,
    )
    .await;
    env.wait_state("1800", ItemState::Completed).await;
    env.wait_state("1801", ItemState::Completed).await;
    let mut got = dir_names(&env.dest());
    got.sort();
    assert_eq!(
        got,
        vec!["s (1).part1.rar", "s (1).part2.rar", "s.part1.rar"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folder_walk_truncation_is_an_error_the_user_sees() {
    let env = setup(Opts::default()).await;
    // A chain of 35 nested folders (the limit is 30 levels).
    {
        let mut f = env.mock.state.folders.lock().unwrap();
        for i in 0..35 {
            f.insert(
                format!("{}", 2000 + i),
                MockFolder {
                    name: format!("d{i}"),
                    files: vec![],
                    folders: vec![format!("{}", 2001 + i)],
                },
            );
        }
    }
    let res = env
        .core
        .check_links("https://rapidgator.net/folder/2000", None, true)
        .await
        .unwrap()
        .links;
    assert_eq!(res.len(), 1);
    assert_eq!(res[0].status, LinkStatus::Unknown);
    assert!(
        res[0].error.as_deref().unwrap().contains("too large"),
        "{:?}",
        res[0].error
    );
    // add_remote refuses instead of adding a partial list.
    let e = env
        .core
        .add_remote(
            "n".into(),
            env.dest_str(),
            None,
            vec![],
            vec!["2000".into()],
            true,
            false,
        )
        .await
        .unwrap_err();
    assert!(e.contains("too large"), "{e}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relative_destination_is_rejected() {
    let env = setup(Opts::default()).await;
    env.mock.state.add_file("2100", "a.bin", payload(10, 1));
    for bad in ["relative/dir", "./dl", "dl", "~someone/dl"] {
        let e = env
            .core
            .add_package(
                "p".into(),
                bad.into(),
                None,
                vec![env.link("2100", "a.bin", None)],
                false,
                false,
            )
            .await
            .unwrap_err();
        assert!(e.contains("full path"), "{bad}: {e}");
    }
    assert!(env.core.list_packages().unwrap().is_empty());
    let mut s = env.core.get_settings();
    s.default_dest_dir = "Downloads".into();
    assert!(env.core.set_settings(s).is_err());
}

#[tokio::test]
async fn default_connections_per_file_is_one() {
    let env = setup(Opts::default()).await;
    assert_eq!(env.core.get_settings().connections_per_file, 1);
}
