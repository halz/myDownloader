mod common;
use common::*;
use mydownloader_core::*;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn conns(n: u32) -> Opts {
    Opts {
        tweak: Some(Box::new(move |s| s.connections_per_file = n)),
        ..Default::default()
    }
}

#[tokio::test]
async fn full_download_with_md5_and_events() {
    let env = setup(conns(1)).await;
    let data = payload(300_000, 1);
    env.mock.state.add_file("1001", "movie.bin", data.clone());
    env.mock.state.chunk_delay_ms.store(10, Ordering::SeqCst);
    let pid = env
        .add(vec![env.link("1001", "movie.bin", None)], true)
        .await;
    let it = env.wait_state("1001", ItemState::Completed).await;
    assert_eq!(it.size, 300_000);
    assert_eq!(it.downloaded, 300_000);
    assert!(it.error.is_none());
    assert_eq!(std::fs::read(env.dest().join("movie.bin")).unwrap(), data);
    assert!(!env.dest().join("movie.bin.part").exists());
    assert_eq!(env.mock.state.count("file/info"), 1);
    assert_eq!(env.mock.state.count("file/download"), 1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let done = env.events_named("downloads:package-completed");
    assert_eq!(done.len(), 1);
    match &done[0] {
        CoreEvent::PackageCompleted(p) => {
            assert_eq!(p.package_id, pid);
            assert_eq!(p.dest_dir, env.dest_str());
        }
        _ => unreachable!(),
    }
    assert!(!env.events_named("downloads:changed").is_empty());
    // Progress: sent only for changed items, with speed, and ends at 100 %.
    let prog: Vec<ProgressEvent> = env
        .events_named("downloads:progress")
        .into_iter()
        .map(|e| match e {
            CoreEvent::DownloadsProgress(p) => p,
            _ => unreachable!(),
        })
        .collect();
    assert!(prog.len() >= 3, "{} progress events", prog.len());
    assert!(prog.iter().any(|p| p.total_speed > 0));
    let mut last: Option<ProgressItem> = None;
    for p in &prog {
        for i in &p.items {
            if let Some(l) = &last {
                assert_ne!(l, i, "unchanged item sent twice in a row");
            }
            last = Some(i.clone());
        }
    }
    let l = last.unwrap();
    assert_eq!(
        (l.downloaded, l.state, l.speed),
        (300_000, ItemState::Completed, 0)
    );
    // The JSON shape of an event matches the TS contract.
    let j = serde_json::to_value(&done[0]).unwrap();
    assert_eq!(j["event"], "downloads:package-completed");
    assert_eq!(j["payload"]["packageId"], pid);
}

#[tokio::test]
async fn md5_mismatch_fails_and_removes_file() {
    let env = setup(Opts::default()).await;
    env.mock
        .state
        .add_file("1002", "bad.bin", payload(50_000, 2));
    env.mock
        .state
        .files
        .lock()
        .unwrap()
        .get_mut("1002")
        .unwrap()
        .hash = "0".repeat(32);
    env.add(vec![env.link("1002", "bad.bin", None)], true).await;
    let it = env.wait_state("1002", ItemState::Failed).await;
    assert!(it.error.unwrap().contains("MD5 mismatch"));
    assert!(!env.dest().join("bad.bin").exists());
    assert!(!env.dest().join("bad.bin.part").exists());
    // Fix the remote hash, retry: now it works from zero.
    let good = md5_hex(&payload(50_000, 2));
    env.mock
        .state
        .files
        .lock()
        .unwrap()
        .get_mut("1002")
        .unwrap()
        .hash = good;
    // item has the old hash cached; re-adding resolves it freshly
    env.add(vec![env.link("1002", "bad.bin", None)], true).await;
    let t = Instant::now();
    loop {
        let n = env
            .items()
            .iter()
            .filter(|i| i.state == ItemState::Completed)
            .count();
        if n == 1 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn verify_md5_can_be_disabled() {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| s.verify_md5 = false)),
        ..Default::default()
    })
    .await;
    env.mock.state.add_file("1003", "x.bin", payload(10_000, 3));
    env.mock
        .state
        .files
        .lock()
        .unwrap()
        .get_mut("1003")
        .unwrap()
        .hash = "0".repeat(32);
    env.add(vec![env.link("1003", "x.bin", None)], true).await;
    env.wait_state("1003", ItemState::Completed).await;
}

