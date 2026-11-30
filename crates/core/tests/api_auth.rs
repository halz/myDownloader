mod common;
use common::*;
use mydownloader_core::*;
use std::sync::atomic::Ordering;

fn no_login() -> Opts {
    Opts {
        login: false,
        ..Default::default()
    }
}

#[tokio::test]
async fn login_success_and_tolerant_numbers() {
    let env = setup(no_login()).await;
    let st = env
        .core
        .login("me@example.com".into(), "secret".into(), None, true)
        .await
        .unwrap();
    assert!(st.logged_in && st.is_premium && st.credentials_saved);
    assert_eq!(st.email.as_deref(), Some("me@example.com"));
    // "premium_end_time": "1900000000" (string), traffic.left: null
    assert_eq!(st.premium_end_time, Some(1_900_000_000));
    assert_eq!(st.traffic_total, Some(1_099_511_627_776));
    assert_eq!(st.traffic_left, None);
    assert_eq!(env.store.load().unwrap().password, "secret");
    // user/info with mixed number/string types
    let st = env.core.refresh_account().await.unwrap();
    assert_eq!((st.traffic_total, st.traffic_left), (Some(5), Some(3)));
    assert!(st.is_premium);
}

#[tokio::test]
async fn login_wrong_password_is_not_retried() {
    let env = setup(no_login()).await;
    let e = env
        .core
        .login("me@example.com".into(), "nope".into(), None, true)
        .await
        .unwrap_err();
    assert_eq!(e, "Error: Login or password is wrong");
    assert_eq!(env.mock.state.count("user/login"), 1);
    assert!(!env.core.get_account().logged_in);
    assert!(env.store.load().is_none());
    // Even a 5xx on login is sent exactly once.
    env.mock.state.fail_endpoint("user/login", 500, 10);
    let _ = env
        .core
        .login("me@example.com".into(), "secret".into(), None, true)
        .await
        .unwrap_err();
    assert_eq!(env.mock.state.count("user/login"), 2);
}

#[tokio::test]
async fn login_two_factor() {
    let env = setup(no_login()).await;
    env.mock
        .state
        .add_user("2fa@example.com", "pw", Some("123456"));
    let e = env
        .core
        .login("2fa@example.com".into(), "pw".into(), None, false)
        .await
        .unwrap_err();
    assert_eq!(e, "Error: Invalid auth code");
    let e = env
        .core
        .login(
            "2fa@example.com".into(),
            "pw".into(),
            Some("000000".into()),
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(e, "Error: Invalid auth code");
    let st = env
        .core
        .login(
            "2fa@example.com".into(),
            "pw".into(),
            Some("123456".into()),
            false,
        )
        .await
        .unwrap();
    assert!(st.logged_in);
    assert!(!st.credentials_saved);
    assert!(env.store.load().is_none());
}

#[tokio::test]
async fn session_expired_relogs_in_once() {
    let env = setup(Opts::default()).await;
    assert_eq!(env.mock.state.count("user/login"), 1);
    env.mock.state.expire_tokens();
    env.core.refresh_account().await.unwrap();
    assert_eq!(env.mock.state.count("user/login"), 2);
    assert_eq!(env.mock.state.count("user/info"), 2);
    // Fresh token is stored for the next start.
    assert_eq!(env.store.load().unwrap().token.as_deref(), Some("tok1"));
}

#[tokio::test]
async fn parallel_calls_share_one_relogin() {
    let env = setup(Opts::default()).await;
    env.mock.state.expire_tokens();
    let futs: Vec<_> = (0..8)
        .map(|_| {
            let c = env.core.clone();
            tokio::spawn(async move { c.refresh_account().await })
        })
        .collect();
    for f in futs {
        f.await.unwrap().unwrap();
    }
    assert_eq!(
        env.mock.state.count("user/login"),
        2,
        "exactly one re-login"
    );
}

fn auth_events(env: &Env) -> Vec<AuthRequiredEvent> {
    env.events_named("auth:required")
        .into_iter()
        .map(|e| match e {
            CoreEvent::AuthRequired(a) => a,
            _ => unreachable!(),
        })
        .collect()
}

#[tokio::test]
async fn failed_relogin_emits_auth_required_without_loop() {
    let env = setup(Opts::default()).await;
    env.mock.state.add_user("me@example.com", "changed", None);
    env.mock.state.expire_tokens();
    let e = env.core.refresh_account().await.unwrap_err();
    assert_eq!(e, "Error: Login or password is wrong");
    for _ in 0..3 {
        assert!(env.core.refresh_account().await.is_err());
    }
    assert_eq!(env.mock.state.count("user/login"), 2, "no login loop");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let ev = auth_events(&env);
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].reason, AuthReason::InvalidCredentials);
    // Manual login re-enables automatic renewal.
    env.mock.state.add_user("me@example.com", "secret", None);
    env.login().await;
    env.mock.state.expire_tokens();
    env.core.refresh_account().await.unwrap();
}

