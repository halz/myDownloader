mod common;
use common::*;
use mydownloader_core::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const LONG: &str = "長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長長";

/// (with auto-extract on, a package is "being extracted" for a moment after
/// it finishes, and its rows are busy)
fn plain() -> Opts {
    Opts {
        tweak: Some(Box::new(|s| s.auto_extract = false)),
        ..Default::default()
    }
}

fn opts(find: &str, replace: &str, regex: bool, case_sensitive: bool) -> RenameOptions {
    RenameOptions {
        find: find.into(),
        replace: replace.into(),
        regex,
        case_sensitive,
    }
}

fn sql(env: &Env) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(env.data_dir().join("mydownloader.sqlite3")).unwrap();
    c.busy_timeout(Duration::from_secs(5)).unwrap();
    c
}

/// Downloads every name in `names` (contents differ) and waits.
async fn finished(env: &Env, names: &[&str]) -> Vec<i64> {
    let mut links = vec![];
    for (i, n) in names.iter().enumerate() {
        let id = format!("{}", 7100 + i);
        env.mock.state.add_file(&id, n, payload(2000 + i, i as u8));
        links.push(env.link(&id, n, Some(2000 + i as u64)));
    }
    env.add(links, true).await;
    for i in 0..names.len() {
        env.wait_state(&format!("{}", 7100 + i), ItemState::Completed)
            .await;
    }
    (0..names.len())
        .map(|i| env.item_by_file(&format!("{}", 7100 + i)).id)
        .collect()
}

fn on_disk(env: &Env) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(env.dest())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn pairs(rows: &[RenameRow]) -> Vec<(String, RenameStatus)> {
    rows.iter()
        .map(|r| (r.new_name.clone(), r.status))
        .collect()
}

#[tokio::test]
async fn finished_files_are_renamed_on_disk_and_the_suffix_stays() {
    let env = setup(plain()).await;
    let names = [
        "Sample Saga v1.zip",
        "Sample Saga v1.part1.rar",
        "Sample Saga v1.part02.rar",
        "Sample Saga v1.r00",
        "Sample Saga v1.7z.001",
        "Sample Saga v1.zip.002",
        "Sample Saga v1.tar.gz",
        "Sample Saga v1.cbz",
    ];
    let ids = finished(&env, &names).await;
    let o = opts("Saga", "Tale", false, true);
    let preview = env.core.preview_rename(&ids, &o).unwrap();
    assert!(
        preview.iter().all(|r| r.status == RenameStatus::Ok),
        "{preview:?}"
    );
    let want: Vec<String> = names.iter().map(|n| n.replace("Saga", "Tale")).collect();
    assert_eq!(
        preview
            .iter()
            .map(|r| r.new_name.clone())
            .collect::<Vec<_>>(),
        want
    );
    // the preview changed nothing
    assert_eq!(on_disk(&env).len(), names.len());
    assert!(env.dest().join(names[0]).exists());
    let done = env.core.rename_items(&ids, &o).await.unwrap();
    assert_eq!(done, preview, "preview and result agree row for row");
    let mut want_sorted = want.clone();
    want_sorted.sort();
    assert_eq!(on_disk(&env), want_sorted);
    for (i, id) in ids.iter().enumerate() {
        let it = env.items().into_iter().find(|x| x.id == *id).unwrap();
        assert_eq!(it.name, want[i]);
        assert_eq!(
            std::fs::read(env.dest().join(&want[i])).unwrap(),
            payload(2000 + i, i as u8)
        );
    }
    assert!(!env.events_named("downloads:changed").is_empty());
    // the extension is never searched: ".zip" is not found in the base
    let rows = env
        .core
        .preview_rename(&ids, &opts("zip", "x", false, true))
        .unwrap();
    assert!(
        rows.iter().all(|r| r.status == RenameStatus::Unchanged),
        "{rows:?}"
    );
    let rows = env
        .core
        .preview_rename(&ids[..1], &opts("rar|\\.", "x", true, true))
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Unchanged, "{rows:?}");
}

