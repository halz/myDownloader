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
    // (these tests are about what a watch queues, not where it saves: the
    // package folder has its own tests)
    let env = setup(Opts {
        tweak: Some(Box::new(|s| {
            s.package_subfolder = false;
            // (a package is "being extracted" for a moment after it finishes)
            s.auto_extract = false;
        })),
        ..Default::default()
    })
    .await;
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

// ======================================================================
// "Existing" is never final for a watch; key collisions never drop a book;
// every batch of answers counts.
// ======================================================================

fn page_of(title: &str, ids: &[String]) -> String {
    let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
    page(title, &refs)
}

/// A watch on a page with one link `id` named `name`, destination `dest`.
async fn watch_one(
    env: &Env,
    pages: &MockPages,
    page_name: &str,
    id: &str,
    name: &str,
    dest: &std::path::Path,
) -> WatchPage {
    env.mock.state.add_file(id, name, payload(500, 3));
    pages.set(page_name, PageSpec::html(&page("Some Page", &[id])));
    env.core
        .add_watch(&pages.url(page_name), &dest.to_string_lossy(), 15, true)
        .await
        .unwrap()
}

/// The names the review found colliding: a name that is on disk must not
/// make the other one "existing", and so must not be skipped by a watch.
#[tokio::test]
async fn colliding_names_are_never_taken_for_the_same_book() {
    let (env, pages) = env_with_pages().await;
    // `{T}` is a work title of its own for every case: a finished download
    // of an earlier case must not be what hides a later one.
    let table: &[(&str, &str)] = &[
        ("{T}（１）.zip", "{T}（２）.zip"),
        ("{T} (01).zip", "{T} (12).zip"),
        ("{T} [1].zip", "{T} [2].zip"),
        ("著者名『{T}A』第3巻.zip", "著者名『{T}B』第3巻.zip"),
        ("{T} (上).zip", "{T} (下).zip"),
        ("{T} 「前編」.zip", "{T} 「後編」.zip"),
        ("{T} 第3巻.zip", "{T} 第3話.zip"),
        ("{T} 第3巻.zip", "{T} 第3巻 (Gaiden).zip"),
        ("{T} 第3巻.zip", "{T} 第3巻 [外伝].zip"),
        ("{T} 第3巻.part1.rar", "{T} 第3巻.part2.rar"),
        ("{T} 3.zip", "Scan {T} 3.zip"),
        ("{T}!.zip", "{T}!!.zip"),
    ];
    let words = [
        "Alpha", "Bravo", "Cinder", "Dusk", "Ember", "Fjord", "Glade", "Haven", "Iris", "Juniper",
        "Kestrel", "Lumen",
    ];
    for (n, (on_disk, offered)) in table.iter().enumerate() {
        let t = format!("{} Saga", words[n]);
        let (on_disk, offered) = (on_disk.replace("{T}", &t), offered.replace("{T}", &t));
        let dest = env.dest().join(format!("case{n}"));
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join(&on_disk), b"x").unwrap();
        let w = watch_one(
            &env,
            &pages,
            &format!("c{n}"),
            &format!("62{n:02}"),
            &offered,
            &dest,
        )
        .await;
        assert_eq!(
            (w.added_links, w.skipped_links),
            (1, 0),
            "{on_disk} on disk must not hide {offered}"
        );
    }
    // a folder named after the work does not stand for every volume-less name
    let dest = env.dest().join("folders");
    std::fs::create_dir_all(dest.join("Sample Saga")).unwrap();
    std::fs::write(dest.join("Sample Saga/Sample Saga 第01巻.zip"), b"x").unwrap();
    let w = watch_one(&env, &pages, "grp", "6290", "Sample Saga.zip", &dest).await;
    assert_eq!((w.added_links, w.skipped_links), (1, 0));
    // while the same book under another vendor's naming still is the same
    let dest = env.dest().join("same");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("[Author] Sample Saga 第05巻 [Raw].rar"), b"x").unwrap();
    let w = watch_one(
        &env,
        &pages,
        "same",
        "6291",
        "(一般コミック) Sample Saga v05.zip",
        &dest,
    )
    .await;
    assert_eq!((w.added_links, w.skipped_links), (0, 1));
}