#[tokio::test]
async fn auth_required_reasons() {
    // two_factor
    let env = setup(no_login()).await;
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
    env.mock.state.expire_tokens();
    assert!(env.core.refresh_account().await.is_err());
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(auth_events(&env)[0].reason, AuthReason::TwoFactor);

    // session_expired: nothing stored ("don't remember me")
    let env = setup(no_login()).await;
    env.core
        .login("me@example.com".into(), "secret".into(), None, false)
        .await
        .unwrap();
    env.mock.state.expire_tokens();
    assert!(env.core.refresh_account().await.is_err());
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(auth_events(&env)[0].reason, AuthReason::SessionExpired);
    assert_eq!(env.mock.state.count("user/login"), 1);
}

#[tokio::test]
async fn api_requests_are_capped_at_three_tries() {
    let env = setup(Opts::default()).await;
    env.mock.state.fail_endpoint("user/info", 503, 100);
    assert!(env.core.refresh_account().await.is_err());
    assert_eq!(env.mock.state.count("user/info"), 3);
    // An API-level error (status in the envelope) is not retried.
    let e = env
        .core
        .browse_folder(Some("nope".into()), 1, SortColumn::Name, SortDirection::Asc)
        .await
        .unwrap_err();
    assert_eq!(e, "Error: Folder not found");
    assert_eq!(env.mock.state.count("folder/content"), 1);
}

#[tokio::test]
async fn transient_failure_then_success_is_retried() {
    let env = setup(Opts::default()).await;
    env.mock.state.fail_endpoint("user/info", 502, 2);
    env.core.refresh_account().await.unwrap();
    assert_eq!(env.mock.state.count("user/info"), 3);
}

#[tokio::test]
async fn api_log_is_redacted() {
    let env = setup(no_login()).await;
    let mut s = env.core.get_settings();
    s.api_log = true;
    env.core.set_settings(s).unwrap();
    env.core
        .login("me@example.com".into(), "secret".into(), None, true)
        .await
        .unwrap();
    let _ = env
        .core
        .login("me@example.com".into(), "wrongpass".into(), None, true)
        .await;
    env.core.refresh_account().await.unwrap();
    let log = std::fs::read_to_string(env.dir.path().join("logs/api.log")).unwrap();
    assert!(log.contains("user/login") && log.contains("user/info"));
    assert!(log.contains("status=401") && log.contains("Login or password is wrong"));
    assert!(log.contains("duration="));
    for secret in ["secret", "wrongpass", "tok0", "me@example.com"] {
        assert!(!log.contains(secret), "log leaks {secret}: {log}");
    }
    // Nothing secret in the database files either.
    for entry in std::fs::read_dir(env.data_dir()).unwrap() {
        let bytes = std::fs::read(entry.unwrap().path()).unwrap();
        let hay = String::from_utf8_lossy(&bytes);
        assert!(!hay.contains("secret") && !hay.contains("tok0"));
    }
}

#[tokio::test]
async fn api_log_off_by_default() {
    let env = setup(Opts::default()).await;
    env.core.refresh_account().await.unwrap();
    assert!(!env.dir.path().join("logs/api.log").exists());
}

#[tokio::test]
async fn check_links_batches_of_25_and_statuses() {
    let env = setup(Opts::default()).await;
    let mut text = String::from("Here are links:\n");
    for i in 0..52 {
        let id = format!("{}", 5000 + i);
        env.mock
            .state
            .add_file(&id, &format!("file{i}.bin"), vec![0u8; 10 + i]);
        text.push_str(&format!(
            "https://rapidgator.net/file/{id}/file{i}.bin.html\n"
        ));
    }
    // duplicate (different host spelling), an offline one, noise
    text.push_str("dup https://www.rg.to/file/5000 \n[URL]https://rapidgator.asia/file/9999/gone.rar.html[/URL] http://example.com/file/1\n");
    let res = env.core.check_links(&text, None, true).await.unwrap().links;
    assert_eq!(res.len(), 53);
    assert_eq!(*env.mock.state.batches.lock().unwrap(), vec![25, 25, 3]);
    assert_eq!(res[0].file_id, "5000");
    assert_eq!(res[0].name.as_deref(), Some("file0.bin"));
    assert_eq!(res[0].size, Some(10));
    assert_eq!(res[0].status, LinkStatus::Online);
    assert_eq!(res[51].file_id, "5051");
    let last = &res[52];
    assert_eq!(last.file_id, "9999");
    assert_eq!(last.status, LinkStatus::Offline);
    assert_eq!(last.name.as_deref(), Some("gone.rar"));
}