#[tokio::test]
async fn regex_groups_and_case_insensitive_search() {
    let env = setup(plain()).await;
    let ids = finished(
        &env,
        &[
            "[Svc] Sample Saga 第03巻.zip",
            "[SVC] Other Tale 第01巻.zip",
        ],
    )
    .await;
    let rows = env
        .core
        .rename_items(&ids, &opts(r"^\[(\w+)\] (.*)$", "$2 [$1]", true, true))
        .await
        .unwrap();
    // the second one starts with [SVC]: \w+ matches either case
    assert_eq!(
        pairs(&rows),
        vec![
            ("Sample Saga 第03巻 [Svc].zip".into(), RenameStatus::Ok),
            ("Other Tale 第01巻 [SVC].zip".into(), RenameStatus::Ok)
        ]
    );
    // case: plain text, case-sensitive finds nothing, insensitive does
    let o = opts("sample", "Demo", false, true);
    let r = env.core.preview_rename(&ids[..1], &o).unwrap();
    assert_eq!(r[0].status, RenameStatus::Unchanged);
    let o = opts("sample", "Demo", false, false);
    let r = env.core.preview_rename(&ids[..1], &o).unwrap();
    assert_eq!(r[0].new_name, "Demo Saga 第03巻 [Svc].zip");
    // plain text is plain: "$1" and "." are not special
    let o = opts(".", "$1", false, true);
    let r = env.core.preview_rename(&ids, &o).unwrap();
    assert!(
        r.iter().all(|x| x.status == RenameStatus::Unchanged),
        "{r:?}"
    );
}

#[tokio::test]
async fn an_invalid_pattern_or_name_is_reported_per_row() {
    let env = setup(plain()).await;
    let ids = finished(&env, &["Sample Saga 1.zip", "Sample Saga 2.zip"]).await;
    for o in [opts("(", "x", true, true), opts("", "x", false, true)] {
        let rows = env.core.rename_items(&ids, &o).await.unwrap();
        assert_eq!(rows.len(), 2);
        for r in &rows {
            assert_eq!(r.status, RenameStatus::Invalid);
            assert!(r.error.as_deref().is_some_and(|e| !e.is_empty()));
            assert_eq!(r.new_name, r.old_name);
        }
    }
    // empty result
    let rows = env
        .core
        .preview_rename(&ids, &opts("^.*$", "", true, true))
        .unwrap();
    assert!(
        rows.iter().all(|r| r.status == RenameStatus::Invalid),
        "{rows:?}"
    );
    // a name made of path characters is made safe, not refused
    let rows = env
        .core
        .rename_items(&ids[..1], &opts("Saga", "a/b:c", false, true))
        .await
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Ok);
    assert_eq!(rows[0].new_name, "Sample a_b_c 1.zip");
    assert!(env.dest().join("Sample a_b_c 1.zip").exists());
    // an id that does not exist
    let rows = env
        .core
        .preview_rename(&[999_999], &opts("a", "b", false, true))
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Invalid);
}

#[tokio::test]
async fn items_that_have_not_started_only_get_the_new_name() {
    let env = setup(plain()).await;
    env.mock
        .state
        .add_file("7201", "orig one.zip", payload(2000, 1));
    env.mock
        .state
        .add_file("7202", "orig two.zip", payload(2000, 2));
    env.add(
        vec![
            env.link("7201", "orig one.zip", Some(2000)),
            env.link("7202", "orig two.zip", Some(2000)),
        ],
        false,
    )
    .await;
    let ids: Vec<i64> = ["7201", "7202"]
        .iter()
        .map(|f| env.item_by_file(f).id)
        .collect();
    assert_eq!(env.item_by_file("7201").state, ItemState::Paused);
    // one is a failed item with nothing on disk
    sql(&env)
        .execute("UPDATE items SET state='failed' WHERE file_id='7202'", [])
        .unwrap();
    let rows = env
        .core
        .rename_items(&ids, &opts("orig", "mine", false, true))
        .await
        .unwrap();
    assert_eq!(
        pairs(&rows),
        vec![
            ("mine one.zip".into(), RenameStatus::Ok),
            ("mine two.zip".into(), RenameStatus::Ok)
        ]
    );
    assert_eq!(env.item_by_file("7201").name, "mine one.zip");
    assert!(on_disk(&env).is_empty(), "nothing was created");
    // the name the user chose survives what the API says about the file
    env.core.start_items(&ids).unwrap();
    env.wait_state("7201", ItemState::Completed).await;
    env.wait_state("7202", ItemState::Completed).await;
    assert_eq!(on_disk(&env), vec!["mine one.zip", "mine two.zip"]);
    assert_eq!(
        std::fs::read(env.dest().join("mine one.zip")).unwrap(),
        payload(2000, 1)
    );
}