/// The link is held back, counted, judged again at every check without
/// asking the API, and queued once the book is gone.
#[tokio::test]
async fn a_skipped_link_is_judged_again_and_queued_once_it_is_no_longer_existing() {
    let (env, pages) = env_with_pages().await;
    let have = env.dest().join("[Author] Sample Saga 第05巻.zip");
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(&have, b"old copy").unwrap();
    env.mock
        .state
        .add_file("6401", "Sample Saga v05 [Raw].zip", payload(3000, 4));
    pages.set(
        "w",
        PageSpec::html(&page("Sample Saga", &["6401"])).etag("\"e1\""),
    );
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links, w.known_links), (0, 1, 1));
    let asked = env.mock.state.count("file/check_link");
    assert_eq!(asked, 1);
    assert!(packages(&env).is_empty());
    // checked again, unchanged page (304) and changed page: still held back,
    // and never another API call for it
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (0, 1));
    pages.set(
        "w",
        PageSpec::html(&page("Sample Saga", &["6401"])).etag("\"e2\""),
    );
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (0, 1));
    assert_eq!(env.mock.state.count("file/check_link"), asked);
    // the copy on disk goes away: the next check queues the link, from a 304
    std::fs::remove_file(&have).unwrap();
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert!(pages.conditional_hits("w") >= 2);
    assert_eq!((w.added_links, w.skipped_links), (1, 0), "{w:?}");
    assert_eq!(
        env.mock.state.count("file/check_link"),
        asked,
        "no API call"
    );
    env.wait_state("6401", ItemState::Completed).await;
    assert!(env.dest().join("Sample Saga v05 [Raw].zip").exists());
    // it is not queued twice
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 0));
    assert_eq!(packages(&env).len(), 1);
}

#[tokio::test]
async fn a_link_that_leaves_the_page_is_forgotten_and_skip_existing_off_releases_it() {
    let (env, pages) = env_with_pages().await;
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(env.dest().join("Have It 第01巻.zip"), b"x").unwrap();
    std::fs::write(env.dest().join("Have Too 第01巻.zip"), b"x").unwrap();
    add_file(&env, "6411", "Have It 第01巻.zip");
    add_file(&env, "6412", "Have Too 第01巻.zip");
    pages.set("w", PageSpec::html(&page("P", &["6411", "6412"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!(w.skipped_links, 2);
    // the page drops one
    pages.set("w", PageSpec::html(&page("P", &["6412"])));
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.skipped_links, w.known_links, w.added_links), (1, 1, 0));
    // the user turns skipping off: what was held back is queued
    let mut s = env.core.get_settings();
    s.skip_existing = false;
    env.core.set_settings(s).unwrap();
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.skipped_links, w.added_links), (0, 1));
}

