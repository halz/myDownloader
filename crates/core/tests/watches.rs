mod common;
use common::web::*;
use common::*;
use mydownloader_core::*;
use std::time::{Duration, Instant};

fn page(title: &str, ids: &[&str]) -> String {
    let mut s = format!("<html><head><title>{title}</title></head><body>");
    for id in ids {
        s.push_str(&format!(
            "<a href=\"https://rapidgator.net/file/{id}/f{id}.zip.html\">f{id}</a>\n"
        ));
    }
    s.push_str("</body></html>");
    s
}

fn add_file(env: &Env, id: &str, name: &str) {
    env.mock.state.add_file(id, name, payload(3000, 2));
}

async fn wait_for(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        if t.elapsed() > Duration::from_secs(15) {
            panic!("timeout waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn packages(env: &Env) -> Vec<DownloadPackage> {
    env.core.list_packages().unwrap()
}

async fn env_with_pages() -> (Env, MockPages) {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    (env, pages)
}

#[tokio::test]
async fn interval_floor_is_enforced_by_the_backend() {
    let (env, pages) = env_with_pages().await;
    pages.set("w", PageSpec::html(&page("T", &[])));
    let e = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 5, false)
        .await
        .unwrap_err();
    assert!(e.contains("at least 15 minutes"), "{e}");
    assert!(env.core.list_watches().unwrap().is_empty());
    assert_eq!(pages.hits("w"), 0, "a rejected add must not read the page");
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, false)
        .await
        .unwrap();
    assert_eq!(w.interval_minutes, 15);
    let e = env
        .core
        .update_watch(w.id, &env.dest_str(), 14, true)
        .await
        .unwrap_err();
    assert!(e.contains("at least 15 minutes"), "{e}");
    assert_eq!(env.core.list_watches().unwrap()[0].interval_minutes, 15);
    let w = env
        .core
        .update_watch(w.id, &env.dest_str(), 60, true)
        .await
        .unwrap();
    assert_eq!(w.interval_minutes, 60);
}

#[tokio::test]
async fn bad_urls_unreadable_pages_and_duplicates_are_rejected() {
    let (env, pages) = env_with_pages().await;
    let d = env.dest_str();
    assert!(env
        .core
        .add_watch("ftp://x.example/a", &d, 30, false)
        .await
        .is_err());
    assert!(env
        .core
        .add_watch("not a url", &d, 30, false)
        .await
        .is_err());
    pages.set("gone", PageSpec::status(404));
    let e = env
        .core
        .add_watch(&pages.url("gone"), &d, 30, false)
        .await
        .unwrap_err();
    assert!(e.contains("404"), "{e}");
    assert!(env.core.list_watches().unwrap().is_empty());
    assert!(env
        .core
        .add_watch(&pages.url("x"), "relative/dir", 30, false)
        .await
        .is_err());
    pages.set("ok", PageSpec::html(&page("T", &[])));
    env.core
        .add_watch(&pages.url("ok"), &d, 30, false)
        .await
        .unwrap();
    let e = env
        .core
        .add_watch(&pages.url("ok"), &d, 30, false)
        .await
        .unwrap_err();
    assert!(e.contains("already"), "{e}");
}

