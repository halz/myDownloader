mod common;
use common::*;
use mydownloader_core::*;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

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
    let env = setup(Opts::default()).await;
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
    let env = setup(Opts::default()).await;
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
    let env = setup(Opts::default()).await;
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
    let env = setup(Opts::default()).await;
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
    let env = setup(Opts::default()).await;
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
    let env = setup(Opts::default()).await;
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
    let env = setup(Opts::default()).await;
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
        ..Default::default()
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