/// Part 2 of a split archive that appears one check after part 1 is a new
/// file, not a duplicate of part 1; parts that appear together too.
#[tokio::test]
async fn later_parts_of_a_split_archive_are_queued_not_skipped() {
    let (env, pages) = env_with_pages().await;
    env.mock
        .state
        .add_file("6501", "Sample Saga 第5巻.part1.rar", payload(3000, 2));
    env.mock
        .state
        .add_file("6502", "Sample Saga 第5巻.part2.rar", payload(3000, 3));
    pages.set("w", PageSpec::html(&page("Sample Saga", &["6501"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!(w.added_links, 1);
    env.wait_state("6501", ItemState::Completed).await;
    pages.set("w", PageSpec::html(&page("Sample Saga", &["6501", "6502"])));
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.known_links, w.added_links, w.skipped_links), (2, 2, 0));
    env.wait_state("6502", ItemState::Completed).await;
    // a re-upload of part 2 is the same part: held back
    env.mock.state.add_file(
        "6503",
        "[Raw] Sample Saga 第5巻.part02.rar",
        payload(3000, 3),
    );
    pages.set(
        "w",
        PageSpec::html(&page("Sample Saga", &["6501", "6502", "6503"])),
    );
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (2, 1), "{w:?}");
    // all parts of a new book at once: none hides another
    for (id, n) in [
        ("6511", "New Epic 第1巻.part1.rar"),
        ("6512", "New Epic 第1巻.part2.rar"),
        ("6513", "New Epic 第1巻.part3.rar"),
    ] {
        env.mock.state.add_file(id, n, payload(1000, 5));
    }
    pages.set(
        "w2",
        PageSpec::html(&page("New Epic", &["6511", "6512", "6513"])),
    );
    let w2 = env
        .core
        .add_watch(&pages.url("w2"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w2.added_links, w2.skipped_links), (3, 0));
}

/// A download that is paused (never downloaded) does not make a re-upload
/// "existing" - and neither does a failed one.
#[tokio::test]
async fn only_finished_downloads_count_as_existing() {
    let (env, pages) = env_with_pages().await;
    env.mock
        .state
        .add_file("6601", "Sample Saga 第3巻.zip", payload(3000, 2));
    let pid = env
        .add(
            vec![env.link("6601", "Sample Saga 第3巻.zip", Some(3000))],
            false,
        )
        .await;
    assert_eq!(env.item_by_file("6601").state, ItemState::Paused);
    env.mock
        .state
        .add_file("6602", "[Raw] Sample Saga v03.zip", payload(3000, 3));
    pages.set("w", PageSpec::html(&page("Sample Saga", &["6602"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 0), "{w:?}");
    env.core.remove_packages(&[pid], true).await.unwrap();
    // the finished one does count; once its file is gone, it does not
    env.wait_state("6602", ItemState::Completed).await;
    env.mock
        .state
        .add_file("6604", "Sample Saga 第3巻 [Raw].rar", payload(3000, 4));
    pages.set("w", PageSpec::html(&page("Sample Saga", &["6602", "6604"])));
    // (the file of 6602 is in the destination, which counts as well)
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
}

/// A file left in the AI folder counts only with a name that says which
/// book it is: an AI-failed `001.zip` must not hide the next `001.zip`.
#[tokio::test]
async fn generic_names_in_the_ai_folder_do_not_hide_other_books() {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| {
            s.ai.enabled = true;
            s.ai.provider = AiProvider::OpenaiCompatible;
            s.ai.openai_model = "m".into();
            s.ai.openai_base_url = "http://127.0.0.1:9/v1".into();
            s.package_subfolder = false;
        })),
        ..Default::default()
    })
    .await;
    let pages = start_pages().await;
    let staging = env.dest().join("_AI未処理");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("001.zip"), b"x").unwrap();
    std::fs::write(staging.join("scan_0017.part1.rar"), b"x").unwrap();
    std::fs::write(staging.join("Sample Saga 第9巻.zip"), b"x").unwrap();
    env.mock.state.add_file("6701", "001.zip", payload(300, 1));
    env.mock
        .state
        .add_file("6702", "scan_0017.part1.rar", payload(300, 2));
    env.mock
        .state
        .add_file("6703", "Sample Saga 第9巻.zip", payload(300, 3));
    pages.set(
        "w",
        PageSpec::html(&page("Mixed", &["6701", "6702", "6703"])),
    );
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!(
        (w.added_links, w.skipped_links),
        (2, 1),
        "only the one with a real title is held back: {w:?}"
    );
}

// ----------------------------------------------------------- batches

fn many_links(env: &Env, n: usize, prefix: &str) -> Vec<String> {
    (0..n)
        .map(|i| {
            let id = format!("{prefix}{i:04}");
            env.mock.state.add_file(
                &id,
                &format!("Book Number {i:04} 第1巻.zip"),
                payload(100, 1),
            );
            id
        })
        .collect()
}

#[tokio::test]
async fn answered_batches_are_kept_when_a_later_batch_fails() {
    let (env, pages) = env_with_pages().await;
    let ids = many_links(&env, 60, "73");
    pages.set("w", PageSpec::html(&page_of("Many", &ids)));
    // two batches are answered, the third (all three tries) fails
    env.mock
        .state
        .fail_endpoint_after("file/check_link", 2, 500, 3);
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert!(w.last_error.is_some(), "{w:?}");
    assert_eq!((w.known_links, w.added_links), (50, 50), "{w:?}");
    assert_eq!(packages(&env).len(), 1);
    assert_eq!(packages(&env)[0].items.len(), 50);
    let before = env.mock.state.check_urls.lock().unwrap().len();
    // the next check asks only for the ten that are left
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.last_error, None, "{w:?}");
    assert_eq!((w.known_links, w.added_links), (60, 60));
    let urls = env.mock.state.check_urls.lock().unwrap().clone();
    let second: Vec<&String> = urls[before..].iter().flatten().collect();
    assert_eq!(second.len(), 10, "{second:?}");
    let first_two: std::collections::HashSet<&String> = urls[..2].iter().flatten().collect();
    assert!(second.iter().all(|u| !first_two.contains(*u)));
    // each check queues into one package: the batches of a check share it
    let sizes: Vec<usize> = packages(&env).iter().map(|p| p.items.len()).collect();
    assert_eq!(sizes, vec![50, 10]);
    // nothing was asked twice over the whole run
    let all: Vec<&String> = urls.iter().flatten().collect();
    let uniq: std::collections::HashSet<&&String> = all.iter().collect();
    assert_eq!((all.len(), uniq.len()), (60, 60));
}