#[tokio::test]
async fn items_that_are_running_partial_or_in_the_ai_step_are_busy_and_untouched() {
    let env = setup(plain()).await;
    for (i, n) in [
        "a one.zip",
        "b two.zip",
        "c three.zip",
        "d four.zip",
        "e five.zip",
    ]
    .iter()
    .enumerate()
    {
        let id = format!("73{i:02}");
        env.mock.state.add_file(&id, n, payload(2000, i as u8));
    }
    env.add(
        [
            "a one.zip",
            "b two.zip",
            "c three.zip",
            "d four.zip",
            "e five.zip",
        ]
        .iter()
        .enumerate()
        .map(|(i, n)| env.link(&format!("73{i:02}"), n, Some(2000)))
        .collect(),
        false,
    )
    .await;
    let c = sql(&env);
    c.execute(
        "UPDATE items SET state='downloading' WHERE file_id='7300'",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE items SET state='verifying' WHERE file_id='7301'",
        [],
    )
    .unwrap();
    c.execute("UPDATE items SET downloaded=500 WHERE file_id='7302'", [])
        .unwrap();
    c.execute(
        "UPDATE items SET ai_state='pending' WHERE file_id='7303'",
        [],
    )
    .unwrap();
    c.execute(
        "UPDATE items SET ai_state='failed', ai_target='/x/y.zip' WHERE file_id='7304'",
        [],
    )
    .unwrap();
    let ids: Vec<i64> = (0..5)
        .map(|i| env.item_by_file(&format!("73{i:02}")).id)
        .collect();
    let o = opts(" ", "_", false, true);
    let rows = env.core.rename_items(&ids, &o).await.unwrap();
    assert!(
        rows.iter().all(|r| r.status == RenameStatus::Busy),
        "{rows:?}"
    );
    assert!(rows.iter().all(|r| r.error.is_some()));
    for (i, id) in ids.iter().enumerate() {
        let it = env.items().into_iter().find(|x| x.id == *id).unwrap();
        assert_eq!(it.name, rows[i].old_name, "untouched");
    }
    assert_eq!(env.core.preview_rename(&ids, &o).unwrap(), rows);
}

#[tokio::test]
async fn nothing_is_overwritten_and_only_the_conflicting_rows_are_refused() {
    let env = setup(plain()).await;
    let ids = finished(
        &env,
        &[
            "A Sample 1.zip", // -> Sample 1.zip: collides with the next one
            "B Sample 1.zip", // -> Sample 1.zip
            "C Sample 2.zip", // -> Sample 2.zip: taken by a file on disk
            "D Sample 3.zip", // -> Sample 3.zip: taken by another item
            "Sample 3.zip",   // (that item)
            "E Sample 4.zip", // -> Sample 4.zip: free
        ],
    )
    .await;
    std::fs::write(env.dest().join("Sample 2.zip"), b"somebody else's").unwrap();
    let o = opts(r"^[A-E] ", "", true, true);
    let before = on_disk(&env);
    let preview = env.core.preview_rename(&ids, &o).unwrap();
    assert_eq!(
        preview.iter().map(|r| r.status).collect::<Vec<_>>(),
        vec![
            RenameStatus::Conflict,
            RenameStatus::Conflict,
            RenameStatus::Conflict,
            RenameStatus::Conflict,
            RenameStatus::Unchanged,
            RenameStatus::Ok
        ],
        "{preview:?}"
    );
    assert_eq!(on_disk(&env), before);
    let done = env.core.rename_items(&ids, &o).await.unwrap();
    assert_eq!(done, preview);
    assert_eq!(
        std::fs::read(env.dest().join("Sample 2.zip")).unwrap(),
        b"somebody else's"
    );
    assert!(env.dest().join("Sample 4.zip").exists());
    assert!(!env.dest().join("E Sample 4.zip").exists());
    // the refused ones are where they were, with their own contents
    for (n, i) in [
        ("A Sample 1.zip", 0),
        ("B Sample 1.zip", 1),
        ("C Sample 2.zip", 2),
        ("D Sample 3.zip", 3),
    ] {
        assert_eq!(
            std::fs::read(env.dest().join(n)).unwrap(),
            payload(2000 + i, i as u8)
        );
    }
    assert_eq!(
        std::fs::read(env.dest().join("Sample 3.zip")).unwrap(),
        payload(2004, 4)
    );
}