#[tokio::test]
async fn first_check_without_download_existing_only_records() {
    let (env, pages) = env_with_pages().await;
    for id in ["6001", "6002", "6003"] {
        add_file(&env, id, &format!("Sample Saga 第0{}巻.zip", &id[3..]));
    }
    pages.set(
        "w",
        PageSpec::html(&page("Sample Saga 第1-2巻 [Raw]", &["6001", "6002"])),
    );
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, false)
        .await
        .unwrap();
    assert_eq!(w.known_links, 2);
    assert_eq!(w.added_links, 0);
    assert_eq!(w.title, "Sample Saga 第1-2巻 [Raw]");
    assert!(w.last_checked_at.is_some() && w.last_error.is_none());
    assert!(packages(&env).is_empty());
    assert_eq!(
        env.mock.state.count("file/check_link"),
        0,
        "nothing is asked of the API"
    );
    // an addition shows up at the next check
    pages.set(
        "w",
        PageSpec::html(&page(
            "Sample Saga 第1-3巻 [Raw]",
            &["6001", "6002", "6003"],
        )),
    );
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.known_links, 3);
    assert_eq!(w.added_links, 1);
    assert!(w.last_added_at.is_some());
    let pk = packages(&env);
    assert_eq!(pk.len(), 1);
    assert_eq!(
        pk[0].name, "Sample Saga",
        "named from the page's clean title"
    );
    assert_eq!(pk[0].items.len(), 1);
    assert_eq!(pk[0].items[0].file_id, "6003");
    assert_eq!(pk[0].dest_dir, env.dest_str());
    // auto-started
    env.wait_state("6003", ItemState::Completed).await;
    let ev = env.wait_event(|e| e.name() == "watches:added").await;
    match ev {
        CoreEvent::WatchesAdded(a) => {
            assert_eq!((a.watch_id, a.count), (w.id, 1));
            assert_eq!(a.title, "Sample Saga 第1-3巻 [Raw]");
        }
        other => panic!("{other:?}"),
    }
    assert!(!env.events_named("watches:changed").is_empty());
    // an unchanged page queues nothing more
    env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(packages(&env).len(), 1);
}

#[tokio::test]
async fn first_check_with_download_existing_queues_the_current_links() {
    let (env, pages) = env_with_pages().await;
    for id in ["6101", "6102"] {
        add_file(&env, id, &format!("Sample Saga 第0{}巻.zip", &id[3..]));
    }
    pages.set("w", PageSpec::html(&page("Sample Saga", &["6101", "6102"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, true)
        .await
        .unwrap();
    assert_eq!(w.added_links, 2);
    assert_eq!(packages(&env).len(), 1);
    assert_eq!(packages(&env)[0].items.len(), 2);
    env.wait_state("6101", ItemState::Completed).await;
    env.wait_state("6102", ItemState::Completed).await;
    assert!(env.dest().join("Sample Saga 第01巻.zip").exists());
    // source url is kept on the items (rules use it)
    let again = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(again.added_links, 2);
    assert_eq!(packages(&env).len(), 1);
}

#[tokio::test]
async fn existing_files_are_skipped_when_skip_existing_is_on() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "6201", "Have It 第01巻.zip");
    add_file(&env, "6202", "Need It 第01巻.zip");
    std::fs::create_dir_all(env.dest().join("shelf")).unwrap();
    std::fs::write(env.dest().join("shelf/[A] Have It v1.cbz"), b"x").unwrap();
    pages.set("w", PageSpec::html(&page("Books", &["6201", "6202"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, true)
        .await
        .unwrap();
    assert_eq!(w.added_links, 1);
    assert_eq!(
        w.known_links, 2,
        "the existing one is remembered, not asked again"
    );
    assert_eq!(packages(&env)[0].items[0].file_id, "6202");
    // with the switch off the same situation queues everything
    let mut s = env.core.get_settings();
    s.skip_existing = false;
    s.package_name_from_page_title = false;
    env.core.set_settings(s).unwrap();
    add_file(&env, "6203", "Have It 第01巻 (copy).zip");
    pages.set("w2", PageSpec::html(&page("Books Two 第1巻", &["6203"])));
    let w2 = env
        .core
        .add_watch(&pages.url("w2"), &env.dest_str(), 30, true)
        .await
        .unwrap();
    assert_eq!(w2.added_links, 1);
    assert_eq!(
        packages(&env)[1].name,
        "Books Two 第1巻",
        "full title when the switch is off"
    );
}

#[tokio::test]
async fn conditional_get_avoids_reading_an_unchanged_page() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "6301", "A 第01巻.zip");
    add_file(&env, "6302", "A 第02巻.zip");
    pages.set("w", PageSpec::html(&page("A", &["6301"])).etag("\"v1\""));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, false)
        .await
        .unwrap();
    assert_eq!(pages.conditional_hits("w"), 0);
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(pages.hits("w"), 2);
    assert_eq!(
        pages.conditional_hits("w"),
        1,
        "the second read is conditional"
    );
    assert!(w.last_error.is_none());
    assert_eq!(w.known_links, 1);
    assert_eq!(env.mock.state.count("file/check_link"), 0);
    // a changed page (new validator) is read in full
    pages.set(
        "w",
        PageSpec::html(&page("A", &["6301", "6302"])).etag("\"v2\""),
    );
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.added_links, 1);
    assert_eq!(pages.conditional_hits("w"), 2);
    // Last-Modified works as well
    pages.set(
        "lm",
        PageSpec::html(&page("L", &[])).last_modified("Sat, 01 Jan 2028 00:00:00 GMT"),
    );
    let l = env
        .core
        .add_watch(&pages.url("lm"), &env.dest_str(), 30, false)
        .await
        .unwrap();
    env.core.check_watch_now(l.id).await.unwrap();
    assert_eq!(pages.conditional_hits("lm"), 1);
}