#[tokio::test]
async fn a_check_asks_about_at_most_200_new_links_and_carries_the_rest() {
    let (env, pages) = env_with_pages().await;
    let ids = many_links(&env, 450, "74");
    pages.set("w", PageSpec::html(&page_of("Big", &ids)).etag("\"big\""));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.known_links, w.added_links), (200, 200), "{w:?}");
    assert_eq!(
        env.mock.state.count("file/check_link"),
        8,
        "8 batches of 25"
    );
    // the page did not change, but the rest is still owed: no 304 shortcut
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.known_links, w.added_links), (400, 400));
    assert_eq!(env.mock.state.count("file/check_link"), 16);
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.known_links, w.added_links), (450, 450));
    assert_eq!(env.mock.state.count("file/check_link"), 18);
    // all caught up: the validators are kept again and nothing is asked
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.added_links, 450);
    assert_eq!(env.mock.state.count("file/check_link"), 18);
    // no link twice
    let all: Vec<String> = env
        .mock
        .state
        .check_urls
        .lock()
        .unwrap()
        .iter()
        .flatten()
        .cloned()
        .collect();
    let uniq: std::collections::HashSet<&String> = all.iter().collect();
    assert_eq!((all.len(), uniq.len()), (450, 450));
}

#[tokio::test]
async fn recording_a_huge_page_without_downloading_asks_nothing() {
    let (env, pages) = env_with_pages().await;
    let ids: Vec<String> = (0..450).map(|i| format!("75{i:04}")).collect();
    pages.set("w", PageSpec::html(&page_of("Big", &ids)));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, false)
        .await
        .unwrap();
    assert_eq!((w.known_links, w.added_links), (450, 0));
    assert_eq!(env.mock.state.count("file/check_link"), 0);
}

#[tokio::test]
async fn a_page_with_an_absurd_number_of_links_is_reported_not_hammered() {
    let (env, pages) = env_with_pages().await;
    let ids: Vec<String> = (0..2100).map(|i| format!("76{i:04}")).collect();
    pages.set("w", PageSpec::html(&page_of("Absurd", &ids)));
    for download_existing in [true, false] {
        let url = if download_existing { "w" } else { "w2" };
        pages.set(url, PageSpec::html(&page_of("Absurd", &ids)));
        let w = env
            .core
            .add_watch(&pages.url(url), &env.dest_str(), 15, download_existing)
            .await
            .unwrap();
        let e = w.last_error.clone().unwrap_or_default();
        assert!(e.contains("2100") && e.contains("2000"), "{e}");
        assert_eq!((w.known_links, w.added_links), (0, 0));
    }
    assert_eq!(env.mock.state.count("file/check_link"), 0);
    assert!(packages(&env).is_empty());
}

#[tokio::test]
async fn unreadable_pages_and_switched_off_watches_are_rejected_with_a_clear_text() {
    let (env, pages) = env_with_pages().await;
    pages.set("gone", PageSpec::status(500));
    let e = env
        .core
        .add_watch(&pages.url("gone"), &env.dest_str(), 15, true)
        .await
        .unwrap_err();
    assert!(e.starts_with("The page could not be read"), "{e}");
    assert!(e.contains("500"), "{e}");
    assert!(env.core.list_watches().unwrap().is_empty());
    pages.set("ok", PageSpec::html(&page("T", &[])));
    let w = env
        .core
        .add_watch(&pages.url("ok"), &env.dest_str(), 15, false)
        .await
        .unwrap();
    env.core
        .update_watch(w.id, &env.dest_str(), 15, false)
        .await
        .unwrap();
    let e = env.core.check_watch_now(w.id).await.unwrap_err();
    assert!(
        e.contains("switched off") && e.contains("Switch it on"),
        "{e}"
    );
}

