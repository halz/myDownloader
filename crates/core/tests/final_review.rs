//! Regression tests for the last review round: one failing file must not
//! block the queue, hold lifecycle, join/verify pause, `check_links` after an
//! outage, destinations containing `..`, login single-flight.

mod common;
use common::*;
use mydownloader_core::*;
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
        assert!(t.elapsed() < Duration::from_secs(30), "timeout: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn add_n(env: &Env, base: u32, n: u32, size: usize) -> Vec<NewLink> {
    (0..n)
        .map(|i| {
            let id = format!("{}", base + i);
            env.mock
                .state
                .add_file(&id, &format!("f{id}.bin"), payload(size, i as u8));
            env.link(&id, &format!("f{id}.bin"), Some(size as u64))
        })
        .collect()
}

// ------------------------------------------------------------------ N1

/// One file the API keeps answering 503 for, ahead of four healthy ones.
/// Was: 30 `file/download` requests for the bad file in 6 s, none for the
/// others, all five queued. Now: the others download, the bad file is
/// `failed` with the API's message after two probes of three tries.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_failing_file_does_not_block_the_others() {
    let env = setup(slots(3)).await;
    let links = add_n(&env, 600, 5, 20_000);
    env.mock.state.fail_file("file/download", "600", 503);
    env.add(links, true).await;
    for id in ["601", "602", "603", "604"] {
        env.wait_state(id, ItemState::Completed).await;
    }
    let bad = env.wait_state("600", ItemState::Failed).await;
    assert!(
        bad.error.as_deref().is_some_and(|e| !e.is_empty()),
        "{bad:?}"
    );
    // Let anything still scheduled show itself.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let st = &env.mock.state;
    assert_eq!(
        st.file_count("file/download", "600"),
        6,
        "probe + one confirmation, 3 tries each, then never again"
    );
    for id in ["601", "602", "603", "604"] {
        assert_eq!(st.file_count("file/download", id), 1, "{id}");
    }
    assert!(env.core.get_api_status().available);
    assert_eq!(env.item_by_file("600").state, ItemState::Failed);
}

/// The same with the bad file in the middle and a single slot (the probe is
/// the first queued item only when it is first).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failing_file_in_the_middle_with_one_slot() {
    let env = setup(slots(1)).await;
    let links = add_n(&env, 650, 4, 10_000);
    env.mock.state.fail_file("file/download", "651", 500);
    env.add(links, true).await;
    for id in ["650", "652", "653"] {
        env.wait_state(id, ItemState::Completed).await;
    }
    env.wait_state("651", ItemState::Failed).await;
    assert_eq!(env.mock.state.file_count("file/download", "651"), 6);
}

/// A real outage: the request rate stays one probing item (3 tries) per
/// backoff period, rotating through the items, and nobody is marked failed
/// when the API comes back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn full_outage_probes_one_item_per_period_and_fails_nobody() {
    let env = setup(slots(3)).await;
    let links = add_n(&env, 700, 4, 10_000);
    env.mock.state.fail_endpoint("file/download", 503, 100_000);
    env.add(links, true).await;
    until("hold", || !env.core.get_api_status().available).await;
    assert_eq!(env.mock.state.count("file/download"), 3);
    // Periods are 400 ms, then 800 ms: the second probe follows the first.
    until("2nd probe", || env.mock.state.count("file/download") >= 6).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let st = &env.mock.state;
    assert_eq!(st.count("file/download"), 6, "one probe per period");
    let per: Vec<usize> = (700..704)
        .map(|i| st.file_count("file/download", &i.to_string()))
        .collect();
    assert_eq!(per.iter().filter(|c| **c == 3).count(), 2, "{per:?}");
    assert_eq!(per.iter().filter(|c| **c == 0).count(), 2, "{per:?}");
    assert!(env
        .items()
        .iter()
        .all(|i| i.state == ItemState::Queued && i.error.is_none()));
    // After the third period (800 ms) a third item, then all have failed once:
    // the round starts again with the first.
    until("3rd probe", || st.count("file/download") >= 9).await;
    until("4th probe", || st.count("file/download") >= 12).await;
    let per: Vec<usize> = (700..704)
        .map(|i| st.file_count("file/download", &i.to_string()))
        .collect();
    assert_eq!(per, vec![3, 3, 3, 3], "every item probed once per round");

    // Outage over: everything completes, nothing was marked failed.
    st.fail_endpoint("file/download", 503, 0);
    env.core.resume_api();
    for i in 0..4 {
        env.wait_state(&format!("{}", 700 + i), ItemState::Completed)
            .await;
    }
    assert!(env.core.get_api_status().available);
}