#[tokio::test]
async fn api_failure_keeps_new_links_unseen_and_they_are_retried() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "6401", "B 第01巻.zip");
    add_file(&env, "6402", "B 第02巻.zip");
    pages.set("w", PageSpec::html(&page("B", &["6401"])).etag("\"a\""));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, false)
        .await
        .unwrap();
    pages.set(
        "w",
        PageSpec::html(&page("B", &["6401", "6402"])).etag("\"b\""),
    );
    env.mock.state.fail_endpoint("file/check_link", 500, 1000);
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert!(
        w.last_error
            .as_deref()
            .is_some_and(|e| e.contains("Rapidgator")),
        "{:?}",
        w.last_error
    );
    assert_eq!(w.known_links, 1, "the new link is not marked as seen");
    assert!(packages(&env).is_empty());
    // the failed check does not retry by itself
    let hits = pages.hits("w");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(pages.hits("w"), hits);
    // the API works again: the page is read in full (no 304 from a stale validator)
    env.mock.state.fail_endpoint("file/check_link", 500, 0);
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert!(w.last_error.is_none(), "{:?}", w.last_error);
    assert_eq!(w.added_links, 1);
    assert_eq!(packages(&env)[0].items[0].file_id, "6402");
}

#[tokio::test]
async fn api_hold_blocks_the_check_without_marking_anything() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "6501", "C 第01巻.zip");
    add_file(&env, "6502", "C 第02巻.zip");
    pages.set("w", PageSpec::html(&page("C", &["6501"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, false)
        .await
        .unwrap();
    // put the queue on hold: a download whose file info keeps failing
    add_file(&env, "6599", "Held.zip");
    env.mock.state.fail_endpoint("file/info", 500, 100_000);
    env.add(vec![env.link("6599", "Held.zip", Some(3000))], true)
        .await;
    wait_for("the API hold", || !env.core.get_api_status().available).await;
    pages.set("w", PageSpec::html(&page("C", &["6501", "6502"])));
    let asked = env.mock.state.count("file/check_link");
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert!(
        w.last_error
            .as_deref()
            .is_some_and(|e| e.contains("on hold")),
        "{:?}",
        w.last_error
    );
    assert_eq!(
        env.mock.state.count("file/check_link"),
        asked,
        "the API is not asked during a hold"
    );
    assert_eq!(w.known_links, 1);
    // the hold ends: the link is picked up
    env.mock.state.fail_endpoint("file/info", 500, 0);
    env.core.resume_api();
    wait_for("the hold to end", || env.core.get_api_status().available).await;
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert!(w.last_error.is_none(), "{:?}", w.last_error);
    assert_eq!(w.added_links, 1);
}

#[tokio::test]
async fn offline_links_are_not_asked_again_within_a_day() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "6601", "D 第01巻.zip");
    add_file(&env, "6603", "D 第03巻.zip");
    // 6602 is not on the mock: the API says NO ACCESS
    pages.set("w", PageSpec::html(&page("D", &["6601", "6602"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, true)
        .await
        .unwrap();
    assert_eq!(w.added_links, 1);
    assert_eq!(w.known_links, 2);
    assert_eq!(*env.mock.state.batches.lock().unwrap(), vec![2]);
    // a new link appears: only it is asked
    pages.set("w", PageSpec::html(&page("D", &["6601", "6602", "6603"])));
    env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(*env.mock.state.batches.lock().unwrap(), vec![2, 1]);
    // a day later the offline link is asked once more
    let db = rusqlite::Connection::open(env.data_dir().join("mydownloader.sqlite3")).unwrap();
    let old = now() - 25 * 3600;
    db.execute(
        "UPDATE watch_links SET checked_at=?1 WHERE status='offline'",
        [old],
    )
    .unwrap();
    drop(db);
    pages.set(
        "w",
        PageSpec::html(&page("D", &["6601", "6602", "6603", "6604"])),
    );
    add_file(&env, "6604", "D 第04巻.zip");
    env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(*env.mock.state.batches.lock().unwrap(), vec![2, 1, 2]);
    // and it is not asked again right away
    pages.set(
        "w",
        PageSpec::html(&page("D", &["6601", "6602", "6603", "6604", "6605"])),
    );
    add_file(&env, "6605", "D 第05巻.zip");
    env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(*env.mock.state.batches.lock().unwrap(), vec![2, 1, 2, 1]);
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test]
async fn watches_survive_a_restart_and_do_not_requeue() {
    let (mut env, pages) = env_with_pages().await;
    add_file(&env, "6701", "E 第01巻.zip");
    add_file(&env, "6702", "E 第02巻.zip");
    pages.set("w", PageSpec::html(&page("E", &["6701"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 45, true)
        .await
        .unwrap();
    env.wait_state("6701", ItemState::Completed).await;
    env.reopen(&Opts::default()).await;
    let list = env.core.list_watches().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, w.id);
    assert_eq!(list[0].interval_minutes, 45);
    assert_eq!(list[0].known_links, 1);
    assert_eq!(list[0].added_links, 1);
    assert_eq!(packages(&env).len(), 1);
    // nothing new: no duplicate download
    env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(packages(&env).len(), 1);
    pages.set("w", PageSpec::html(&page("E", &["6701", "6702"])));
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.added_links, 2);
    assert_eq!(packages(&env).len(), 2);
    assert_eq!(packages(&env)[1].items.len(), 1);
}

#[tokio::test]
async fn scheduler_runs_due_watches_once_and_never_while_disabled() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "6801", "F 第01巻.zip");
    pages.set("w", PageSpec::html(&page("F", &[])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, false)
        .await
        .unwrap();
    assert_eq!(pages.hits("w"), 1);
    // not due yet: the scheduler (tick 50 ms) leaves it alone
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(pages.hits("w"), 1);
    // due: read once, then it waits for its interval again
    pages.set("w", PageSpec::html(&page("F", &["6801"])));
    env.core.debug_make_watch_due(w.id).unwrap();
    wait_for("the scheduled check", || pages.hits("w") == 2).await;
    wait_for("the link to be queued", || packages(&env).len() == 1).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(pages.hits("w"), 2, "one request per check, no rapid repeat");
    // disabled: never read, not even when overdue; a manual check is refused
    let w = env
        .core
        .update_watch(w.id, &env.dest_str(), 30, false)
        .await
        .unwrap();
    env.core.debug_make_watch_due(w.id).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(pages.hits("w"), 2);
    assert!(env
        .core
        .check_watch_now(w.id)
        .await
        .unwrap_err()
        .contains("switched off"));
    // enabled again and due: it runs
    env.core
        .update_watch(w.id, &env.dest_str(), 30, true)
        .await
        .unwrap();
    env.core.debug_make_watch_due(w.id).unwrap();
    wait_for("the check after enabling", || pages.hits("w") == 3).await;
}

#[tokio::test]
async fn a_failed_scheduled_check_waits_for_the_next_interval() {
    let (env, pages) = env_with_pages().await;
    pages.set("w", PageSpec::html(&page("G", &[])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, false)
        .await
        .unwrap();
    pages.set("w", PageSpec::status(503));
    env.core.debug_make_watch_due(w.id).unwrap();
    wait_for("the failing check", || pages.hits("w") == 2).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(pages.hits("w"), 2, "no rapid retry after a failure");
    let w = env.core.list_watches().unwrap().remove(0);
    assert!(w.last_error.as_deref().unwrap().contains("503"));
    // success clears the error
    pages.set("w", PageSpec::html(&page("G", &[])));
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert!(w.last_error.is_none());
}

#[tokio::test]
async fn failing_add_with_download_existing_keeps_the_watch_and_retries_later() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "6901", "H 第01巻.zip");
    pages.set("w", PageSpec::html(&page("H", &["6901"])));
    env.mock.state.fail_endpoint("file/check_link", 500, 1000);
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, true)
        .await
        .unwrap();
    assert!(w.last_error.is_some());
    assert_eq!(w.known_links, 0);
    assert!(packages(&env).is_empty());
    env.mock.state.fail_endpoint("file/check_link", 500, 0);
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.added_links, 1);
}