/// One new link, one that exists already and a second service's copy of the
/// new one: queued 1, held back 2, and the first check is reported by what
/// `add_watch` returns, not by an event. Later checks do emit the event.
#[tokio::test]
async fn duplicate_volumes_in_a_watch_queue_one_and_count_the_others_as_skipped() {
    let (env, pages) = env_with_pages().await;
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(
        env.dest().join("[ServiceA] Sample Saga 第01巻.zip"),
        payload(3000, 9),
    )
    .unwrap();
    add_file(&env, "7001", "[ServiceA] Sample Saga 第02巻.zip");
    add_file(&env, "7002", "[ServiceB] Sample Saga 第01巻.zip");
    add_file(&env, "7003", "[ServiceB] Sample Saga 第02巻.zip");
    pages.set(
        "w",
        PageSpec::html(&page("Sample Saga", &["7001", "7002", "7003"])),
    );
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 2), "{w:?}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        env.events_named("watches:added").is_empty(),
        "the first check is reported by add_watch itself"
    );
    env.wait_state("7001", ItemState::Completed).await;
    assert!(env
        .dest()
        .join("[ServiceA] Sample Saga 第02巻.zip")
        .exists());
    assert_eq!(env.items().len(), 1);
    // a later check: two new volumes, each from two services, the second
    // service first on the page
    add_file(&env, "7011", "[ServiceB] Sample Saga 第03巻.zip");
    add_file(&env, "7012", "[ServiceA] Sample Saga 第03巻.zip");
    add_file(&env, "7013", "[ServiceA] Sample Saga 第04巻.zip");
    pages.set(
        "w",
        PageSpec::html(&page(
            "Sample Saga",
            &["7001", "7002", "7003", "7011", "7012", "7013"],
        )),
    );
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (3, 3), "{w:?}");
    env.wait_event(|e| e.name() == "watches:added").await;
    let ev = env.events_named("watches:added");
    assert_eq!(ev.len(), 1, "{ev:?}");
    assert_eq!(
        ev[0].payload(),
        serde_json::json!({"watchId": w.id, "title": "Sample Saga", "count": 2, "skipped": 1})
    );
    env.wait_state("7011", ItemState::Completed).await;
    env.wait_state("7013", ItemState::Completed).await;
    // the second service's copy was not queued
    assert!(env.items().iter().all(|i| i.file_id != "7012"));
    // held links are judged again later: still held while their volume is there
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (3, 3), "{w:?}");
    assert_eq!(env.items().len(), 3);
    // and released when the volume is gone (the file and the list entry)
    let it = env.item_by_file("7011");
    env.core.remove_items(&[it.id], true).await.unwrap();
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.skipped_links, 2, "{w:?}");
    assert_eq!(env.items().len(), 3);
    assert!(env.items().iter().any(|i| i.file_id == "7012"));
}