#[tokio::test]
async fn check_links_failure_marks_unknown() {
    let env = setup(Opts::default()).await;
    env.mock.state.add_file("77", "a.bin", vec![1; 3]);
    env.mock.state.fail_endpoint("file/check_link", 500, 100);
    let res = env
        .core
        .check_links("https://rapidgator.net/file/77", None, true)
        .await
        .unwrap()
        .links;
    assert_eq!(res[0].status, LinkStatus::Unknown);
    assert!(res[0].error.is_some());
    assert_eq!(env.mock.state.count("file/check_link"), 3);
}

fn add_folder(env: &Env, id: &str, name: &str, files: &[&str], subs: &[&str]) {
    env.mock.state.folders.lock().unwrap().insert(
        id.into(),
        MockFolder {
            name: name.into(),
            files: files.iter().map(|s| s.to_string()).collect(),
            folders: subs.iter().map(|s| s.to_string()).collect(),
        },
    );
}

#[tokio::test]
async fn folder_links_are_expanded_recursively_with_pagination() {
    let env = setup(Opts::default()).await;
    for (id, n) in [
        ("201", "one.bin"),
        ("202", "two.bin"),
        ("203", "three.bin"),
        ("204", "four.bin"),
    ] {
        env.mock.state.add_file(id, n, vec![9; 5]);
    }
    add_folder(&env, "10", "Root", &["201", "202"], &["11"]);
    add_folder(&env, "11", "Sub", &["203"], &["12"]);
    add_folder(&env, "12", "Deep", &["204"], &[]);
    env.mock.state.folder_page_size.store(1, Ordering::SeqCst);
    let text = "https://rapidgator.net/file/201 https://rapidgator.net/folder/10/Root.html";
    let res = env.core.check_links(text, None, true).await.unwrap().links;
    let got: Vec<(String, String)> = res
        .iter()
        .map(|l| (l.file_id.clone(), l.relative_dir.clone()))
        .collect();
    // 201 was pasted first (plain link, no dir) and is not duplicated by the folder.
    assert_eq!(
        got,
        vec![
            ("201".into(), "".into()),
            ("202".into(), "Root".into()),
            ("203".into(), "Root/Sub".into()),
            ("204".into(), "Root/Sub/Deep".into())
        ]
    );
    assert!(res.iter().all(|l| l.status == LinkStatus::Online));
    // Root folder needed 2 pages, plus Sub and Deep.
    assert_eq!(env.mock.state.count("folder/content"), 4);
}

#[tokio::test]
async fn browse_and_add_remote() {
    let env = setup(Opts::default()).await;
    let d1 = payload(30_000, 1);
    let d2 = payload(20_000, 2);
    let d3 = payload(10_000, 3);
    env.mock.state.add_file("301", "top.bin", d1.clone());
    env.mock.state.add_file("302", "in_a.bin", d2.clone());
    env.mock.state.add_file("303", "in_b.bin", d3.clone());
    add_folder(&env, "0", "", &["301"], &["20"]);
    add_folder(&env, "20", "Album", &["302"], &["21"]);
    add_folder(&env, "21", "Disc 2", &["303"], &[]);
    let l = env
        .core
        .browse_folder(None, 1, SortColumn::Size, SortDirection::Desc)
        .await
        .unwrap();
    assert_eq!(l.files.len(), 1);
    assert_eq!(l.files[0].file_id, "301");
    assert_eq!(l.files[0].size, 30_000);
    assert_eq!(l.files[0].hash, md5_hex(&d1));
    assert_eq!(l.folders[0].folder_id, "20");
    assert_eq!(l.folders[0].nb_files, 1);
    assert_eq!((l.page, l.total_pages), (1, 1));

    let pid = env
        .core
        .add_remote(
            "mine".into(),
            env.dest_str(),
            None,
            l.files.clone(),
            vec!["20".into()],
            true,
            false,
        )
        .await
        .unwrap();
    for id in ["301", "302", "303"] {
        env.wait_state(id, ItemState::Completed).await;
    }
    assert_eq!(std::fs::read(env.dest().join("top.bin")).unwrap(), d1);
    assert_eq!(
        std::fs::read(env.dest().join("Album/in_a.bin")).unwrap(),
        d2
    );
    assert_eq!(
        std::fs::read(env.dest().join("Album/Disc 2/in_b.bin")).unwrap(),
        d3
    );
    // Hashes came from My Files: no file/info calls at all.
    assert_eq!(env.mock.state.count("file/info"), 0);
    assert!(env
        .core
        .list_packages()
        .unwrap()
        .iter()
        .any(|p| p.id == pid));
    // recent dirs updated
    assert_eq!(
        env.core.get_settings().recent_dest_dirs,
        vec![env.dest_str()]
    );
}
