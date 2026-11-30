//! `add_links_text`: pasted text and link-list pages are checked and queued
//! as one package, with the rules a watch applies.

mod common;
use common::web::*;
use common::*;
use mydownloader_core::*;
use std::time::{Duration, Instant};

fn url(id: &str, name: &str) -> String {
    format!("https://rapidgator.net/file/{id}/{name}.html")
}

fn add_file(env: &Env, id: &str, name: &str) {
    env.mock.state.add_file(id, name, payload(3000, 2));
}

fn packages(env: &Env) -> Vec<DownloadPackage> {
    env.core.list_packages().unwrap()
}

async fn env_plain() -> Env {
    setup(Opts {
        tweak: Some(Box::new(|s| {
            s.package_subfolder = false;
            s.auto_extract = false;
        })),
        ..Default::default()
    })
    .await
}

#[tokio::test]
async fn links_are_checked_and_queued_as_one_package() {
    let env = env_plain().await;
    add_file(&env, "8001", "Moon Garden 第01巻.zip");
    add_file(&env, "8002", "Moon Garden 第02巻.zip");
    let text = format!(
        "see {}\nand {}\n",
        url("8001", "Moon Garden 第01巻.zip"),
        url("8002", "Moon Garden 第02巻.zip")
    );
    let r = env
        .core
        .add_links_text(&text, None, None, None)
        .await
        .unwrap();
    assert_eq!(
        r,
        AddLinksResult {
            queued: 2,
            skipped: 0,
            deferred: false
        }
    );
    let p = packages(&env);
    assert_eq!(p.len(), 1, "one package");
    assert_eq!(p[0].items.len(), 2);
    assert!(p[0].name.contains("Moon Garden"), "{}", p[0].name);
    assert_eq!(p[0].dest_dir, env.dest_str(), "the default destination");
    env.wait_state("8001", ItemState::Completed).await;
    env.wait_state("8002", ItemState::Completed).await;
}

#[tokio::test]
async fn destination_and_package_name_are_taken_when_given() {
    let env = env_plain().await;
    add_file(&env, "8011", "Tide Songs 第01巻.zip");
    let dest = env.dir.path().join("elsewhere");
    let r = env
        .core
        .add_links_text(
            &url("8011", "Tide Songs 第01巻.zip"),
            Some(&dest.to_string_lossy()),
            Some("  My Pick  "),
            Some("https://example.com/tab"),
        )
        .await
        .unwrap();
    assert_eq!(r.queued, 1);
    let p = &packages(&env)[0];
    assert_eq!(p.name, "My Pick");
    assert_eq!(p.dest_dir, dest.to_string_lossy());
    env.wait_state("8011", ItemState::Completed).await;
    assert!(dest.join("Tide Songs 第01巻.zip").exists());
}

#[tokio::test]
async fn offline_existing_and_duplicate_links_are_counted_as_skipped() {
    let env = env_plain().await;
    std::fs::create_dir_all(env.dest().join("shelf")).unwrap();
    std::fs::write(env.dest().join("shelf/[A] Moon Garden v1.cbz"), b"x").unwrap();
    add_file(&env, "8101", "Moon Garden 第01巻.zip"); // exists on disk
    add_file(&env, "8102", "[ServiceA] Glass Orchard 第02巻.zip");
    add_file(&env, "8103", "[ServiceB] Glass Orchard 第02巻.zip"); // the same volume
    add_file(&env, "8104", "Other Tale 第01巻.zip");
    // 8199 is not on the mock: offline
    let text = ["8101", "8102", "8103", "8104", "8199"]
        .iter()
        .map(|id| url(id, "x.zip"))
        .collect::<Vec<_>>()
        .join("\n");
    let r = env
        .core
        .add_links_text(&text, None, None, None)
        .await
        .unwrap();
    assert_eq!((r.queued, r.skipped), (2, 3), "{r:?}");
    let ids: Vec<String> = packages(&env)[0]
        .items
        .iter()
        .map(|i| i.file_id.clone())
        .collect();
    assert_eq!(ids, vec!["8102".to_string(), "8104".to_string()]);
}

#[tokio::test]
async fn the_switches_of_the_settings_are_honoured() {
    let env = env_plain().await;
    let mut s = env.core.get_settings();
    s.skip_duplicate_volumes = false;
    s.skip_existing = false;
    env.core.set_settings(s).unwrap();
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(env.dest().join("Moon Garden 第01巻.zip"), payload(3000, 1)).unwrap();
    add_file(&env, "8201", "Moon Garden 第01巻 (copy).zip");
    add_file(&env, "8202", "[ServiceA] Glass Orchard 第02巻.zip");
    add_file(&env, "8203", "[ServiceB] Glass Orchard 第02巻.zip");
    let text = ["8201", "8202", "8203"]
        .iter()
        .map(|id| url(id, "x.zip"))
        .collect::<Vec<_>>()
        .join("\n");
    let r = env
        .core
        .add_links_text(&text, None, None, None)
        .await
        .unwrap();
    assert_eq!((r.queued, r.skipped), (3, 0), "{r:?}");
}