/// With the setting off, nothing of this applies.
#[tokio::test]
async fn duplicate_volumes_are_all_queued_when_the_setting_is_off() {
    let (env, pages) = env_with_pages().await;
    let mut s = env.core.get_settings();
    s.skip_duplicate_volumes = false;
    env.core.set_settings(s).unwrap();
    add_file(&env, "7101", "[ServiceA] Sample Saga 第02巻.zip");
    add_file(&env, "7102", "[ServiceB] Sample Saga 第02巻.zip");
    pages.set("w", PageSpec::html(&page("Sample Saga", &["7101", "7102"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (2, 0), "{w:?}");
}

/// A watch's packages follow the `packageSubfolder` setting.
#[tokio::test]
async fn a_watch_package_follows_the_package_folder_setting() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    add_file(&env, "7201", "Sample Saga 第01巻.zip");
    pages.set(
        "w",
        PageSpec::html(&page("Sample Saga 第1-3巻 [Raw]", &["7201"])),
    );
    env.core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    env.wait_state("7201", ItemState::Completed).await;
    // the package is named after the clean page title
    assert!(
        env.dest()
            .join("Sample Saga/Sample Saga 第01巻.zip")
            .exists(),
        "{:?}",
        std::fs::read_dir(env.dest()).map(|r| r.flatten().map(|e| e.path()).collect::<Vec<_>>())
    );
    let env = setup(Opts {
        tweak: Some(Box::new(|s| s.package_subfolder = false)),
        ..Default::default()
    })
    .await;
    let pages = start_pages().await;
    add_file(&env, "7202", "Sample Saga 第01巻.zip");
    pages.set("w", PageSpec::html(&page("Sample Saga", &["7202"])));
    env.core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    env.wait_state("7202", ItemState::Completed).await;
    assert!(env.dest().join("Sample Saga 第01巻.zip").exists());
}

/// A held duplicate stays held while the copy that stands in for it exists,
/// whatever that copy is called now; it is released when that copy is gone.
#[tokio::test]
async fn a_held_duplicate_survives_the_kept_copy_being_renamed() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "7401", "[ServiceA] Sample Saga 第02巻.zip");
    add_file(&env, "7402", "[ServiceB] Sample Saga 第02巻.zip");
    pages.set("w", PageSpec::html(&page("Sample Saga", &["7401", "7402"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
    env.wait_state("7401", ItemState::Completed).await;
    // the kept copy gets another name (what the AI step or a batch rename
    // does)
    let kept = env.item_by_file("7401").id;
    let rows = env
        .core
        .rename_items(
            &[kept],
            &RenameOptions {
                find: "Sample Saga".into(),
                replace: "Something Else".into(),
                regex: false,
                case_sensitive: true,
            },
        )
        .await
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Ok, "{rows:?}");
    for _ in 0..2 {
        let w = env.core.check_watch_now(w.id).await.unwrap();
        assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
        assert_eq!(env.items().len(), 1, "the duplicate was queued");
    }
    // a restart does not change that
    // the kept copy is removed with its file: the held link is released
    env.core.remove_items(&[kept], true).await.unwrap();
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.skipped_links, 0, "{w:?}");
    assert_eq!(env.items().len(), 1);
    assert_eq!(env.items()[0].file_id, "7402");
}

/// A held link from before the stand-in column existed (no stand-in) is
/// judged by its name, as it always was.
#[tokio::test]
async fn a_held_link_without_a_stand_in_is_judged_by_name_as_before() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "7451", "[ServiceA] Sample Saga 第02巻.zip");
    add_file(&env, "7452", "[ServiceB] Sample Saga 第02巻.zip");
    pages.set("w", PageSpec::html(&page("Sample Saga", &["7451", "7452"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
    env.wait_state("7451", ItemState::Completed).await;
    let c = rusqlite::Connection::open(env.data_dir().join("mydownloader.sqlite3")).unwrap();
    let n = c
        .execute(
            "UPDATE watch_links SET stand_in=NULL WHERE status='skipped'",
            [],
        )
        .unwrap();
    assert_eq!(n, 1);
    // still held while its name is there ...
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
    // (the re-judgement has recorded a stand-in meanwhile: an old row again)
    let n = c
        .execute(
            "UPDATE watch_links SET stand_in=NULL WHERE status='skipped'",
            [],
        )
        .unwrap();
    assert_eq!(n, 1);
    // ... released once it is not (the kept copy was renamed)
    let kept = env.item_by_file("7451").id;
    env.core
        .rename_items(
            &[kept],
            &RenameOptions {
                find: "Sample Saga".into(),
                replace: "Something Else".into(),
                regex: false,
                case_sensitive: true,
            },
        )
        .await
        .unwrap();
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (2, 0), "{w:?}");
}

fn rename_opts(find: &str, replace: &str) -> RenameOptions {
    RenameOptions {
        find: find.into(),
        replace: replace.into(),
        regex: false,
        case_sensitive: true,
    }
}

/// Three services' copies of one volume: the first is kept; when it is
/// removed the second is kept and the third is held behind *it*, so renaming
/// the second does not release the third.
#[tokio::test]
async fn the_stand_in_follows_a_new_keeper() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "7601", "[ServiceA] Sample Saga 第02巻.zip");
    add_file(&env, "7602", "[ServiceB] Sample Saga 第02巻.zip");
    add_file(&env, "7603", "[ServiceC] Sample Saga 第02巻.zip");
    pages.set(
        "w",
        PageSpec::html(&page("Sample Saga", &["7601", "7602", "7603"])),
    );
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 2), "{w:?}");
    env.wait_state("7601", ItemState::Completed).await;
    // the first copy goes: the second is queued, the third stays held
    let a = env.item_by_file("7601").id;
    env.core.remove_items(&[a], true).await.unwrap();
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (2, 1), "{w:?}");
    env.wait_state("7602", ItemState::Completed).await;
    assert_eq!(env.items().len(), 1);
    // the second is renamed: the third stays held, across checks
    let b = env.item_by_file("7602").id;
    let rows = env
        .core
        .rename_items(&[b], &rename_opts("Sample Saga", "Something Else"))
        .await
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Ok, "{rows:?}");
    for _ in 0..2 {
        let w = env.core.check_watch_now(w.id).await.unwrap();
        assert_eq!((w.added_links, w.skipped_links), (2, 1), "{w:?}");
        assert_eq!(env.items().len(), 1, "the third copy was queued");
    }
    // the second is removed: the third is queued
    env.core.remove_items(&[b], true).await.unwrap();
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.skipped_links, 0, "{w:?}");
    assert_eq!(env.items().len(), 1);
    assert_eq!(env.items()[0].file_id, "7603");
}

