//! Kills the app (SIGKILL) at random moments while a multi-connection
//! download downloads, joins and verifies: the finished file must be
//! byte-identical and nothing may be left behind.

mod common;
use common::*;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn big(len: usize, seed: u8) -> Vec<u8> {
    let block = payload(1 << 20, seed);
    let mut v = Vec::with_capacity(len);
    let mut i = 0u64;
    while v.len() < len {
        let take = (len - v.len()).min(block.len());
        let at = v.len();
        v.extend_from_slice(&block[..take]);
        // make every 4 KiB page unique
        let mut p = at;
        while p + 8 <= v.len() {
            v[p..p + 8].copy_from_slice(&(i ^ 0x9e3779b97f4a7c15).to_le_bytes());
            i += 1;
            p += 4096;
        }
    }
    v
}

fn list(dir: &std::path::Path) -> Vec<(String, u64)> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| {
                    (
                        e.file_name().to_string_lossy().into_owned(),
                        e.metadata().map(|m| m.len()).unwrap_or(0),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

async fn run_case(label: &str, size: usize, conns: u32, kills: usize, on_verify: bool, seed: u32) {
    let mock = start_mock().await;
    mock.state.add_user("me@example.com", "secret", None);
    let data = big(size, seed as u8);
    mock.state.add_file("4242", "crash.bin", data.clone());
    if !on_verify {
        mock.state
            .chunk_delay_ms
            .store(3, std::sync::atomic::Ordering::SeqCst);
    }
    let dir = tempfile::tempdir().unwrap();
    let bin = env!("CARGO_BIN_EXE_crash_child");
    let mut x: u32 = seed.wrapping_mul(2654435761).wrapping_add(7);
    let mut rnd = move || {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        x >> 16
    };
    let mut done_kills = 0;
    let mut verify_kills = 0;
    let mut launches = 0;
    let dl = dir.path().join("dl");
    let mut states_seen: Vec<String> = vec![];
    loop {
        launches += 1;
        assert!(launches < 200, "{label}: too many launches");
        let mut child = Command::new(bin)
            .args([
                mock.api.as_str(),
                &dir.path().to_string_lossy(),
                "4242",
                "crash.bin",
                &size.to_string(),
                &conns.to_string(),
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let want_kill = done_kills < kills;
        let t0 = Instant::now();
        let kill_after = Duration::from_millis(20 + (rnd() % 900) as u64);
        let verify_delay = Duration::from_micros((rnd() % 400_000) as u64);
        let mut verifying_since: Option<Instant> = None;
        let mut finished = false;
        loop {
            while let Ok(l) = rx.try_recv() {
                let st = l.split(' ').next().unwrap_or("").to_string();
                if l.starts_with("Failed") {
                    states_seen.push(l.clone());
                }
                if st == "Verifying" && verifying_since.is_none() {
                    verifying_since = Some(Instant::now());
                }
                if st == "Completed" {
                    finished = true;
                }
            }
            if let Ok(Some(_)) = child.try_wait() {
                break;
            }
            let kill_now = want_kill
                && if on_verify {
                    verifying_since
                        .map(|t| t.elapsed() >= verify_delay)
                        .unwrap_or(false)
                } else {
                    t0.elapsed() >= kill_after
                };
            if kill_now && !finished {
                let _ = child.kill();
                let _ = child.wait();
                done_kills += 1;
                if verifying_since.is_some() {
                    verify_kills += 1;
                }
                break;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(120),
                "{label}: child stuck; files={:?} failed={states_seen:?}",
                list(&dl)
            );
            tokio::time::sleep(Duration::from_micros(300)).await;
        }
        let _ = child.wait();
        if finished {
            break;
        }
    }
    let files = list(&dl);
    let got = std::fs::read(dl.join("crash.bin")).unwrap_or_default();
    let same = got == data;
    let first_diff = got.iter().zip(data.iter()).position(|(a, b)| a != b);
    println!("{label}: size={size} conns={conns} launches={launches} kills={done_kills} (during verify/join: {verify_kills}) -> identical={same} len={} first_diff={first_diff:?} files={files:?} failed_msgs={:?} served={}MB", got.len(), states_seen.iter().take(3).collect::<Vec<_>>(), mock.state.served.load(std::sync::atomic::Ordering::SeqCst) >> 20);
    assert!(same, "{label}: CONTENT MISMATCH");
    assert_eq!(files.len(), 1, "{label}: leftovers {files:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crash_at_random_times() {
    for seed in 1..=2u32 {
        run_case(
            "random-kill",
            24 << 20,
            if seed % 2 == 0 { 4 } else { 3 },
            8,
            false,
            seed,
        )
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn crash_during_join() {
    run_case("kill-in-verify", 128 << 20, 4, 4, true, 11).await;
    run_case("kill-in-verify-2", 96 << 20, 2, 3, true, 22).await;
}