/// A single item in an outage is probed again each period (3 requests).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn single_item_outage_repeats_the_probe_once_per_period() {
    let env = setup(slots(3)).await;
    let links = add_n(&env, 720, 1, 5_000);
    env.mock.state.fail_endpoint("file/download", 503, 100_000);
    env.add(links, true).await;
    until("2 probes", || env.mock.state.count("file/download") >= 6).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(env.mock.state.count("file/download"), 6);
    assert_eq!(env.item_by_file("720").state, ItemState::Queued);
}

// ------------------------------------------------------------------ N3

/// Pausing or removing everything during an outage leaves nothing to hold.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hold_is_cleared_when_nothing_is_queued() {
    let env = setup(slots(3)).await;
    let links = add_n(&env, 740, 3, 5_000);
    env.mock.state.fail_endpoint("file/download", 503, 100_000);
    env.add(links, true).await;
    until("hold", || !env.core.get_api_status().available).await;
    env.core.pause_all().await.unwrap();
    let st = env.core.get_api_status();
    assert!(
        st.available && st.message.is_none() && st.retry_at.is_none(),
        "{st:?}"
    );
    // The UI is told as well.
    until("event", || {
        env.events_named("api:status")
            .last()
            .is_some_and(|e| matches!(e, CoreEvent::ApiStatus(s) if s.available))
    })
    .await;
    // Later the API works: starting again just works.
    env.mock.state.fail_endpoint("file/download", 503, 0);
    env.core.start_all().unwrap();
    for i in 0..3 {
        env.wait_state(&format!("{}", 740 + i), ItemState::Completed)
            .await;
    }

    // Removing everything has the same effect.
    let links = add_n(&env, 750, 2, 5_000);
    env.mock.state.fail_endpoint("file/download", 503, 100_000);
    env.add(links, true).await;
    until("hold 2", || !env.core.get_api_status().available).await;
    let ids: Vec<i64> = env
        .items()
        .iter()
        .filter(|i| i.state != ItemState::Completed)
        .map(|i| i.id)
        .collect();
    env.core.remove_items(&ids, false).await.unwrap();
    assert!(env.core.get_api_status().available);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn check_links_stops_at_the_first_retryable_failure() {
    let env = setup(Opts::default()).await;
    let mut text = String::new();
    for i in 0..60 {
        let id = format!("{}", 800 + i);
        env.mock.state.add_file(&id, "a.bin", vec![1; 3]);
        text.push_str(&format!("https://rapidgator.net/file/{id}\n"));
    }
    env.mock
        .state
        .fail_endpoint("file/check_link", 503, 100_000);
    let res = env.core.check_links(&text, None, true).await.unwrap().links;
    assert_eq!(res.len(), 60);
    assert_eq!(
        env.mock.state.count("file/check_link"),
        3,
        "one batch, three tries, the other two batches are not sent"
    );
    assert!(res
        .iter()
        .all(|l| l.status == LinkStatus::Unknown
            && l.error.as_deref().is_some_and(|e| !e.is_empty())));
    // A definitive answer for a batch does not stop the next one.
    env.mock.state.fail_endpoint("file/check_link", 503, 0);
    let res = env.core.check_links(&text, None, true).await.unwrap().links;
    assert!(res.iter().all(|l| l.status == LinkStatus::Online));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn destinations_with_dot_dot_are_normalised() {
    let env = setup(slots(1)).await;
    let base = env.dir.path().join("dl");
    let weird = format!("{}/a/../b/./c/..", base.display());
    env.mock.state.add_file("900", "x.bin", vec![5; 100]);
    env.core
        .add_package(
            "p".into(),
            weird.clone(),
            None,
            vec![env.link("900", "x.bin", Some(100))],
            true,
            false,
        )
        .await
        .unwrap();
    let pkg = env.core.list_packages().unwrap().remove(0);
    assert_eq!(pkg.dest_dir, format!("{}/b", base.display()));
    env.wait_state("900", ItemState::Completed).await;
    assert!(base.join("b/x.bin").exists());

    // add_remote
    env.mock.state.add_file("901", "y.bin", vec![5; 100]);
    let f = RemoteFile {
        file_id: "901".into(),
        name: "y.bin".into(),
        size: 100,
        created: 0,
        url: String::new(),
        hash: String::new(),
    };
    env.core
        .add_remote(
            "r".into(),
            format!("{}/r/x/../../r2", base.display()),
            None,
            vec![f],
            vec![],
            true,
            false,
        )
        .await
        .unwrap();
    env.wait_state("901", ItemState::Completed).await;
    assert!(base.join("r2/y.bin").exists());

    // defaultDestDir
    let mut s = env.core.get_settings();
    s.default_dest_dir = format!("{}/d/../e", base.display());
    let s = env.core.set_settings(s).unwrap();
    assert_eq!(s.default_dest_dir, format!("{}/e", base.display()));
    assert_eq!(
        env.core.get_settings().default_dest_dir,
        format!("{}/e", base.display())
    );
}

/// Was: the second caller, arriving after the failed login was over but with
/// the old token, sent its own login (seen on a slow CI runner: 2 logins).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn late_caller_reuses_a_failed_login_instead_of_sending_another() {
    let env = setup(Opts::default()).await;
    env.mock.state.add_file("950", "a.bin", vec![1; 3]);
    let l0 = env.mock.state.count("user/login");
    env.mock.state.expire_tokens();
    env.mock.state.fail_endpoint("user/login", 503, 100_000);
    let text = "https://rapidgator.net/file/950";
    let a = env.core.check_links(text, None, true).await.unwrap().links;
    let b = env.core.check_links(text, None, true).await.unwrap().links;
    assert_eq!(a[0].status, LinkStatus::Unknown);
    assert_eq!(b[0].status, LinkStatus::Unknown);
    assert_eq!(
        env.mock.state.count("user/login") - l0,
        1,
        "the second caller reuses the failure"
    );
}

