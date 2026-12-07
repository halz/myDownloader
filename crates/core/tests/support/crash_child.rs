//! child <api> <dir> <file_id> <name> <size> <conns>
use mydownloader_core::*;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (api, dir, fid, name, size, conns) = (
        &a[1],
        std::path::PathBuf::from(&a[2]),
        &a[3],
        &a[4],
        a[5].parse::<u64>().unwrap(),
        a[6].parse::<u32>().unwrap(),
    );
    let store = Arc::new(MemoryCredentialStore::new());
    let mut cfg = CoreConfig::new(dir.join("data"), dir.join("logs"), store, dir.join("dl"));
    cfg.api_base = Some(api.clone());
    cfg.tuning.min_segment_size = 1 << 20;
    cfg.tuning.checkpoint_interval = Duration::from_millis(100);
    cfg.tuning.progress_interval = Duration::from_millis(50);
    cfg.tuning.net_backoff = Duration::from_millis(50);
    let core = Core::open(cfg).await.unwrap();
    core.login("me@example.com".into(), "secret".into(), None, false)
        .await
        .unwrap();
    let mut s = core.get_settings();
    s.verify_md5 = false;
    s.auto_extract = false;
    s.connections_per_file = conns;
    s.max_concurrent_downloads = 2;
    core.set_settings(s).unwrap();
    if core.list_packages().unwrap().is_empty() {
        core.add_package(
            "p".into(),
            dir.join("dl").to_string_lossy().into_owned(),
            None,
            vec![NewLink {
                url: format!("https://rapidgator.net/file/{fid}"),
                file_id: fid.clone(),
                name: Some(name.clone()),
                size: Some(size),
                relative_dir: String::new(),
                source_url: None,
            }],
            true,
            false,
        )
        .await
        .unwrap();
    }
    core.start_all().unwrap();
    let out = std::io::stdout();
    let mut last = String::new();
    loop {
        let items: Vec<_> = core
            .list_packages()
            .unwrap()
            .into_iter()
            .flat_map(|p| p.items)
            .collect();
        let it = &items[0];
        let line = format!("{:?} {}", it.state, it.error.clone().unwrap_or_default());
        if line != last {
            let mut o = out.lock();
            writeln!(o, "{line}").unwrap();
            o.flush().unwrap();
            last = line;
        }
        if it.state == ItemState::Completed {
            std::process::exit(0);
        }
        if it.state == ItemState::Failed {
            core.start_all().unwrap();
        }
        if it.state == ItemState::Queued {
            core.resume_api();
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}