#[tokio::test]
async fn a_name_planned_by_an_item_that_has_not_started_is_taken_too() {
    let env = setup(plain()).await;
    let ids = finished(&env, &["Old Name 1.zip"]).await;
    env.mock
        .state
        .add_file("7401", "New Name 1.zip", payload(2000, 9));
    env.add(vec![env.link("7401", "New Name 1.zip", Some(2000))], false)
        .await;
    let rows = env
        .core
        .rename_items(&ids, &opts("Old", "New", false, true))
        .await
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Conflict, "{rows:?}");
    assert!(env.dest().join("Old Name 1.zip").exists());
}

/// A crash between the file moving and the record following: at the next
/// start the record agrees with the disk (and the other way round).
#[tokio::test]
async fn a_crash_between_the_file_rename_and_the_record_update_is_finished_at_start() {
    let hit = Arc::new(AtomicBool::new(false));
    let h2 = hit.clone();
    let mut env = setup(Opts {
        tuning: Some(Box::new(move |t| {
            let h = h2.clone();
            t.ai_fault = Some(Fault::new(1 << 20, move |p| {
                p == "rename_moved" && !h.swap(true, Ordering::SeqCst)
            }));
        })),
        ..plain()
    })
    .await;
    let ids = finished(&env, &["Sample Saga 1.zip"]).await;
    let err = env
        .core
        .rename_items(&ids, &opts("Saga", "Tale", false, true))
        .await
        .unwrap_err();
    assert!(err.contains("simulated crash"), "{err}");
    // the file moved, the record did not follow
    assert!(env.dest().join("Sample Tale 1.zip").exists());
    assert!(!env.dest().join("Sample Saga 1.zip").exists());
    env.reopen(&Opts::default()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let it = env.items().remove(0);
    assert_eq!(it.name, "Sample Tale 1.zip");
    let path: String = sql(&env)
        .query_row("SELECT final_path FROM items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(PathBuf::from(path), env.dest().join("Sample Tale 1.zip"));
    let pending: String = sql(&env)
        .query_row("SELECT rename_to FROM items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pending, "");
    // a rename that was announced but never happened is simply forgotten
    sql(&env)
        .execute(
            "UPDATE items SET rename_to=?1",
            [env.dest().join("never.zip").to_string_lossy().to_string()],
        )
        .unwrap();
    env.reopen(&Opts::default()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(env.items()[0].name, "Sample Tale 1.zip");
    let pending: String = sql(&env)
        .query_row("SELECT rename_to FROM items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pending, "");
    assert!(env.dest().join("Sample Tale 1.zip").exists());
}

// ------------------------------------------------ findings of the final review

/// The recorded path and the rename target are one and the same file (what a
/// case-only rename is on a case-insensitive volume): a start-up after a
/// crash must never remove it.
#[tokio::test]
async fn reconcile_never_removes_a_file_that_is_its_own_rename_target() {
    let mut env = setup(plain()).await;
    let ids = finished(&env, &["Book One.zip"]).await;
    let path = env.dest().join("Book One.zip");
    env.core.shutdown().await;
    // died right after the rename began: the target is the recorded path
    sql(&env)
        .execute("UPDATE items SET rename_to=final_path", [])
        .unwrap();
    env.reopen(&Opts::default()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        std::fs::read(&path).unwrap(),
        payload(2000, 0),
        "the file was deleted"
    );
    assert_eq!(env.items()[0].name, "Book One.zip");
    let pending: String = sql(&env)
        .query_row("SELECT rename_to FROM items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pending, "");
    // the same, with the target spelled with other letter case: on a
    // case-insensitive volume that is the same file (emulated here by a hard
    // link): nothing is lost and the record ends up on the target
    let other = env.dest().join("book one.zip");
    std::fs::hard_link(&path, &other).unwrap();
    env.core.shutdown().await;
    sql(&env)
        .execute(
            "UPDATE items SET rename_to=?1",
            [other.to_string_lossy().to_string()],
        )
        .unwrap();
    env.reopen(&Opts::default()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(std::fs::read(&other).unwrap(), payload(2000, 0));
    assert_eq!(env.items()[0].name, "book one.zip");
    let _ = ids;
}

/// Case-only change: the preview and the result agree, and the file is renamed
/// (here the target exists as another name of the same file, which is what a
/// case-insensitive volume looks like to the program).
#[tokio::test]
async fn a_case_only_rename_works_and_preview_and_result_agree() {
    let env = setup(plain()).await;
    let ids = finished(&env, &["Book Two.zip"]).await;
    // on this (case-sensitive) volume it is a plain rename
    let o = opts("Book", "book", false, true);
    let preview = env.core.preview_rename(&ids, &o).unwrap();
    assert_eq!(preview[0].status, RenameStatus::Ok, "{preview:?}");
    let done = env.core.rename_items(&ids, &o).await.unwrap();
    assert_eq!(done, preview);
    assert!(env.dest().join("book Two.zip").exists());
    assert!(!env.dest().join("Book Two.zip").exists());
    // the target is another, different file: a conflict, in both
    let ids2 = finished_more(&env, &["Case Three.zip"], 10).await;
    std::fs::write(env.dest().join("case Three.zip"), b"another").unwrap();
    let o = opts("Case", "case", false, true);
    let preview = env.core.preview_rename(&ids2, &o).unwrap();
    let done = env.core.rename_items(&ids2, &o).await.unwrap();
    assert_eq!(preview[0].status, RenameStatus::Conflict, "{preview:?}");
    assert_eq!(done, preview);
    assert_eq!(
        std::fs::read(env.dest().join("case Three.zip")).unwrap(),
        b"another"
    );
    // the target is another name of the very same file: the case-insensitive
    // volume's situation: a plain rename, never a conflict, never a delete
    let ids3 = finished_more(&env, &["Dune Four.zip"], 20).await;
    std::fs::hard_link(
        env.dest().join("Dune Four.zip"),
        env.dest().join("dune Four.zip"),
    )
    .unwrap();
    let o = opts("Dune", "dune", false, true);
    let preview = env.core.preview_rename(&ids3, &o).unwrap();
    let done = env.core.rename_items(&ids3, &o).await.unwrap();
    assert_eq!(preview[0].status, RenameStatus::Ok, "{preview:?}");
    assert_eq!(done, preview);
    assert!(env.dest().join("dune Four.zip").exists());
    assert_eq!(
        env.items().iter().find(|i| i.id == ids3[0]).unwrap().name,
        "dune Four.zip"
    );
}

async fn finished_more(env: &Env, names: &[&str], first: usize) -> Vec<i64> {
    let mut links = vec![];
    let mut fids = vec![];
    for (i, n) in names.iter().enumerate() {
        let id = format!("{}", 7500 + first + i);
        env.mock
            .state
            .add_file(&id, n, payload(2000, (first + i) as u8));
        links.push(env.link(&id, n, Some(2000)));
        fids.push(id);
    }
    env.add(links, true).await;
    for f in &fids {
        env.wait_state(f, ItemState::Completed).await;
    }
    fids.iter().map(|f| env.item_by_file(f).id).collect()
}

/// An item that is not started when the plan is made, but starts and
/// finishes before the rename is applied: the rename must not touch it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rename_that_loses_the_race_with_a_download_start_is_busy() {
    let fault = Fault::new(1 << 20, move |p| {
        if p == "rename_planned" {
            std::thread::sleep(Duration::from_millis(1500));
        }
        false
    });
    let env = setup(Opts {
        tuning: Some(Box::new(move |t| t.ai_fault = Some(fault.clone()))),
        ..plain()
    })
    .await;
    env.mock
        .state
        .add_file("7601", "alpha one.zip", payload(3000, 1));
    env.add(vec![env.link("7601", "alpha one.zip", Some(3000))], false)
        .await;
    let id = env.item_by_file("7601").id;
    let core = env.core.clone();
    let h = tokio::spawn(async move {
        core.rename_items(&[id], &opts("alpha", "renamed", false, true))
            .await
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    env.core.start_items(&[id]).unwrap();
    env.wait_state("7601", ItemState::Completed).await;
    let rows = h.await.unwrap().unwrap();
    assert_eq!(rows[0].status, RenameStatus::Busy, "{rows:?}");
    // the item is as it was saved: name and path agree
    let it = env.item_by_file("7601");
    assert_eq!(it.name, "alpha one.zip");
    let path: Option<String> = sql(&env)
        .query_row("SELECT final_path FROM items", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        PathBuf::from(path.unwrap()),
        env.dest().join("alpha one.zip")
    );
    assert!(env.dest().join("alpha one.zip").exists());
}

/// A long new name keeps the split-archive suffix.
#[tokio::test]
async fn a_long_new_name_keeps_the_whole_suffix() {
    let env = setup(plain()).await;
    let names = ["aa.part2.rar", "bb.7z.001", "cc.r00", "dd.tar.gz", "ee.zip"];
    let ids = finished(&env, &names).await;
    let long = LONG.repeat(2);
    for (i, suffix) in [".part2.rar", ".7z.001", ".r00", ".tar.gz", ".zip"]
        .iter()
        .enumerate()
    {
        let base = &names[i][..2];
        let o = opts(base, &long, false, true);
        let rows = env.core.rename_items(&ids[i..i + 1], &o).await.unwrap();
        assert_eq!(rows[0].status, RenameStatus::Ok, "{rows:?}");
        let n = &rows[0].new_name;
        assert!(n.ends_with(suffix), "{n:?} lost {suffix}");
        assert!(n.len() <= 200, "{} bytes", n.len());
        assert!(env.dest().join(n).exists());
    }
}

/// A multi-volume extraction must not have a part renamed under it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_item_of_a_package_that_is_being_extracted_is_busy() {
    use mydownloader_core::extract::*;
    use std::path::Path;
    use std::sync::atomic::AtomicBool as Flag;
    struct Blocking {
        real: RealExtractor,
        gate: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        started: Arc<Flag>,
    }
    impl Extractor for Blocking {
        fn find_sets(&self, files: &[PathBuf]) -> Vec<ArchiveSet> {
            self.real.find_sets(files)
        }
        fn extract(
            &self,
            set: &ArchiveSet,
            dest: &Path,
            o: &ExtractOptions,
            p: &mut dyn FnMut(ExtractProgress),
            c: &Flag,
        ) -> std::result::Result<ExtractReport, ExtractError> {
            self.started.store(true, Ordering::SeqCst);
            let rx = self.gate.lock().unwrap().take();
            if let Some(rx) = rx {
                let _ = rx.recv();
            }
            self.real.extract(set, dest, o, p, c)
        }
        fn read_cover(
            &self,
            set: &ArchiveSet,
            pw: &[String],
            max: u64,
        ) -> std::result::Result<Option<CoverImage>, ExtractError> {
            self.real.read_cover(set, pw, max)
        }
    }
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let started = Arc::new(Flag::new(false));
    let ex = Arc::new(Blocking {
        real: RealExtractor,
        gate: std::sync::Mutex::new(Some(rx)),
        started: started.clone(),
    });
    let env = setup(Opts {
        extractor: Some(ex),
        tweak: Some(Box::new(|s| s.auto_extract = true)),
        ..Default::default()
    })
    .await;
    let z = {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        w.start_file("a.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        w.write_all(b"hi").unwrap();
        w.finish().unwrap().into_inner()
    };
    env.mock.state.add_file("7701", "pack one.zip", z.clone());
    env.add(
        vec![env.link("7701", "pack one.zip", Some(z.len() as u64))],
        true,
    )
    .await;
    env.wait_state("7701", ItemState::Completed).await;
    let t = std::time::Instant::now();
    while !started.load(Ordering::SeqCst) {
        assert!(t.elapsed() < Duration::from_secs(15));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let id = env.item_by_file("7701").id;
    let rows = env
        .core
        .rename_items(&[id], &opts("pack", "bundle", false, true))
        .await
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Busy, "{rows:?}");
    assert!(env.dest().join("pack one.zip").exists());
    let _ = tx.send(());
    tokio::time::sleep(Duration::from_millis(800)).await;
    let rows = env
        .core
        .rename_items(&[id], &opts("pack", "bundle", false, true))
        .await
        .unwrap();
    assert_eq!(rows[0].status, RenameStatus::Ok, "{rows:?}");
}
