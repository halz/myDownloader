//! A stop between moving the finished file into place and recording the item
//! as completed must not end in a second download next to the first.
//!
//! The process "dies" at a named point (the `Fault` hook of `Tuning`); the
//! test then opens a new core on the same data, as a restart would.

mod common;
use common::*;
use mydownloader_core::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn opts(conns: u32, crash_at: Option<&'static str>) -> Opts {
    let done = Arc::new(AtomicBool::new(false));
    Opts {
        tweak: Some(Box::new(move |s| {
            s.connections_per_file = conns;
            s.auto_extract = false;
        })),
        tuning: Some(Box::new(move |t| {
            if let Some(point) = crash_at {
                let done = done.clone();
                // (once: the restarted core has no fault at all)
                t.ai_fault = Some(Fault::new(1 << 20, move |p| {
                    p == point && !done.swap(true, Ordering::SeqCst)
                }));
            }
        })),
        ..Default::default()
    }
}

fn files(dir: &std::path::Path) -> Vec<(String, u64)> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                e.metadata().unwrap().len(),
            )
        })
        .collect();
    v.sort();
    v
}

async fn until(what: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(20), "timeout: {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Downloads `crash.bin` until the simulated crash, then restarts.
async fn crash_and_restart(conns: u32, point: &'static str) -> (Env, Vec<u8>, u64) {
    let mut env = setup(opts(conns, Some(point))).await;
    let data = payload(260_000, 5);
    env.mock.state.add_file("5101", "crash.bin", data.clone());
    env.add(vec![env.link("5101", "crash.bin", None)], true)
        .await;
    until("the crash", || env.core.debug_halted()).await;
    let served = env.mock.state.served.load(Ordering::SeqCst);
    assert!(
        served >= data.len() as u64,
        "the file was fully served before the crash"
    );
    env.reopen(&opts(conns, None)).await;
    (env, data, served)
}

async fn assert_one_complete_file(env: &Env, data: &[u8], served: u64) {
    let it = env.wait_state("5101", ItemState::Completed).await;
    // Let a second download, if any, show itself.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        files(&env.dest()),
        vec![("crash.bin".to_string(), data.len() as u64)],
        "exactly one file, no `crash (1).bin`, no part files"
    );
    assert_eq!(std::fs::read(env.dest().join("crash.bin")).unwrap(), data);
    assert_eq!(
        env.mock.state.served.load(Ordering::SeqCst),
        served,
        "nothing was served again"
    );
    assert!(it.verified, "the verified flag is kept: {it:?}");
    assert_eq!(it.downloaded, data.len() as u64);
    assert_eq!(env.items().len(), 1);
    assert_eq!(env.item_by_file("5101").state, ItemState::Completed);
}

#[tokio::test]
async fn a_stop_right_after_the_move_one_connection() {
    let (env, data, served) = crash_and_restart(1, "engine:after_rename").await;
    assert_one_complete_file(&env, &data, served).await;
}

#[tokio::test]
async fn a_stop_right_after_the_move_four_connections() {
    let (env, data, served) = crash_and_restart(4, "engine:after_rename").await;
    assert_one_complete_file(&env, &data, served).await;
}

#[tokio::test]
async fn a_stop_just_before_completed_one_connection() {
    let (env, data, served) = crash_and_restart(1, "engine:before_completed").await;
    assert_one_complete_file(&env, &data, served).await;
}

#[tokio::test]
async fn a_stop_just_before_completed_four_connections() {
    let (env, data, served) = crash_and_restart(4, "engine:before_completed").await;
    assert_one_complete_file(&env, &data, served).await;
}

fn zip_bytes() -> Vec<u8> {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    w.start_file("inside.txt", zip::write::SimpleFileOptions::default())
        .unwrap();
    w.write_all(b"the contents of an adopted archive").unwrap();
    w.finish().unwrap().into_inner()
}

#[tokio::test]
async fn an_adopted_file_goes_on_like_any_completion() {
    // Auto-extraction runs for the adopted archive as it does after a download.
    let o = |crash: bool| {
        let mut o = opts(4, crash.then_some("engine:after_rename"));
        o.tweak = Some(Box::new(|s| {
            s.connections_per_file = 4;
            s.auto_extract = true;
            s.extract_to_subfolder = true;
        }));
        o
    };
    let mut env = setup(o(true)).await;
    let data = zip_bytes();
    env.mock.state.add_file("5201", "adopt.zip", data.clone());
    env.add(vec![env.link("5201", "adopt.zip", None)], true)
        .await;
    until("the crash", || env.core.debug_halted()).await;
    let served = env.mock.state.served.load(Ordering::SeqCst);
    env.reopen(&o(false)).await;
    let it = env.wait_state("5201", ItemState::Completed).await;
    assert!(it.verified);
    until("the archive to be extracted", || {
        env.core.list_packages().unwrap()[0].extract_state == ExtractState::Done
    })
    .await;
    assert!(
        std::fs::read_dir(env.dest())
            .unwrap()
            .flatten()
            .any(|e| e.path().join("inside.txt").exists()),
        "{:?}",
        files(&env.dest())
    );
    assert_eq!(env.mock.state.served.load(Ordering::SeqCst), served);
}

