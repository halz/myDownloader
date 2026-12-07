//! Watches with their own package settings (name, folder, password), the
//! links the user dealt with in the add dialog (`seen_links`) and long
//! check intervals.

mod common;
use common::web::*;
use common::*;
use mydownloader_core::*;
use std::sync::Arc;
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

async fn env_with_pages() -> (Env, MockPages) {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| {
            s.auto_extract = false;
            s.package_name_from_page_title = true;
        })),
        ..Default::default()
    })
    .await;
    (env, start_pages().await)
}

fn packages(env: &Env) -> Vec<DownloadPackage> {
    env.core.list_packages().unwrap()
}

async fn all_done(env: &Env) {
    let t = Instant::now();
    while env.items().iter().any(|i| i.state != ItemState::Completed) {
        assert!(t.elapsed() < Duration::from_secs(20), "{:?}", env.items());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn opts(name: Option<&str>, folder: Option<bool>, pw: Option<&str>) -> WatchOptions {
    WatchOptions {
        package_name: name.map(String::from),
        package_subfolder: folder,
        password: pw.map(String::from),
        seen_links: None,
    }
}

// ----------------------------------------------------------- package settings

#[tokio::test]
async fn a_watch_makes_its_packages_with_its_own_name_folder_and_password() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "9101", "Salt Road 第01巻.zip");
    add_file(&env, "9102", "Salt Road 第02巻.zip");
    add_file(&env, "9103", "Salt Road 第03巻.zip");
    pages.set(
        "w",
        PageSpec::html(&page("Some Other Title [Raw]", &["9101", "9102"])),
    );
    let w = env
        .core
        .add_watch_for(
            &pages.url("w"),
            &env.dest_str(),
            15,
            true,
            opts(Some("  Salt Road  "), Some(true), Some("  secret-pw\t")),
            false,
        )
        .await
        .unwrap();
    // The name is trimmed, the settings are shown.
    assert_eq!(w.package_name.as_deref(), Some("Salt Road"));
    assert!(w.package_subfolder);
    assert_eq!(w.password.as_deref(), Some("secret-pw"));
    assert_eq!(w.added_links, 2);
    // The package has the watch's name (not the page title) and a password.
    let p = packages(&env);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].name, "Salt Road");
    assert!(p[0].has_password);
    all_done(&env).await;
    let folder = env.dest().join("Salt Road");
    assert!(
        folder.join("Salt Road 第01巻.zip").exists(),
        "{:?}",
        env.items()
    );
    assert!(folder.join("Salt Road 第02巻.zip").exists());

    // A later volume: its package goes to the same folder, not beside it.
    pages.set(
        "w",
        PageSpec::html(&page("Some Other Title [Raw]", &["9101", "9102", "9103"])),
    );
    env.core.check_watch_now(w.id).await.unwrap();
    all_done(&env).await;
    let p = packages(&env);
    assert_eq!(
        p.len(),
        2,
        "one package for each check that found something"
    );
    assert!(p.iter().all(|p| p.name == "Salt Road" && p.has_password));
    assert!(
        folder.join("Salt Road 第03巻.zip").exists(),
        "the new volume is in the same folder"
    );
    let dirs: Vec<_> = std::fs::read_dir(env.dest())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(dirs, vec!["Salt Road".to_string()], "no `Salt Road (1)`");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3);
}

#[tokio::test]
async fn a_second_package_of_the_same_name_reuses_the_folder_and_never_overwrites() {
    let (env, pages) = env_with_pages().await;
    // The same file name again (a re-upload under another id): the file is
    // numbered, the folder is not.
    env.mock
        .state
        .add_file("9201", "Reed Songs 第01巻.zip", payload(3000, 1));
    env.mock
        .state
        .add_file("9202", "Reed Songs 第01巻.zip", payload(3100, 7));
    pages.set("w", PageSpec::html(&page("Reed Songs", &["9201"])));
    let w = env
        .core
        .add_watch_for(
            &pages.url("w"),
            &env.dest_str(),
            15,
            true,
            opts(Some("Reed Songs"), Some(true), None),
            false,
        )
        .await
        .unwrap();
    all_done(&env).await;
    pages.set("w", PageSpec::html(&page("Reed Songs", &["9201", "9202"])));
    // (the second one is a duplicate volume of the first: let it through)
    let mut s = env.core.get_settings();
    s.skip_existing = false;
    s.skip_duplicate_volumes = false;
    env.core.set_settings(s).unwrap();
    env.core.check_watch_now(w.id).await.unwrap();
    all_done(&env).await;
    let folder = env.dest().join("Reed Songs");
    let mut files: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(files.contains(&"Reed Songs 第01巻.zip".to_string()));
    assert_eq!(
        std::fs::read_dir(env.dest()).unwrap().count(),
        1,
        "one folder"
    );
    // the first file still has its own bytes
    assert_eq!(
        std::fs::read(folder.join("Reed Songs 第01巻.zip")).unwrap(),
        payload(3000, 1)
    );
}

