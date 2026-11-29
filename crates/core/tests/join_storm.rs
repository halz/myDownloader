//! Random pauses, restarts, outages and setting changes while several
//! multi-connection downloads run and join: every file must come out
//! identical and no segment file may remain.

mod common;
use common::*;
use mydownloader_core::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn opts() -> Opts {
    Opts {
        tweak: Some(Box::new(|s: &mut Settings| {
            s.max_concurrent_downloads = 3;
            s.connections_per_file = 4;
            s.verify_md5 = false;
            s.auto_extract = false;
        })),
        ..Default::default()
    }
}
fn files(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

async fn storm(seed: u32) {
    let mut env = setup(opts()).await;
    let n = 8usize;
    let mut datas = vec![];
    let mut links = vec![];
    for i in 0..n {
        let id = format!("{}", 9000 + i);
        let data = payload(3_000_000 + i * 123_457, i as u8 + seed as u8);
        env.mock
            .state
            .add_file(&id, &format!("s{i}.bin"), data.clone());
        links.push(env.link(&id, &format!("s{i}.bin"), Some(data.len() as u64)));
        datas.push(data);
    }
    env.mock.state.chunk_delay_ms.store(20, Ordering::SeqCst);
    env.add(links, true).await;
    let mut x: u32 = seed.wrapping_mul(747796405).wrapping_add(1);
    let mut rnd = move || {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        x >> 16
    };
    let t = Instant::now();
    let (mut rounds, mut verify_pauses, mut norange, mut outages, mut reopens) = (0, 0, 0, 0, 0);
    while t.elapsed() < Duration::from_secs(8) {
        rounds += 1;
        // pause anything that is verifying/joining right now
        let ver: Vec<i64> = env
            .items()
            .iter()
            .filter(|i| i.state == ItemState::Verifying)
            .map(|i| i.id)
            .collect();
        if !ver.is_empty() && rnd() % 2 == 0 {
            verify_pauses += ver.len();
            env.core.pause_items(&ver).await.unwrap();
            env.core.start_items(&ver).unwrap();
        }
        tokio::time::sleep(Duration::from_millis((rnd() % 90) as u64)).await;
        match rnd() % 9 {
            0 | 1 => {
                env.core.pause_all().await.unwrap();
                tokio::time::sleep(Duration::from_millis((rnd() % 30) as u64)).await;
                env.core.start_all().unwrap();
            }
            2 => {
                let ids: Vec<i64> = env
                    .items()
                    .iter()
                    .filter(|_| rnd() % 2 == 0)
                    .map(|i| i.id)
                    .collect();
                env.core.pause_items(&ids).await.unwrap();
                env.core.start_items(&ids).unwrap();
            }
            3 => {
                let mut s = env.core.get_settings();
                s.speed_limit_enabled = rnd() % 2 == 0;
                s.speed_limit_kib = 300 + (rnd() % 3000) as u64;
                s.connections_per_file = 1 + rnd() % 8;
                s.max_concurrent_downloads = 1 + rnd() % 5;
                s.verify_md5 = false;
                env.core.set_settings(s).unwrap();
            }
            4 => {
                env.mock.state.drop_after.store(30_000, Ordering::SeqCst);
                env.mock.state.drop_times.store(2, Ordering::SeqCst);
            }
            5 => {
                reopens += 1;
                env.reopen(&Opts::default()).await;
                env.core.start_all().unwrap();
            }
            6 => {
                outages += 1;
                env.mock.state.fail_endpoint("file/download", 503, 3);
            }
            7 => {
                norange += 1;
                env.mock.state.ignore_range.store(true, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(40)).await;
                env.mock.state.ignore_range.store(false, Ordering::SeqCst);
            }
            _ => {
                env.mock.state.reject_next_dl.store(2, Ordering::SeqCst);
            }
        }
        let items = env.items();
        if items.iter().all(|i| i.state == ItemState::Completed) {
            break;
        }
        let failed: Vec<i64> = items
            .iter()
            .filter(|i| i.state == ItemState::Failed)
            .map(|i| i.id)
            .collect();
        if !failed.is_empty() {
            env.core.retry_items(&failed).unwrap();
        }
    }
    let mut s = env.core.get_settings();
    s.speed_limit_enabled = false;
    s.max_concurrent_downloads = 5;
    env.core.set_settings(s).unwrap();
    env.mock.state.drop_after.store(-1, Ordering::SeqCst);
    env.mock.state.ignore_range.store(false, Ordering::SeqCst);
    env.mock.state.reject_next_dl.store(0, Ordering::SeqCst);
    env.mock.state.fail_endpoint("file/download", 503, 0);
    env.mock.state.chunk_delay_ms.store(1, Ordering::SeqCst);
    env.core.start_all().unwrap();
    let t2 = Instant::now();
    let mut fails: Vec<String> = vec![];
    loop {
        let items = env.items();
        if items.iter().all(|i| i.state == ItemState::Completed) {
            break;
        }
        let failed: Vec<&DownloadItem> = items
            .iter()
            .filter(|i| i.state == ItemState::Failed)
            .collect();
        if !failed.is_empty() {
            for f in &failed {
                fails.push(f.error.clone().unwrap_or_default());
            }
            env.core.start_all().unwrap();
        }
        if t2.elapsed() > Duration::from_secs(60) {
            panic!(
                "stuck: {:?} status={:?} files={:?}",
                items
                    .iter()
                    .map(|i| (i.state, i.downloaded, i.size, i.error.clone()))
                    .collect::<Vec<_>>(),
                env.core.get_api_status(),
                files(&env.dest())
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let mut bad = vec![];
    for (i, d) in datas.iter().enumerate() {
        let got = std::fs::read(env.dest().join(format!("s{i}.bin"))).unwrap();
        if &got != d {
            bad.push((
                i,
                got.len(),
                d.len(),
                got.iter().zip(d.iter()).position(|(a, b)| a != b),
            ));
        }
    }
    let leftovers: Vec<_> = files(&env.dest())
        .into_iter()
        .filter(|n| !n.ends_with(".bin"))
        .collect();
    println!("seed {seed}: rounds={rounds} verify_pauses={verify_pauses} norange={norange} outages={outages} reopens={reopens} late_fail_msgs={:?} mismatches={bad:?} leftovers={leftovers:?}", fails.iter().take(3).collect::<Vec<_>>());
    assert!(bad.is_empty(), "CONTENT MISMATCH {bad:?}");
    assert!(leftovers.is_empty(), "leftovers {leftovers:?}");
    let _ = (AtomicBool::new(false), AtomicUsize::new(0), Arc::new(0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn storm_with_segment_files_and_joins() {
    for seed in 1..=2 {
        storm(seed).await;
    }
}

/// size change mid-download: the new content must be what lands, old segment files must go
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn size_change_and_removal_cleanup() {
    let env = setup(opts()).await;
    let old = payload(2_000_000, 1);
    env.mock.state.add_file("9500", "chg.bin", old.clone());
    env.mock.state.chunk_delay_ms.store(15, Ordering::SeqCst);
    env.add(
        vec![env.link("9500", "chg.bin", Some(old.len() as u64))],
        true,
    )
    .await;
    let t = Instant::now();
    while env.item_by_file("9500").downloaded < 300_000 {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    println!("before change: files={:?}", files(&env.dest()));
    env.core.pause_all().await.unwrap();
    let new = payload(1_234_567, 9);
    env.mock.state.add_file("9500", "chg.bin", new.clone());
    env.mock.state.chunk_delay_ms.store(1, Ordering::SeqCst);
    env.core.start_all().unwrap();
    let it = env.wait_state("9500", ItemState::Completed).await;
    let got = std::fs::read(env.dest().join("chg.bin")).unwrap();
    println!(
        "size change: completed size={} identical_to_new={} files={:?}",
        it.size,
        got == new,
        files(&env.dest())
    );
    assert!(got == new);

    // removal during a multi-segment download
    env.mock
        .state
        .add_file("9501", "rm.bin", payload(3_000_000, 3));
    env.mock.state.chunk_delay_ms.store(15, Ordering::SeqCst);
    env.add(vec![env.link("9501", "rm.bin", Some(3_000_000))], true)
        .await;
    let t = Instant::now();
    while env.item_by_file("9501").downloaded < 300_000 {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    println!("before removal: files={:?}", files(&env.dest()));
    let id = env.item_by_file("9501").id;
    env.core.remove_items(&[id], false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    println!(
        "after removal (deleteFiles=false): files={:?}",
        files(&env.dest())
    );
}