#[tokio::test]
async fn pause_then_resume_continues_from_saved_offset() {
    let env = setup(conns(1)).await;
    let data = payload(600_000, 4);
    env.mock.state.add_file("1004", "big.bin", data.clone());
    env.mock.state.chunk_delay_ms.store(3, Ordering::SeqCst);
    env.add(vec![env.link("1004", "big.bin", None)], true).await;
    let t = Instant::now();
    while env.item_by_file("1004").downloaded < 100_000 {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let id = env.item_by_file("1004").id;
    env.core.pause_items(&[id]).await.unwrap();
    let paused = env.item_by_file("1004");
    assert_eq!(paused.state, ItemState::Paused);
    assert!(paused.downloaded >= 100_000 && paused.downloaded < 600_000);
    assert!(env.dest().join("big.bin.part").exists());
    let n_ranges = env.mock.state.ranges.lock().unwrap().len();
    // stays paused
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(env.item_by_file("1004").state, ItemState::Paused);
    assert_eq!(env.mock.state.ranges.lock().unwrap().len(), n_ranges);

    env.mock.state.chunk_delay_ms.store(0, Ordering::SeqCst);
    env.core.start_items(&[id]).unwrap();
    env.wait_state("1004", ItemState::Completed).await;
    assert_eq!(std::fs::read(env.dest().join("big.bin")).unwrap(), data);
    // The resumed request starts exactly at the saved offset (nothing re-downloaded)
    // and a fresh download URL was requested for it.
    let ranges = env.mock.state.ranges.lock().unwrap().clone();
    let resumed = &ranges[n_ranges];
    let start: u64 = resumed
        .trim_start_matches("bytes=")
        .split('-')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(start, paused.downloaded);
    assert_eq!(env.mock.state.count("file/download"), 2);
    assert_eq!(env.mock.state.count("file/info"), 1);
}

#[tokio::test]
async fn dropped_connection_resumes_automatically() {
    let env = setup(conns(1)).await;
    let data = payload(200_000, 5);
    env.mock.state.add_file("1005", "drop.bin", data.clone());
    env.mock.state.drop_after.store(60_000, Ordering::SeqCst);
    env.mock.state.drop_times.store(2, Ordering::SeqCst);
    env.add(vec![env.link("1005", "drop.bin", None)], true)
        .await;
    env.wait_state("1005", ItemState::Completed).await;
    assert_eq!(std::fs::read(env.dest().join("drop.bin")).unwrap(), data);
    let ranges = env.mock.state.ranges.lock().unwrap().clone();
    assert_eq!(ranges.len(), 3, "{ranges:?}");
    let starts: Vec<u64> = ranges
        .iter()
        .map(|r| {
            r.trim_start_matches("bytes=")
                .split('-')
                .next()
                .unwrap()
                .parse()
                .unwrap()
        })
        .collect();
    assert_eq!(starts[0], 0);
    assert!(starts[1] > 0 && starts[1] <= 60_000);
    assert!(starts[2] > starts[1]);
    // Same session URL reused for transient network errors.
    assert_eq!(env.mock.state.count("file/download"), 1);
}

#[tokio::test]
async fn gives_up_after_repeated_failures_without_progress() {
    let env = setup(conns(1)).await;
    env.mock
        .state
        .add_file("1006", "never.bin", payload(50_000, 6));
    env.mock.state.drop_after.store(0, Ordering::SeqCst);
    env.mock.state.drop_times.store(1000, Ordering::SeqCst);
    env.add(vec![env.link("1006", "never.bin", None)], true)
        .await;
    let it = env.wait_state("1006", ItemState::Failed).await;
    assert!(it.error.unwrap().contains("Network error"));
    // max_stall_retries = 4 in test tuning => 5 attempts
    assert_eq!(env.mock.state.ranges.lock().unwrap().len(), 5);
}

#[tokio::test]
async fn expired_download_url_is_refreshed() {
    let env = setup(conns(1)).await;
    let data = payload(80_000, 7);
    env.mock.state.add_file("1007", "url.bin", data.clone());
    env.mock.state.reject_next_dl.store(1, Ordering::SeqCst);
    env.add(vec![env.link("1007", "url.bin", None)], true).await;
    env.wait_state("1007", ItemState::Completed).await;
    assert_eq!(std::fs::read(env.dest().join("url.bin")).unwrap(), data);
    assert_eq!(env.mock.state.count("file/download"), 2);
}

#[tokio::test]
async fn url_refresh_is_capped() {
    let env = setup(conns(1)).await;
    env.mock.state.add_file("1008", "u.bin", payload(10_000, 8));
    env.mock.state.reject_next_dl.store(1000, Ordering::SeqCst);
    env.add(vec![env.link("1008", "u.bin", None)], true).await;
    let it = env.wait_state("1008", ItemState::Failed).await;
    assert!(it.error.unwrap().contains("rejected"));
    assert_eq!(env.mock.state.count("file/download"), 4);
}

#[tokio::test]
async fn segmented_download_uses_parallel_ranges() {
    let env = setup(conns(4)).await;
    let data = payload(100_000, 9);
    env.mock.state.add_file("1009", "seg.bin", data.clone());
    env.mock.state.chunk_delay_ms.store(2, Ordering::SeqCst);
    env.add(vec![env.link("1009", "seg.bin", None)], true).await;
    env.wait_state("1009", ItemState::Completed).await;
    assert_eq!(std::fs::read(env.dest().join("seg.bin")).unwrap(), data);
    let mut ranges = env.mock.state.ranges.lock().unwrap().clone();
    ranges.sort();
    assert_eq!(ranges.len(), 4, "{ranges:?}");
    assert_eq!(env.mock.state.max_dl_active.load(Ordering::SeqCst), 4);
    assert_eq!(env.mock.state.served.load(Ordering::SeqCst), 100_000);
}

#[tokio::test]
async fn falls_back_to_single_connection_without_range_support() {
    let env = setup(conns(4)).await;
    let data = payload(100_000, 10);
    env.mock.state.add_file("1010", "norange.bin", data.clone());
    env.mock.state.ignore_range.store(true, Ordering::SeqCst);
    env.add(vec![env.link("1010", "norange.bin", None)], true)
        .await;
    env.wait_state("1010", ItemState::Completed).await;
    assert_eq!(std::fs::read(env.dest().join("norange.bin")).unwrap(), data);
    let ranges = env.mock.state.ranges.lock().unwrap().clone();
    // 4 optimistic segment requests, then exactly one full-file request.
    assert_eq!(ranges.len(), 5, "{ranges:?}");
    assert!(ranges[4].starts_with("bytes=0-"));
}

/// Was `file_info_failure_skips_md5_but_downloads`: a transient failure must
/// not silently turn verification off. The item waits (queued) for the API.
#[tokio::test]
async fn file_info_failure_holds_the_item_and_never_skips_md5() {
    let env = setup(conns(1)).await;
    let data = payload(30_000, 11);
    env.mock.state.add_file("1011", "noinfo.bin", data.clone());
    env.mock
        .state
        .files
        .lock()
        .unwrap()
        .get_mut("1011")
        .unwrap()
        .hash = "0".repeat(32);
    env.mock.state.fail_endpoint("file/info", 500, 100);
    env.add(vec![env.link("1011", "noinfo.bin", Some(30_000))], true)
        .await;
    let t = Instant::now();
    while env.mock.state.count("file/info") < 3 {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(env.mock.state.count("file/info"), 3, "3-tries cap");
    assert_eq!(env.item_by_file("1011").state, ItemState::Queued);
    assert_eq!(env.mock.state.count("file/download"), 0);
    assert!(!env.core.get_api_status().available);
    // Back to normal: the real hash is fetched and the corrupt file is caught.
    env.mock.state.fail_endpoint("file/info", 500, 0);
    env.core.resume_api();
    let it = env.wait_state("1011", ItemState::Failed).await;
    assert!(it.error.unwrap().contains("MD5 mismatch"));
}

#[tokio::test]
async fn api_error_on_download_fails_with_details() {
    let env = setup(Opts::default()).await;
    // Unknown on the download side => file/info 404 (skipped) and file/download 404.
    env.add(vec![env.link("4040", "ghost.bin", Some(10))], true)
        .await;
    let it = env.wait_state("4040", ItemState::Failed).await;
    assert_eq!(it.error.as_deref(), Some("Error: File not found"));
    assert_eq!(env.mock.state.count("file/download"), 1);
    // retry re-queues
    env.core.retry_items(&[it.id]).unwrap();
    env.wait_state("4040", ItemState::Failed).await;
    assert_eq!(env.mock.state.count("file/download"), 2);
}

#[tokio::test]
async fn session_expiry_during_download_relogs_once() {
    let env = setup(conns(1)).await;
    env.mock
        .state
        .add_file("1012", "s.bin", payload(20_000, 12));
    env.mock
        .state
        .add_file("1013", "t.bin", payload(20_000, 13));
    env.mock.state.expire_tokens();
    env.add(
        vec![
            env.link("1012", "s.bin", None),
            env.link("1013", "t.bin", None),
        ],
        true,
    )
    .await;
    env.wait_state("1012", ItemState::Completed).await;
    env.wait_state("1013", ItemState::Completed).await;
    assert_eq!(env.mock.state.count("user/login"), 2);
}

#[tokio::test]
async fn failed_relogin_fails_items_with_message_and_no_loop() {
    let env = setup(conns(1)).await;
    env.mock.state.add_file("1014", "a.bin", payload(2_000, 14));
    env.mock.state.add_user("me@example.com", "changed", None);
    env.mock.state.expire_tokens();
    env.add(vec![env.link("1014", "a.bin", None)], true).await;
    let it = env.wait_state("1014", ItemState::Failed).await;
    assert_eq!(
        it.error.as_deref(),
        Some("Error: Login or password is wrong")
    );
    assert_eq!(env.mock.state.count("user/login"), 2);
    env.wait_event(|e| e.name() == "auth:required").await;
}

#[tokio::test]
async fn speed_limit_is_enforced_and_adjustable() {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| {
            s.connections_per_file = 2;
            s.speed_limit_enabled = true;
            s.speed_limit_kib = 100;
        })),
        ..Default::default()
    })
    .await;
    env.mock
        .state
        .add_file("1015", "slow.bin", payload(150_000, 15));
    let t = Instant::now();
    env.add(vec![env.link("1015", "slow.bin", None)], true)
        .await;
    env.wait_state("1015", ItemState::Completed).await;
    let el = t.elapsed().as_secs_f64();
    // 150_000 B at 102_400 B/s with a 25 kB burst => about 1.2 s.
    assert!(el > 0.9, "finished too fast: {el}");
    assert!(el < 8.0, "too slow: {el}");

    // Raising the limit live speeds things up.
    let mut s = env.core.get_settings();
    s.speed_limit_enabled = false;
    env.core.set_settings(s).unwrap();
    env.mock
        .state
        .add_file("1016", "fast.bin", payload(150_000, 16));
    let t = Instant::now();
    env.add(vec![env.link("1016", "fast.bin", None)], true)
        .await;
    env.wait_state("1016", ItemState::Completed).await;
    assert!(t.elapsed().as_secs_f64() < 0.9);
}