#[tokio::test]
async fn without_a_name_the_page_title_names_the_package_as_before_and_the_folder_flag_is_the_watchs(
) {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "9301", "Glass Orchard 第01巻.zip");
    pages.set(
        "w",
        PageSpec::html(&page("Glass Orchard 第1巻 [Raw]", &["9301"])),
    );
    // Folder off for this watch although the global setting is on.
    assert!(env.core.get_settings().package_subfolder);
    let w = env
        .core
        .add_watch_for(
            &pages.url("w"),
            &env.dest_str(),
            15,
            true,
            opts(None, Some(false), None),
            false,
        )
        .await
        .unwrap();
    assert_eq!(w.package_name, None);
    assert!(!w.package_subfolder);
    assert_eq!(w.password, None);
    let p = packages(&env);
    assert!(p[0].name.contains("Glass Orchard"), "{}", p[0].name);
    assert!(!p[0].has_password);
    all_done(&env).await;
    assert!(
        env.dest().join("Glass Orchard 第01巻.zip").exists(),
        "straight into the destination"
    );
    // No option given: the global setting at that moment.
    add_file(&env, "9302", "Paper Lanterns 第01巻.zip");
    pages.set("w2", PageSpec::html(&page("Paper Lanterns", &["9302"])));
    let w2 = env
        .core
        .add_watch(&pages.url("w2"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert!(w2.package_subfolder);
}

#[tokio::test]
async fn package_settings_of_a_watch_can_be_changed_and_cleared() {
    let (env, pages) = env_with_pages().await;
    pages.set("w", PageSpec::html(&page("T", &[])));
    let w = env
        .core
        .add_watch_for(
            &pages.url("w"),
            &env.dest_str(),
            15,
            false,
            opts(Some("A"), Some(true), Some("pw")),
            false,
        )
        .await
        .unwrap();
    // Nothing given: nothing changes.
    let u = env
        .core
        .update_watch_for(
            w.id,
            &env.dest_str(),
            30,
            true,
            WatchPackageUpdate::default(),
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        (
            u.package_name.as_deref(),
            u.package_subfolder,
            u.password.as_deref()
        ),
        (Some("A"), true, Some("pw"))
    );
    // Changed; a blank name or password is none.
    let u = env
        .core
        .update_watch_for(
            w.id,
            &env.dest_str(),
            30,
            true,
            WatchPackageUpdate {
                package_name: Some(Some("  B C ".into())),
                package_subfolder: Some(false),
                password: Some(Some("".into())),
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        (
            u.package_name.as_deref(),
            u.package_subfolder,
            u.password.as_deref()
        ),
        (Some("B C"), false, None)
    );
    let u = env
        .core
        .update_watch_for(
            w.id,
            &env.dest_str(),
            30,
            true,
            WatchPackageUpdate {
                package_name: Some(Some("   ".into())),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(u.package_name, None);
    assert_eq!(env.core.list_watches().unwrap()[0].package_name, None);
    // One field at a time: the others stay.
    env.core
        .update_watch_for(
            w.id,
            &env.dest_str(),
            30,
            true,
            WatchPackageUpdate {
                package_name: Some(Some("C".into())),
                password: Some(Some("  pw2 ".into())),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    let u = env
        .core
        .update_watch_for(
            w.id,
            &env.dest_str(),
            30,
            true,
            WatchPackageUpdate {
                package_subfolder: Some(true),
                ..Default::default()
            },
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        (
            u.package_name.as_deref(),
            u.package_subfolder,
            u.password.as_deref()
        ),
        (Some("C"), true, Some("pw2"))
    );
}

#[tokio::test]
async fn a_folder_name_is_made_safe_when_the_folder_is_made() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "9401", "Moon Garden 第01巻.zip");
    pages.set("w", PageSpec::html(&page("T", &["9401"])));
    let w = env
        .core
        .add_watch_for(
            &pages.url("w"),
            &env.dest_str(),
            15,
            true,
            opts(Some("a/b:c"), Some(true), None),
            false,
        )
        .await
        .unwrap();
    assert_eq!(w.package_name.as_deref(), Some("a/b:c"), "shown as given");
    all_done(&env).await;
    // The folder is below the destination, never outside it.
    let mut inside = false;
    for e in std::fs::read_dir(env.dest()).unwrap() {
        let p = e.unwrap().path();
        assert!(p.is_dir());
        assert!(!p
            .file_name()
            .unwrap()
            .to_string_lossy()
            .contains(['/', ':']));
        inside = p.join("Moon Garden 第01巻.zip").exists();
    }
    assert!(inside);
}

// ------------------------------------------------------------ old watches

#[tokio::test]
async fn old_watches_keep_their_behaviour_through_the_migration() {
    for (global, expect) in [(Some(false), false), (Some(true), true), (None, true)] {
        let mock = start_mock().await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        {
            // A database as 0.3.0 left it.
            let c =
                rusqlite::Connection::open(dir.path().join("data/mydownloader.sqlite3")).unwrap();
            c.execute_batch(
                "CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE watches(
                    id INTEGER PRIMARY KEY AUTOINCREMENT, url TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                    interval_minutes INTEGER NOT NULL, dest_dir TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
                    last_checked_at INTEGER, last_added_at INTEGER, last_error TEXT, etag TEXT, last_modified TEXT,
                    next_check_at INTEGER NOT NULL DEFAULT 0, added_links INTEGER NOT NULL DEFAULT 0,
                    restricted INTEGER NOT NULL DEFAULT 0);
                 INSERT INTO watches(url,title,interval_minutes,dest_dir,next_check_at) VALUES('http://127.0.0.1:1/p','Old',60,'/dl',99999999999);",
            )
            .unwrap();
            if let Some(g) = global {
                c.execute(
                    "INSERT INTO kv(key,value) VALUES('settings', ?1)",
                    [format!("{{\"packageSubfolder\":{g}}}")],
                )
                .unwrap();
            }
        }
        let store = Arc::new(MemoryCredentialStore::new());
        let core = Core::open(config(&mock.api, dir.path(), store, &Opts::default()))
            .await
            .unwrap();
        let w = &core.list_watches().unwrap()[0];
        assert_eq!(w.package_subfolder, expect, "global {global:?}");
        assert_eq!(w.package_name, None);
        assert_eq!(w.password, None);
        assert_eq!(w.interval_minutes, 60);
        // And a changed global setting later does not move the old watch.
        let mut s = core.get_settings();
        s.package_subfolder = !s.package_subfolder;
        core.set_settings(s).unwrap();
        assert_eq!(core.list_watches().unwrap()[0].package_subfolder, expect);
    }
}

// ------------------------------------------------------------- seen links

fn url(id: &str) -> String {
    format!("https://rapidgator.net/file/{id}/f{id}.zip.html")
}

#[tokio::test]
async fn links_the_user_dealt_with_are_never_downloaded_the_rest_of_the_page_is() {
    let (env, pages) = env_with_pages().await;
    let ids = ["9501", "9502", "9503", "9504", "9505"];
    for (n, id) in ids.iter().enumerate() {
        add_file(&env, id, &format!("Tide Songs 第0{}巻.zip", n + 1));
    }
    pages.set("w", PageSpec::html(&page("Tide Songs", &ids)));
    let mut o = opts(Some("Tide Songs"), Some(true), Some("pw"));
    o.seen_links = Some(vec![
        url("9502"),                                       // unticked by hand
        "https://rapidgator.net/file/9504".to_string(),    // another spelling of a link
        "https://example.com/post/1".to_string(),          // not a file link: ignored
        "https://rapidgator.net/folder/777/x".to_string(), // a folder link: ignored
        "not a url".to_string(),
        url("9999"), // not on the page at all
    ]);
    // `downloadExisting` false: ignored when links are given.
    let w = env
        .core
        .add_watch_for(&pages.url("w"), &env.dest_str(), 15, false, o, false)
        .await
        .unwrap();
    // 9501, 9503 and 9505 are new: queued. 9502 and 9504 never.
    assert_eq!(w.added_links, 3, "{w:?}");
    assert_eq!(w.skipped_links, 0);
    let mut queued: Vec<String> = env.items().iter().map(|i| i.file_id.clone()).collect();
    queued.sort();
    assert_eq!(queued, vec!["9501", "9503", "9505"]);
    // known: the five on the page and the one seen elsewhere (9999)
    assert_eq!(w.known_links, 6);
    all_done(&env).await;
    // Later checks never take them either, also when the page changes.
    add_file(&env, "9506", "Tide Songs 第06巻.zip");
    pages.set(
        "w",
        PageSpec::html(&page(
            "Tide Songs",
            &["9501", "9502", "9503", "9504", "9505", "9506"],
        )),
    );
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.added_links, 4);
    let mut queued: Vec<String> = env.items().iter().map(|i| i.file_id.clone()).collect();
    queued.sort();
    assert_eq!(queued, vec!["9501", "9503", "9505", "9506"]);
    assert_eq!(packages(&env).len(), 2);
    assert!(packages(&env).iter().all(|p| p.name == "Tide Songs"));
}

#[tokio::test]
async fn a_seen_link_that_is_a_duplicate_or_existing_is_not_held_or_judged_again() {
    let (env, pages) = env_with_pages().await;
    // 9601 and 9602 are two services' copies of one volume; the user took 9601.
    add_file(&env, "9601", "[ServiceA] Reed Songs 第01巻.zip");
    add_file(&env, "9602", "[ServiceB] Reed Songs 第01巻.zip");
    pages.set("w", PageSpec::html(&page("Reed Songs", &["9601", "9602"])));
    let mut o = opts(Some("Reed Songs"), Some(true), None);
    o.seen_links = Some(vec![url("9601"), url("9602")]);
    let w = env
        .core
        .add_watch_for(&pages.url("w"), &env.dest_str(), 15, true, o, false)
        .await
        .unwrap();
    assert_eq!(
        (w.added_links, w.skipped_links),
        (0, 0),
        "nothing queued, nothing held: {w:?}"
    );
    assert!(env.items().is_empty());
    // Even with the first volume gone from disk and list, they stay unwatched.
    let w = env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (0, 0));
    assert!(env.items().is_empty());
}

#[tokio::test]
async fn five_thousand_seen_links_are_fine_more_are_refused_not_cut() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "9701", "Salt Road 第01巻.zip");
    pages.set("w", PageSpec::html(&page("Salt Road", &["9701"])));
    let seen = |n: usize| -> Option<Vec<String>> {
        Some(
            (0..n)
                .map(|n| url(&format!("{:08}", 10_000_000 + n)))
                .collect(),
        )
    };
    // One too many: refused, nothing read, nothing made.
    let mut o = opts(Some("Salt Road"), Some(true), None);
    o.seen_links = seen(5001);
    let e = env
        .core
        .add_watch_for(&pages.url("w"), &env.dest_str(), 15, true, o, false)
        .await
        .unwrap_err();
    assert!(e.contains("5000"), "{e}");
    assert_eq!(pages.hits("w"), 0);
    assert!(env.core.list_watches().unwrap().is_empty());
    // Exactly 5000: all of them are recorded.
    let mut o = opts(Some("Salt Road"), Some(true), None);
    o.seen_links = seen(5000);
    let w = env
        .core
        .add_watch_for(&pages.url("w"), &env.dest_str(), 15, true, o, false)
        .await
        .unwrap();
    // 5000 recorded + the one link of the page that was queued.
    assert_eq!(w.known_links, 5001);
    assert_eq!(w.added_links, 1);
}