// ------------------------------------------------------------------ N2

#[tokio::test]
async fn default_is_one_connection_and_the_space_error_explains_the_join() {
    let env = setup(Opts::default()).await;
    assert_eq!(env.core.get_settings().connections_per_file, 1);
    let huge = |id: &str| RemoteFile {
        file_id: id.into(),
        name: format!("{id}.bin"),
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
            vec![huge("1100")],
            vec![],
            true,
            false,
        )
        .await
        .unwrap();
    let it = env.wait_state("1100", ItemState::Failed).await;
    let e = it.error.unwrap();
    assert!(e.contains("Not enough free disk space"), "{e}");
    assert!(!e.contains("joining"), "no join, no extra room: {e}");

    let mut s = env.core.get_settings();
    s.connections_per_file = 4;
    env.core.set_settings(s).unwrap();
    env.core
        .add_remote(
            "h2".into(),
            env.dest_str(),
            None,
            vec![huge("1101")],
            vec![],
            true,
            false,
        )
        .await
        .unwrap();
    let e = env
        .wait_state("1101", ItemState::Failed)
        .await
        .error
        .unwrap();
    assert!(e.contains("extra room") && e.contains("joining"), "{e}");
    assert!(e.contains("needed") && e.contains("available"), "{e}");
}

// --------------------------------------------- pause during join / verify

fn big(len: usize, seed: u8) -> Vec<u8> {
    let block = payload(1 << 20, seed);
    let mut v = Vec::with_capacity(len);
    let mut i = 0u64;
    while v.len() < len {
        let take = (len - v.len()).min(block.len());
        let at = v.len();
        v.extend_from_slice(&block[..take]);
        let mut p = at;
        while p + 8 <= v.len() {
            v[p..p + 8].copy_from_slice(&(i ^ 0x9e37_79b9_7f4a_7c15).to_le_bytes());
            i += 1;
            p += 4096;
        }
    }
    v
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Per-item pause works while joining and hashing, shows progress while it
/// runs, and resuming neither downloads nor asks the API again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_during_join_and_verify_resumes_without_a_new_link() {
    let env = setup(tweak(|s| {
        s.connections_per_file = 4;
        s.verify_md5 = true;
        s.auto_extract = false;
    }))
    .await;
    let size = 160 << 20;
    let data = big(size, 3);
    env.mock.state.add_file("1200", "j.bin", data.clone());
    env.add(vec![env.link("1200", "j.bin", Some(size as u64))], true)
        .await;
    let t = Instant::now();
    let mut seen: Vec<u64> = vec![];
    let mut paused = false;
    loop {
        let it = env.item_by_file("1200");
        match it.state {
            ItemState::Verifying => {
                seen.push(it.downloaded);
                if seen.len() > 5 && !paused {
                    env.core.pause_items(&[it.id]).await.unwrap();
                    paused = true;
                    let after = env.item_by_file("1200");
                    assert_eq!(after.state, ItemState::Paused, "{after:?}");
                    assert!(after.error.is_none());
                    env.core.start_items(&[it.id]).unwrap();
                }
            }
            ItemState::Completed => break,
            ItemState::Failed => panic!("failed: {:?}", it.error),
            _ => {}
        }
        assert!(t.elapsed() < Duration::from_secs(120), "stuck");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert!(paused, "never saw the verifying phase for long enough");
    // Sign of life: the reported progress moved while verifying and stayed in range.
    assert!(seen.iter().all(|d| *d <= size as u64));
    assert!(
        seen.windows(2).filter(|w| w[1] > w[0]).count() >= 1,
        "no progress while verifying: {seen:?}"
    );
    assert!(std::fs::read(env.dest().join("j.bin")).unwrap() == data);
    assert_eq!(names(&env.dest()), vec!["j.bin"]);
    assert!(env.item_by_file("1200").verified);
    assert_eq!(
        env.mock.state.count("file/download"),
        1,
        "resuming from the verifying phase asks for no new link"
    );
}