/// A link held because the volume is there (a finished download, not one
/// this watch queued) is held behind that item: renaming it does not release
/// the link.
#[tokio::test]
async fn a_link_held_because_a_finished_item_has_the_volume_stays_held_after_a_rename() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "7701", "[ServiceA] Sample Saga 第02巻.zip");
    add_file(&env, "7702", "[ServiceB] Sample Saga 第02巻.zip");
    env.add(
        vec![env.link("7701", "[ServiceA] Sample Saga 第02巻.zip", Some(3000))],
        true,
    )
    .await;
    env.wait_state("7701", ItemState::Completed).await;
    pages.set("w", PageSpec::html(&page("Sample Saga", &["7702"])));
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (0, 1), "{w:?}");
    let a = env.item_by_file("7701").id;
    let rows = env
        .core
        .rename_items(&[a], &rename_opts("Sample Saga", "Something Else"))
        .await
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Ok, "{rows:?}");
    for _ in 0..2 {
        let w = env.core.check_watch_now(w.id).await.unwrap();
        assert_eq!((w.added_links, w.skipped_links), (0, 1), "{w:?}");
        assert_eq!(env.items().len(), 1);
    }
    env.core.remove_items(&[a], true).await.unwrap();
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 0), "{w:?}");
}

/// A hold behind a stand-in lasts only while the setting that justifies it is
/// on; with it off the link is judged by name, which (with the settings off)
/// queues it. Switching the settings back on does not re-hold it.
#[tokio::test]
async fn a_held_link_is_released_when_the_setting_that_holds_it_is_switched_off() {
    for (dup, existing) in [(false, true), (true, false), (false, false)] {
        let (env, pages) = env_with_pages().await;
        add_file(&env, "7801", "[ServiceA] Sample Saga 第02巻.zip");
        add_file(&env, "7802", "[ServiceB] Sample Saga 第02巻.zip");
        pages.set("w", PageSpec::html(&page("Sample Saga", &["7801", "7802"])));
        let w = env
            .core
            .add_watch(&pages.url("w"), &env.dest_str(), 15, true)
            .await
            .unwrap();
        assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
        env.wait_state("7801", ItemState::Completed).await;
        // still held by the next check, settings on
        let w = env.core.check_watch_now(w.id).await.unwrap();
        assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
        let mut s = env.core.get_settings();
        s.skip_duplicate_volumes = dup;
        s.skip_existing = existing;
        env.core.set_settings(s).unwrap();
        let w = env.core.check_watch_now(w.id).await.unwrap();
        assert_eq!(
            (w.added_links, w.skipped_links),
            (2, 0),
            "dup {dup}, existing {existing}: {w:?}"
        );
        assert_eq!(env.items().len(), 2);
        // back on: the link was queued, it is not held again
        let mut s = env.core.get_settings();
        s.skip_duplicate_volumes = true;
        s.skip_existing = true;
        env.core.set_settings(s).unwrap();
        let w = env.core.check_watch_now(w.id).await.unwrap();
        assert_eq!((w.added_links, w.skipped_links), (2, 0), "{w:?}");
        assert_eq!(env.items().len(), 2);
    }
}