#[tokio::test]
async fn remove_keeps_downloads_and_emits_events() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "7001", "I 第01巻.zip");
    pages.set("w", PageSpec::html(&page("I", &["7001"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 30, true)
        .await
        .unwrap();
    env.core.remove_watch(w.id).await.unwrap();
    assert!(env.core.list_watches().unwrap().is_empty());
    assert_eq!(packages(&env).len(), 1);
    wait_for("both change events", || {
        env.events_named("watches:changed").len() >= 2
    })
    .await;
    assert!(env.core.check_watch_now(w.id).await.is_err());
}

#[tokio::test]
async fn watched_files_follow_folder_rules() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "7101", "Ruled 第01巻.zip");
    let target = env.dir.path().join("ruled");
    let mut s = env.core.get_settings();
    s.folder_rules = vec![FolderRule {
        id: "r1".into(),
        name: "by page".into(),
        enabled: true,
        conditions: vec![RuleCondition {
            field: RuleField::SourceUrl,
            op: RuleOp::Contains,
            value: "/p/ruled".into(),
        }],
        dest_dir: target.join("{title}").to_string_lossy().into_owned(),
    }];
    env.core.set_settings(s).unwrap();
    pages.set("ruled", PageSpec::html(&page("Ruled", &["7101"])));
    env.core
        .add_watch(&pages.url("ruled"), &env.dest_str(), 30, true)
        .await
        .unwrap();
    env.wait_state("7101", ItemState::Completed).await;
    assert!(target.join("Ruled/Ruled 第01巻.zip").exists());
    assert!(!env.dest().join("Ruled 第01巻.zip").exists());
    // the package's own folder was never used: "open folder" shows where the file is
    let pid = packages(&env)[0].id;
    let shown = env.core.package_dir(pid).unwrap();
    if env.dest().is_dir() {
        assert_eq!(shown, env.dest());
    } else {
        assert_eq!(shown, target.join("Ruled"));
    }
    match env
        .core
        .reveal_target(packages(&env)[0].items[0].id)
        .unwrap()
    {
        RevealTarget::File(p) => assert_eq!(p, target.join("Ruled/Ruled 第01巻.zip")),
        other => panic!("{other:?}"),
    }
    // removing with files deletes the file in the rule's folder
    env.core.remove_packages(&[pid], true).await.unwrap();
    assert!(!target.join("Ruled/Ruled 第01巻.zip").exists());
}
