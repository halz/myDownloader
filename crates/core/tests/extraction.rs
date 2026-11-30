mod common;
use common::*;
use mydownloader_core::extract::*;
use mydownloader_core::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone)]
struct Call {
    set: ArchiveSet,
    dest: PathBuf,
    opts: ExtractOptions,
}

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<Call>>,
    fail: bool,
}

impl Extractor for Fake {
    fn find_sets(&self, files: &[PathBuf]) -> Vec<ArchiveSet> {
        files
            .iter()
            .filter(|f| f.extension().map(|e| e == "zip").unwrap_or(false))
            .map(|f| ArchiveSet {
                kind: ArchiveKind::Zip,
                volumes: vec![f.clone()],
            })
            .collect()
    }
    fn read_cover(
        &self,
        _set: &ArchiveSet,
        _passwords: &[String],
        _max_bytes: u64,
    ) -> Result<Option<CoverImage>, ExtractError> {
        Ok(None)
    }
    fn extract(
        &self,
        set: &ArchiveSet,
        dest: &Path,
        opts: &ExtractOptions,
        progress: &mut dyn FnMut(ExtractProgress),
        _cancel: &AtomicBool,
    ) -> Result<ExtractReport, ExtractError> {
        self.calls.lock().unwrap().push(Call {
            set: set.clone(),
            dest: dest.to_path_buf(),
            opts: opts.clone(),
        });
        progress(ExtractProgress {
            archive: "a.zip".into(),
            current_file: "inner.txt".into(),
            fraction: 0.5,
        });
        if self.fail {
            return Err(ExtractError::WrongPassword);
        }
        Ok(ExtractReport {
            output_dir: dest.to_path_buf(),
            files: 1,
            bytes: 1,
        })
    }
}

async fn env_with(fake: Arc<Fake>, auto: bool) -> Env {
    setup(Opts {
        extractor: Some(fake),
        tweak: Some(Box::new(move |s| {
            s.auto_extract = auto;
            s.extract_passwords = vec!["p1".into(), "pkgpw".into(), "p2".into()];
            s.extract_to_subfolder = true;
            s.delete_archives_after_extract = true;
        })),
        ..Default::default()
    })
    .await
}

async fn add_pkg(env: &Env, files: &[(&str, &str)]) -> i64 {
    let mut links = vec![];
    for (id, name) in files {
        env.mock.state.add_file(id, name, payload(2000, 1));
        links.push(env.link(id, name, None));
    }
    env.core
        .add_package(
            "arch".into(),
            env.dest_str(),
            Some("pkgpw".into()),
            links,
            true,
            false,
        )
        .await
        .unwrap()
}

fn pkg(env: &Env, id: i64) -> DownloadPackage {
    env.core
        .list_packages()
        .unwrap()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap()
}

#[tokio::test]
async fn auto_extract_runs_after_last_item() {
    let fake = Arc::new(Fake::default());
    let env = env_with(fake.clone(), true).await;
    let pid = add_pkg(&env, &[("3001", "a.zip"), ("3002", "notes.txt")]).await;
    let ev = env
        .wait_event(|e| matches!(e, CoreEvent::ExtractProgress(x) if x.state == ExtractState::Done))
        .await;
    match ev {
        CoreEvent::ExtractProgress(x) => {
            assert_eq!(x.package_id, pid);
            assert_eq!(x.progress, 1.0);
        }
        _ => unreachable!(),
    }
    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].set.volumes, vec![env.dest().join("a.zip")]);
    assert_eq!(calls[0].dest, env.dest());
    // package password first, then the settings list, de-duplicated
    assert_eq!(calls[0].opts.passwords, vec!["pkgpw", "p1", "p2"]);
    assert!(calls[0].opts.to_subfolder && calls[0].opts.delete_archives);
    // Extracting event with a file name was emitted on the way.
    assert!(env.events.lock().unwrap().iter().any(|e| matches!(e,
        CoreEvent::ExtractProgress(x) if x.state == ExtractState::Extracting
            && x.current_file.as_deref() == Some("inner.txt") && x.progress > 0.0)));
    let p = pkg(&env, pid);
    assert_eq!(p.extract_state, ExtractState::Done);
    assert_eq!(p.extract_progress, 1.0);
    assert!(p.has_password);
    // package-completed fired before/independently of extraction
    assert_eq!(env.events_named("downloads:package-completed").len(), 1);
}

#[tokio::test]
async fn extraction_waits_for_the_last_item() {
    let fake = Arc::new(Fake::default());
    let env = env_with(fake.clone(), true).await;
    env.mock.state.add_file("3010", "x.zip", payload(1000, 1));
    env.mock.state.add_file("3011", "y.bin", payload(1000, 1));
    let pid = env
        .core
        .add_package(
            "w".into(),
            env.dest_str(),
            None,
            vec![
                env.link("3010", "x.zip", None),
                env.link("3011", "y.bin", None),
            ],
            false,
            false,
        )
        .await
        .unwrap();
    let ids: Vec<i64> = pkg(&env, pid).items.iter().map(|i| i.id).collect();
    env.core.start_items(&ids[..1]).unwrap();
    env.wait_state("3010", ItemState::Completed).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(fake.calls.lock().unwrap().is_empty());
    assert!(env.events_named("downloads:package-completed").is_empty());
    env.core.start_items(&ids[1..]).unwrap();
    env.wait_event(|e| matches!(e, CoreEvent::ExtractProgress(x) if x.state == ExtractState::Done))
        .await;
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn manual_extract_and_failure_reporting() {
    let fake = Arc::new(Fake {
        fail: true,
        ..Default::default()
    });
    let env = env_with(fake.clone(), false).await;
    let pid = add_pkg(&env, &[("3020", "z.zip")]).await;
    env.wait_state("3020", ItemState::Completed).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(fake.calls.lock().unwrap().is_empty(), "autoExtract off");
    env.core.extract_package(pid).await.unwrap();
    assert_eq!(pkg(&env, pid).extract_state, ExtractState::Extracting);
    env.wait_event(
        |e| matches!(e, CoreEvent::ExtractProgress(x) if x.state == ExtractState::Failed),
    )
    .await;
    let p = pkg(&env, pid);
    assert_eq!(p.extract_state, ExtractState::Failed);
    let err = p.extract_error.unwrap();
    assert!(err.contains("z.zip") && err.contains("password"), "{err}");
}

#[tokio::test]
async fn extract_package_without_archives_is_an_error() {
    let fake = Arc::new(Fake::default());
    let env = env_with(fake.clone(), true).await;
    let pid = add_pkg(&env, &[("3030", "plain.txt")]).await;
    env.wait_state("3030", ItemState::Completed).await;
    // Auto-extract (on here) looks at the package right after its last item
    // finishes; while that look is running a manual request is told that
    // extraction is already running, which is true for that moment. Ask
    // again until the look is over: the answer must then be that there is
    // nothing to extract.
    let t = std::time::Instant::now();
    let e = loop {
        let e = env.core.extract_package(pid).await.unwrap_err();
        if e != "Extraction is already running for this package" {
            break e;
        }
        assert!(
            t.elapsed() < std::time::Duration::from_secs(20),
            "the automatic look at the package never finished"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert_eq!(e, "No archives found in this package");
    assert_eq!(pkg(&env, pid).extract_state, ExtractState::None);
    assert!(env.core.extract_package(9999).await.is_err());
}