#[tokio::test]
async fn a_failed_write_of_the_seen_links_leaves_no_watch_behind() {
    let (env, pages) = env_with_pages().await;
    add_file(&env, "9711", "Salt Road 第01巻.zip");
    add_file(&env, "9712", "Salt Road 第02巻.zip");
    pages.set("w", PageSpec::html(&page("Salt Road", &["9711", "9712"])));
    // Make every write of a seen link fail.
    {
        let c = rusqlite::Connection::open(env.data_dir().join("mydownloader.sqlite3")).unwrap();
        c.execute_batch(
            "CREATE TRIGGER no_seen BEFORE INSERT ON watch_links BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    }
    let mut o = opts(Some("Salt Road"), Some(true), None);
    o.seen_links = Some(vec![url("9711")]);
    let r = env
        .core
        .add_watch_for(&pages.url("w"), &env.dest_str(), 15, true, o, false)
        .await;
    assert!(r.is_err());
    // No watch that would queue the whole page at its next check.
    assert!(env.core.list_watches().unwrap().is_empty());
    assert!(env.items().is_empty());
}

// ---------------------------------------------------------------- intervals

#[tokio::test]
async fn intervals_go_up_to_366_days_and_no_further() {
    let (env, pages) = env_with_pages().await;
    pages.set("w", PageSpec::html(&page("T", &[])));
    for bad in [0u32, 14, 527_041, 10_000_000, u32::MAX] {
        let e = env
            .core
            .add_watch(&pages.url("w"), &env.dest_str(), bad, false)
            .await
            .unwrap_err();
        assert!(e.contains("interval"), "{bad}: {e}");
        assert!(e.contains("15") || e.contains("527040"), "{e}");
    }
    assert_eq!(pages.hits("w"), 0, "a refused interval reads nothing");
    let w = env
        .core
        .add_watch(&pages.url("w"), &env.dest_str(), 527_040, false)
        .await
        .unwrap();
    assert_eq!(w.interval_minutes, 527_040);
    for bad in [14u32, 527_041, u32::MAX] {
        let e = env
            .core
            .update_watch(w.id, &env.dest_str(), bad, true)
            .await
            .unwrap_err();
        assert!(e.contains("interval"), "{e}");
    }
    assert_eq!(
        env.core.list_watches().unwrap()[0].interval_minutes,
        527_040
    );
    let w = env
        .core
        .update_watch(w.id, &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!(w.interval_minutes, 15);
    let w = env
        .core
        .update_watch(w.id, &env.dest_str(), 60 * 24 * 90, true)
        .await
        .unwrap();
    assert_eq!(w.interval_minutes, 129_600);
}

#[tokio::test]
async fn a_migration_that_was_interrupted_half_way_is_finished_on_the_next_start() {
    // 0.3.1 died after adding `package_name` only (and, in another case,
    // after `package_name` and `password`).
    for extra in ["ALTER TABLE watches ADD COLUMN package_name TEXT;", "ALTER TABLE watches ADD COLUMN package_name TEXT; ALTER TABLE watches ADD COLUMN password TEXT;"] {
        let mock = start_mock().await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        {
            let c = rusqlite::Connection::open(dir.path().join("data/mydownloader.sqlite3")).unwrap();
            c.execute_batch(&format!(
                "CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 CREATE TABLE watches(
                    id INTEGER PRIMARY KEY AUTOINCREMENT, url TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                    interval_minutes INTEGER NOT NULL, dest_dir TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
                    last_checked_at INTEGER, last_added_at INTEGER, last_error TEXT, etag TEXT, last_modified TEXT,
                    next_check_at INTEGER NOT NULL DEFAULT 0, added_links INTEGER NOT NULL DEFAULT 0,
                    restricted INTEGER NOT NULL DEFAULT 0);
                 INSERT INTO watches(url,title,interval_minutes,dest_dir,next_check_at) VALUES('http://127.0.0.1:1/p','Old',60,'/dl',99999999999);
                 INSERT INTO kv(key,value) VALUES('settings','{{\"packageSubfolder\":false}}');
                 {extra}"
            ))
            .unwrap();
        }
        let store = Arc::new(MemoryCredentialStore::new());
        let core = Core::open(config(&mock.api, dir.path(), store, &Opts::default()))
            .await
            .expect("the database opens");
        let w = &core.list_watches().unwrap()[0];
        assert!(!w.package_subfolder, "the global setting at migration time");
        assert_eq!((w.package_name.clone(), w.password.clone()), (None, None));
    }
}

#[tokio::test]
async fn a_migration_that_fails_changes_nothing() {
    let mock = start_mock().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    let path = dir.path().join("data/mydownloader.sqlite3");
    let cols = |p: &std::path::Path| -> Vec<String> {
        let c = rusqlite::Connection::open(p).unwrap();
        let mut st = c
            .prepare("SELECT name FROM pragma_table_info('watches')")
            .unwrap();
        st.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    };
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE watches(
                id INTEGER PRIMARY KEY AUTOINCREMENT, url TEXT NOT NULL, title TEXT NOT NULL DEFAULT '',
                interval_minutes INTEGER NOT NULL, dest_dir TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
                last_checked_at INTEGER, last_added_at INTEGER, last_error TEXT, etag TEXT, last_modified TEXT,
                next_check_at INTEGER NOT NULL DEFAULT 0, added_links INTEGER NOT NULL DEFAULT 0,
                restricted INTEGER NOT NULL DEFAULT 0);
             INSERT INTO watches(url,title,interval_minutes,dest_dir) VALUES('http://127.0.0.1:1/p','Old',60,'/dl');
             CREATE TRIGGER stop BEFORE UPDATE ON watches BEGIN SELECT RAISE(ABORT, 'stop'); END;",
        )
        .unwrap();
    }
    let open = || async {
        Core::open(config(
            &mock.api,
            dir.path(),
            Arc::new(MemoryCredentialStore::new()),
            &Opts::default(),
        ))
        .await
    };
    // The backfill fails: the start fails, and the table is as it was.
    assert!(open().await.is_err());
    let after = cols(&path);
    assert!(
        !after
            .iter()
            .any(|c| c == "package_name" || c == "password" || c == "package_subfolder"),
        "half a migration was left behind: {after:?}"
    );
    // With the cause gone the next start does it all.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("DROP TRIGGER stop;")
        .unwrap();
    let core = open().await.unwrap();
    assert!(core.list_watches().unwrap()[0].package_subfolder);
}