// ------------------------------------------------ what must still download

#[tokio::test]
async fn a_file_of_another_size_is_not_taken_and_never_overwritten() {
    let mut env = setup(opts(1, Some("engine:after_rename"))).await;
    let data = payload(150_000, 7);
    env.mock.state.add_file("5101", "crash.bin", data.clone());
    env.add(vec![env.link("5101", "crash.bin", None)], true)
        .await;
    until("the crash", || env.core.debug_halted()).await;
    // Something else is at the name by the time the app starts again.
    let other = b"not the download, a file of the user's own".to_vec();
    std::fs::write(env.dest().join("crash.bin"), &other).unwrap();
    env.reopen(&opts(1, None)).await;
    env.wait_state("5101", ItemState::Completed).await;
    let f = files(&env.dest());
    assert_eq!(f.len(), 2, "{f:?}");
    assert_eq!(
        std::fs::read(env.dest().join("crash.bin")).unwrap(),
        other,
        "the file in the way is untouched"
    );
    let numbered = f
        .iter()
        .find(|(n, _)| n.starts_with("crash (1)"))
        .expect("a numbered copy");
    assert_eq!(numbered.1, data.len() as u64);
    assert_eq!(std::fs::read(env.dest().join(&numbered.0)).unwrap(), data);
}

#[tokio::test]
async fn a_finished_file_the_user_deleted_is_downloaded_again() {
    let mut env = setup(opts(1, Some("engine:after_rename"))).await;
    let data = payload(150_000, 8);
    env.mock.state.add_file("5101", "crash.bin", data.clone());
    env.add(vec![env.link("5101", "crash.bin", None)], true)
        .await;
    until("the crash", || env.core.debug_halted()).await;
    let served = env.mock.state.served.load(Ordering::SeqCst);
    std::fs::remove_file(env.dest().join("crash.bin")).unwrap();
    env.reopen(&opts(1, None)).await;
    env.wait_state("5101", ItemState::Completed).await;
    assert_eq!(
        files(&env.dest()),
        vec![("crash.bin".to_string(), data.len() as u64)]
    );
    assert_eq!(std::fs::read(env.dest().join("crash.bin")).unwrap(), data);
    assert!(
        env.mock.state.served.load(Ordering::SeqCst) >= served + data.len() as u64,
        "it really was downloaded again"
    );
}

#[tokio::test]
async fn a_completed_item_cannot_be_retried_and_a_failed_one_really_downloads() {
    let env = setup(opts(1, None)).await;
    let data = payload(100_000, 9);
    env.mock.state.add_file("5301", "retry.bin", data.clone());
    env.mock
        .state
        .add_file("5302", "again.bin", payload(100_000, 10));
    env.add(vec![env.link("5301", "retry.bin", None)], true)
        .await;
    let it = env.wait_state("5301", ItemState::Completed).await;
    let served = env.mock.state.served.load(Ordering::SeqCst);
    // Retry only applies to failed items: a finished one stays as it is and
    // nothing is fetched.
    env.core.retry_items(&[it.id]).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(env.item_by_file("5301").state, ItemState::Completed);
    assert_eq!(env.mock.state.served.load(Ordering::SeqCst), served);
    // A failed item (the connection keeps dropping) is retried for real: the
    // bytes come again, whatever is left in the database.
    env.mock.state.drop_after.store(0, Ordering::SeqCst);
    env.mock.state.drop_times.store(1000, Ordering::SeqCst);
    env.add(vec![env.link("5302", "again.bin", None)], true)
        .await;
    env.wait_state("5302", ItemState::Failed).await;
    let before = env.mock.state.served.load(Ordering::SeqCst);
    env.mock.state.drop_times.store(0, Ordering::SeqCst);
    let id = env.item_by_file("5302").id;
    env.core.retry_items(&[id]).unwrap();
    env.wait_state("5302", ItemState::Completed).await;
    assert_eq!(
        std::fs::read(env.dest().join("again.bin")).unwrap(),
        payload(100_000, 10)
    );
    assert!(env.mock.state.served.load(Ordering::SeqCst) >= before + 100_000);
}