#[tokio::test]
async fn concurrency_is_limited_and_adjustable() {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| {
            s.connections_per_file = 1;
            s.max_concurrent_downloads = 2;
        })),
        ..Default::default()
    })
    .await;
    let mut links = vec![];
    for i in 0..5 {
        let id = format!("{}", 2000 + i);
        env.mock
            .state
            .add_file(&id, &format!("c{i}.bin"), payload(300_000, i as u8));
        links.push(env.link(&id, &format!("c{i}.bin"), None));
    }
    env.mock.state.chunk_delay_ms.store(20, Ordering::SeqCst);
    env.add(links, true).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let active = env
        .items()
        .iter()
        .filter(|i| i.state.is_active_like())
        .count();
    assert_eq!(active, 2);
    assert_eq!(env.mock.state.max_dl_active.load(Ordering::SeqCst), 2);
    // raise live
    let mut s = env.core.get_settings();
    s.max_concurrent_downloads = 4;
    env.core.set_settings(s).unwrap();
    let t = Instant::now();
    while env.mock.state.max_dl_active.load(Ordering::SeqCst) < 3 {
        assert!(t.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    env.mock.state.chunk_delay_ms.store(0, Ordering::SeqCst);
    for i in 0..5 {
        env.wait_state(&format!("{}", 2000 + i), ItemState::Completed)
            .await;
    }
    assert!(env.mock.state.max_dl_active.load(Ordering::SeqCst) <= 4);
}

trait ActiveLike {
    fn is_active_like(&self) -> bool;
}
impl ActiveLike for ItemState {
    fn is_active_like(&self) -> bool {
        matches!(
            self,
            ItemState::Resolving | ItemState::Downloading | ItemState::Verifying
        )
    }
}

#[tokio::test]
async fn restart_restores_state_and_resumes() {
    let mut env = setup(conns(2)).await;
    let data = payload(500_000, 17);
    env.mock.state.add_file("1017", "resume.bin", data.clone());
    env.mock
        .state
        .add_file("1018", "kept_paused.bin", payload(1000, 18));
    env.mock.state.chunk_delay_ms.store(4, Ordering::SeqCst);
    env.add(vec![env.link("1017", "resume.bin", None)], true)
        .await;
    env.add(vec![env.link("1018", "kept_paused.bin", None)], false)
        .await;
    let t = Instant::now();
    while env.item_by_file("1017").downloaded < 150_000 {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let before = env.mock.state.ranges.lock().unwrap().len();
    env.reopen(&conns(2)).await;
    // Right after reopening: interrupted item is queued/resuming, paused stays paused.
    let it = env.item_by_file("1017");
    assert!(it.downloaded > 0 && it.downloaded < 500_000, "{it:?}");
    assert_ne!(it.state, ItemState::Paused);
    assert_eq!(env.item_by_file("1018").state, ItemState::Paused);
    env.mock.state.chunk_delay_ms.store(0, Ordering::SeqCst);
    // The new core is not logged in in memory, but the store holds the token.
    env.wait_state("1017", ItemState::Completed).await;
    assert_eq!(std::fs::read(env.dest().join("resume.bin")).unwrap(), data);
    let ranges = env.mock.state.ranges.lock().unwrap().clone();
    // Resumed requests (after restart) never start at 0 for the segment that had progress.
    let after: Vec<&String> = ranges.iter().skip(before).collect();
    assert!(!after.is_empty());
    assert!(
        after.iter().any(|r| !r.starts_with("bytes=0-")),
        "{after:?}"
    );
    assert_eq!(env.item_by_file("1018").state, ItemState::Paused);
    assert_eq!(
        env.mock.state.count("user/login"),
        1,
        "token restored from the credential store"
    );
}

#[tokio::test]
async fn malicious_paths_cannot_escape_destination() {
    let env = setup(conns(1)).await;
    env.mock
        .state
        .add_file("1019", "../../evil.txt", payload(100, 19));
    env.mock.state.add_file("1020", "CON.txt", payload(100, 20));
    env.mock
        .state
        .add_file("1021", "a:b*c?.txt", payload(100, 21));
    let mut l1 = env.link("1019", "x", None);
    l1.relative_dir = "../../outside\\..\\x/C:/abs/".into();
    let mut l2 = env.link("1020", "x", None);
    l2.relative_dir = "/etc/passwd/../..".into();
    let l3 = env.link("1021", "x", None);
    env.add(vec![l1, l2, l3], true).await;
    for id in ["1019", "1020", "1021"] {
        env.wait_state(id, ItemState::Completed).await;
    }
    assert!(env.dest().join("outside/x/C_/abs/.._.._evil.txt").exists());
    assert!(env.dest().join("etc/passwd/_CON.txt").exists());
    assert!(env.dest().join("a_b_c_.txt").exists());
    // Nothing was created next to the destination.
    let mut top: Vec<String> = std::fs::read_dir(env.dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    top.sort();
    assert!(
        top.iter()
            .all(|n| ["data", "dl", "logs"].contains(&n.as_str())),
        "{top:?}"
    );
    assert!(!top
        .iter()
        .any(|n| n.contains("evil") || n.contains("outside")));
    // Every file below dl/
    fn walk(p: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(p).unwrap() {
            let e = e.unwrap();
            if e.path().is_dir() {
                walk(&e.path(), out)
            } else {
                out.push(e.path())
            }
        }
    }
    let mut files = vec![];
    walk(env.dir.path(), &mut files);
    for f in files {
        let s = f.to_string_lossy();
        if !s.contains("/data/") && !s.contains("/logs/") {
            assert!(f.starts_with(env.dest()), "{s}");
        }
    }
}

#[tokio::test]
async fn name_collisions_get_numbered() {
    let env = setup(conns(1)).await;
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(env.dest().join("same.bin"), b"existing").unwrap();
    env.mock
        .state
        .add_file("1030", "same.bin", payload(500, 30));
    env.mock
        .state
        .add_file("1031", "same.bin", payload(600, 31));
    env.add(
        vec![
            env.link("1030", "same.bin", None),
            env.link("1031", "same.bin", None),
        ],
        true,
    )
    .await;
    env.wait_state("1030", ItemState::Completed).await;
    env.wait_state("1031", ItemState::Completed).await;
    assert_eq!(
        std::fs::read(env.dest().join("same.bin")).unwrap(),
        b"existing"
    );
    let mut sizes = vec![
        std::fs::metadata(env.dest().join("same (1).bin"))
            .unwrap()
            .len(),
        std::fs::metadata(env.dest().join("same (2).bin"))
            .unwrap()
            .len(),
    ];
    sizes.sort();
    assert_eq!(sizes, vec![500, 600]);
}

#[tokio::test]
async fn removal_deletes_part_files_and_completed_files() {
    let env = setup(conns(1)).await;
    env.mock
        .state
        .add_file("1040", "running.bin", payload(400_000, 40));
    env.mock
        .state
        .add_file("1041", "done.bin", payload(1_000, 41));
    env.add(vec![env.link("1041", "done.bin", None)], true)
        .await;
    env.wait_state("1041", ItemState::Completed).await;
    assert!(env.dest().join("done.bin").exists());
    env.mock.state.chunk_delay_ms.store(5, Ordering::SeqCst);
    env.add(vec![env.link("1040", "running.bin", None)], true)
        .await;
    let t = Instant::now();
    while env.item_by_file("1040").downloaded < 50_000 {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(env.dest().join("running.bin.part").exists());
    let id = env.item_by_file("1040").id;
    env.core.remove_items(&[id], true).await.unwrap();
    assert!(!env.dest().join("running.bin.part").exists());
    assert!(!env.dest().join("running.bin").exists());
    assert!(env.items().iter().all(|i| i.file_id != "1040"));
    assert!(
        env.core.list_packages().unwrap().len() == 1,
        "empty package removed"
    );
    // Without deleteFiles the finished file stays.
    let id = env.item_by_file("1041").id;
    env.core.remove_items(&[id], false).await.unwrap();
    assert!(env.dest().join("done.bin").exists());
    assert!(env.core.list_packages().unwrap().is_empty());
}

#[tokio::test]
async fn remove_package_with_files_and_clear_completed() {
    let env = setup(conns(1)).await;
    env.mock
        .state
        .add_file("1050", "p1.bin", payload(1_000, 50));
    env.mock
        .state
        .add_file("1051", "p2.bin", payload(1_000, 51));
    let p1 = env.add(vec![env.link("1050", "p1.bin", None)], true).await;
    let _p2 = env.add(vec![env.link("1051", "p2.bin", None)], true).await;
    env.wait_state("1050", ItemState::Completed).await;
    env.wait_state("1051", ItemState::Completed).await;
    env.core.remove_packages(&[p1], true).await.unwrap();
    assert!(!env.dest().join("p1.bin").exists());
    assert!(env.dest().join("p2.bin").exists());
    env.core.clear_completed().unwrap();
    assert!(env.core.list_packages().unwrap().is_empty());
    assert!(env.dest().join("p2.bin").exists());
}

#[tokio::test]
async fn paused_package_and_start_all_pause_all() {
    let env = setup(conns(1)).await;
    env.mock.state.add_file("1060", "q.bin", payload(5_000, 60));
    env.add(vec![env.link("1060", "q.bin", None)], false).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(env.item_by_file("1060").state, ItemState::Paused);
    assert_eq!(env.mock.state.count("file/download"), 0);
    env.core.start_all().unwrap();
    env.wait_state("1060", ItemState::Completed).await;
    env.core.pause_all().await.unwrap();
}

#[tokio::test]
async fn insufficient_disk_space_fails_before_first_byte() {
    let env = setup(Opts::default()).await;
    let f = RemoteFile {
        file_id: "1070".into(),
        name: "huge.bin".into(),
        size: 1 << 60,
        created: 0,
        url: String::new(),
        hash: "0".repeat(32),
    };
    env.core
        .add_remote(
            "h".into(),
            env.dest_str(),
            None,
            vec![f],
            vec![],
            true,
            false,
        )
        .await
        .unwrap();
    let it = env.wait_state("1070", ItemState::Failed).await;
    assert!(it.error.unwrap().contains("Not enough free disk space"));
    assert_eq!(env.mock.state.count("file/download"), 0);
    assert!(!env.dest().join("huge.bin.part").exists());
}

#[tokio::test]
async fn size_change_restarts_from_zero() {
    let env = setup(conns(1)).await;
    let data = payload(300_000, 71);
    env.mock.state.add_file("1071", "chg.bin", data.clone());
    env.mock.state.chunk_delay_ms.store(3, Ordering::SeqCst);
    env.add(vec![env.link("1071", "chg.bin", None)], true).await;
    let t = Instant::now();
    while env.item_by_file("1071").downloaded < 60_000 {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let id = env.item_by_file("1071").id;
    env.core.pause_items(&[id]).await.unwrap();
    // Remote file is replaced by a different, longer one.
    let new = payload(350_000, 72);
    env.mock.state.add_file("1071", "chg.bin", new.clone());
    env.mock.state.chunk_delay_ms.store(0, Ordering::SeqCst);
    env.core.start_items(&[id]).unwrap();
    let it = env.wait_state("1071", ItemState::Completed).await;
    assert_eq!(it.size, 350_000);
    assert_eq!(std::fs::read(env.dest().join("chg.bin")).unwrap(), new);
}

#[tokio::test]
async fn missing_part_file_restarts_from_zero() {
    let env = setup(conns(1)).await;
    let data = payload(300_000, 73);
    env.mock.state.add_file("1073", "gone.bin", data.clone());
    env.mock.state.chunk_delay_ms.store(3, Ordering::SeqCst);
    env.add(vec![env.link("1073", "gone.bin", None)], true)
        .await;
    let t = Instant::now();
    while env.item_by_file("1073").downloaded < 60_000 {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let id = env.item_by_file("1073").id;
    env.core.pause_items(&[id]).await.unwrap();
    std::fs::remove_file(env.dest().join("gone.bin.part")).unwrap();
    let n = env.mock.state.ranges.lock().unwrap().len();
    env.mock.state.chunk_delay_ms.store(0, Ordering::SeqCst);
    env.core.start_items(&[id]).unwrap();
    env.wait_state("1073", ItemState::Completed).await;
    assert_eq!(std::fs::read(env.dest().join("gone.bin")).unwrap(), data);
    let r = env.mock.state.ranges.lock().unwrap()[n].clone();
    assert!(r.starts_with("bytes=0-"), "{r}");
}