#[tokio::test]
async fn text_without_a_link_is_rejected_and_nothing_is_created() {
    let env = env_plain().await;
    for t in [
        "",
        "hello world",
        "https://example.com/not-a-list",
        "rapidgator.net",
    ] {
        let e = env.core.add_links_text(t, None, None, None).await;
        // (a plain web address counts as a page URL and fails when read)
        assert!(e.is_err(), "{t:?}");
    }
    let e = env
        .core
        .add_links_text("no links here", None, None, None)
        .await
        .unwrap_err();
    assert!(e.contains("No Rapidgator link"), "{e}");
    assert!(packages(&env).is_empty());
    let huge = "a".repeat(5 * 1024 * 1024);
    assert!(env
        .core
        .add_links_text(&huge, None, None, None)
        .await
        .is_err());
}

#[tokio::test]
async fn a_link_list_page_names_the_package_and_supplies_the_links() {
    let env = env_plain().await;
    let pages = start_pages().await;
    add_file(&env, "8301", "Paper Lanterns 第01巻.zip");
    add_file(&env, "8302", "Paper Lanterns 第02巻.zip");
    let mut body =
        String::from("<html><head><title>Paper Lanterns 第1-2巻 [Raw]</title></head><body>");
    for id in ["8301", "8302"] {
        body.push_str(&format!(
            "<a href=\"https://rapidgator.net/file/{id}/f{id}.zip.html\">f{id}</a>\n"
        ));
    }
    body.push_str("</body></html>");
    pages.set("list", PageSpec::html(&body));
    let r = env
        .core
        .add_links_text(&pages.url("list"), None, None, Some(&pages.url("list")))
        .await
        .unwrap();
    assert_eq!((r.queued, r.skipped), (2, 0), "{r:?}");
    let p = &packages(&env)[0];
    assert!(p.name.contains("Paper Lanterns"), "{}", p.name);
    let t = Instant::now();
    while env.items().iter().any(|i| i.state != ItemState::Completed) {
        assert!(t.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_link_that_is_in_the_list_already_is_not_added_a_second_time() {
    let env = env_plain().await;
    env.mock
        .state
        .chunk_delay_ms
        .store(30, std::sync::atomic::Ordering::SeqCst);
    add_file(&env, "8401", "Salt Road 第01巻.zip");
    env.mock
        .state
        .add_file("8402", "Salt Road 第02巻.zip", payload(600_000, 4));
    add_file(&env, "8403", "Salt Road 第03巻.zip");
    let text = |ids: &[&str]| {
        ids.iter()
            .map(|id| url(id, "x.zip"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    // A double tap: the second send of the same link, while it is running.
    let r = env
        .core
        .add_links_text(&text(&["8402"]), None, None, None)
        .await
        .unwrap();
    assert_eq!((r.queued, r.skipped), (1, 0));
    env.wait_state("8402", ItemState::Downloading).await;
    let r = env
        .core
        .add_links_text(&text(&["8402"]), None, None, None)
        .await
        .unwrap();
    assert_eq!((r.queued, r.skipped), (0, 1), "running: skipped");
    // Paused counts, too.
    let id = packages(&env)[0].items[0].id;
    env.core.pause_items(&[id]).await.unwrap();
    env.wait_state("8402", ItemState::Paused).await;
    let r = env
        .core
        .add_links_text(&text(&["8402"]), None, None, None)
        .await
        .unwrap();
    assert_eq!((r.queued, r.skipped), (0, 1), "paused: skipped");
    // Finished with its file there: skipped; the file gone: added again.
    env.mock
        .state
        .chunk_delay_ms
        .store(0, std::sync::atomic::Ordering::SeqCst);
    let r = env
        .core
        .add_links_text(&text(&["8401"]), None, None, None)
        .await
        .unwrap();
    assert_eq!(r.queued, 1);
    env.wait_state("8401", ItemState::Completed).await;
    let r = env
        .core
        .add_links_text(&text(&["8401"]), None, None, None)
        .await
        .unwrap();
    assert_eq!(
        (r.queued, r.skipped),
        (0, 1),
        "finished, file present: skipped"
    );
    // (existing-file rules also hold it; with them off only the list does)
    let mut s = env.core.get_settings();
    s.skip_existing = false;
    s.skip_duplicate_volumes = false;
    env.core.set_settings(s).unwrap();
    let r = env
        .core
        .add_links_text(&text(&["8401"]), None, None, None)
        .await
        .unwrap();
    assert_eq!((r.queued, r.skipped), (0, 1), "the list alone holds it");
    std::fs::remove_file(env.dest().join("Salt Road 第01巻.zip")).unwrap();
    let r = env
        .core
        .add_links_text(&text(&["8401"]), None, None, None)
        .await
        .unwrap();
    assert_eq!(
        (r.queued, r.skipped),
        (1, 0),
        "finished but the file is gone: added again"
    );
    // A new link next to a listed one: only the new one.
    let r = env
        .core
        .add_links_text(&text(&["8402", "8403"]), None, None, None)
        .await
        .unwrap();
    assert_eq!((r.queued, r.skipped), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn two_sends_at_once_of_the_same_link_add_it_once() {
    let env = env_plain().await;
    for round in 0..5 {
        let id = format!("85{round:02}9");
        add_file(&env, &id, &format!("Reed Songs 第0{round}巻.zip"));
        let u = url(&id, "x.zip");
        let (a, b) = tokio::join!(
            env.core.add_links_text(&u, None, None, None),
            env.core.add_links_text(&u, None, None, None)
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.queued + b.queued, 1, "round {round}: {a:?} {b:?}");
        assert_eq!(a.skipped + b.skipped, 1, "round {round}: {a:?} {b:?}");
        assert_eq!(env.items().iter().filter(|i| i.file_id == id).count(), 1);
    }
}
