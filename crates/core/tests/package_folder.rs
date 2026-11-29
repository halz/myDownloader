mod common;
use common::*;
use mydownloader_core::*;
use std::path::{Path, PathBuf};

fn rule(dest: &str) -> FolderRule {
    FolderRule {
        id: "r".into(),
        name: "zips".into(),
        enabled: true,
        conditions: vec![RuleCondition {
            field: RuleField::Extension,
            op: RuleOp::Equals,
            value: "zip".into(),
        }],
        dest_dir: dest.into(),
    }
}

async fn add_one(env: &Env, pkg: &str, file: &str, rel: &str, sub: bool) -> i64 {
    env.mock.state.add_file("8100", file, payload(2000, 1));
    let mut l = env.link("8100", file, Some(2000));
    l.relative_dir = rel.into();
    let pid = env
        .core
        .add_package(pkg.into(), env.dest_str(), None, vec![l], true, sub)
        .await
        .unwrap();
    env.wait_state("8100", ItemState::Completed).await;
    pid
}

fn under(env: &Env) -> Vec<String> {
    fn walk(d: &Path, base: &Path, out: &mut Vec<String>) {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, base, out);
                } else {
                    out.push(p.strip_prefix(base).unwrap().to_string_lossy().into_owned());
                }
            }
        }
    }
    let mut v = vec![];
    walk(
        &env.dir.path().join("dl"),
        &env.dir.path().join("dl"),
        &mut v,
    );
    v.sort();
    v
}

#[tokio::test]
async fn files_go_in_a_folder_named_after_the_package_or_not() {
    let env = setup(Opts::default()).await;
    let pid = add_one(
        &env,
        "Weekly scans",
        "Sample Saga 第1巻.zip",
        "sub/dir",
        true,
    )
    .await;
    assert_eq!(
        under(&env),
        vec!["Weekly scans/sub/dir/Sample Saga 第1巻.zip"]
    );
    // "open folder" shows the package's folder
    assert_eq!(
        env.core.package_dir(pid).unwrap(),
        env.dest().join("Weekly scans")
    );
    env.core.remove_packages(&[pid], true).await.unwrap();

    let env = setup(Opts::default()).await;
    let pid = add_one(
        &env,
        "Weekly scans",
        "Sample Saga 第1巻.zip",
        "sub/dir",
        false,
    )
    .await;
    assert_eq!(under(&env), vec!["sub/dir/Sample Saga 第1巻.zip"]);
    assert_eq!(env.core.package_dir(pid).unwrap(), env.dest());
}

#[tokio::test]
async fn a_matching_rule_is_used_as_written_and_may_use_the_package_name() {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| {
            s.folder_rules = vec![rule("/RULES/{package}")]
        })),
        ..Default::default()
    })
    .await;
    // (a rule's destination must exist as a place we can write: use a temp dir)
    let ruled = env.dir.path().join("ruled");
    let mut s = env.core.get_settings();
    s.folder_rules = vec![rule(&format!("{}/{{package}}", ruled.display()))];
    env.core.set_settings(s).unwrap();
    add_one(&env, "Weekly scans", "Sample Saga 第1巻.zip", "", true).await;
    let f = ruled.join("Weekly scans").join("Sample Saga 第1巻.zip");
    assert!(f.exists(), "{:?}", under(&env));
    // no package folder was added below the rule's destination, and nothing
    // is left in the package folder
    assert!(!ruled.join("Weekly scans").join("Weekly scans").exists());
    assert!(!env.dest().join("Weekly scans").exists());
    // a rule that does not match leaves the file in the package folder
    let mut s = env.core.get_settings();
    s.folder_rules = vec![FolderRule {
        dest_dir: ruled.join("pdfs").to_string_lossy().into_owned(),
        conditions: vec![RuleCondition {
            field: RuleField::Extension,
            op: RuleOp::Equals,
            value: "pdf".into(),
        }],
        ..rule("")
    }];
    env.core.set_settings(s).unwrap();
    env.mock
        .state
        .add_file("8101", "other.zip", payload(2000, 2));
    env.core
        .add_package(
            "Second".into(),
            env.dest_str(),
            None,
            vec![env.link("8101", "other.zip", Some(2000))],
            true,
            true,
        )
        .await
        .unwrap();
    env.wait_state("8101", ItemState::Completed).await;
    assert!(env.dest().join("Second/other.zip").exists());
    // a rule's destination may now use {package}
    let mut s = env.core.get_settings();
    s.folder_rules = vec![rule("/x/{package}/{nonsense}")];
    assert!(env.core.set_settings(s).is_err());
}

#[tokio::test]
async fn a_work_folder_that_only_repeats_the_package_folder_is_not_nested() {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| s.group_by_work_title = true)),
        ..Default::default()
    })
    .await;
    add_one(&env, "Sample Saga", "Sample Saga 第1巻.zip", "", true).await;
    assert_eq!(under(&env), vec!["Sample Saga/Sample Saga 第1巻.zip"]);
    let env = setup(Opts {
        tweak: Some(Box::new(|s| s.group_by_work_title = true)),
        ..Default::default()
    })
    .await;
    add_one(&env, "Weekly scans", "Sample Saga 第1巻.zip", "", true).await;
    assert_eq!(
        under(&env),
        vec!["Weekly scans/Sample Saga/Sample Saga 第1巻.zip"]
    );
}

#[tokio::test]
async fn hostile_package_names_stay_inside_the_destination() {
    for (n, evil) in [
        "..",
        "../../escape",
        "/etc/passwd",
        "C:\\Windows\\x",
        "CON",
        "nul.txt",
        "a/b",
        "  ",
        "x..",
    ]
    .iter()
    .enumerate()
    {
        let env = setup(Opts::default()).await;
        let id = format!("82{n:02}");
        env.mock
            .state
            .add_file(&id, "Sample Saga 第1巻.zip", payload(2000, 1));
        env.core
            .add_package(
                (*evil).into(),
                env.dest_str(),
                None,
                vec![env.link(&id, "Sample Saga 第1巻.zip", Some(2000))],
                true,
                true,
            )
            .await
            .unwrap();
        env.wait_state(&id, ItemState::Completed).await;
        let files = under(&env);
        assert_eq!(files.len(), 1, "{evil:?}: {files:?}");
        let rel = PathBuf::from(&files[0]);
        assert_eq!(rel.components().count(), 2, "{evil:?}: {files:?}");
        assert!(
            rel.components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
            "{evil:?}: {files:?}"
        );
        // nothing was written outside the destination
        let siblings: Vec<_> = std::fs::read_dir(env.dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !siblings
                .iter()
                .any(|s| s == "escape" || s == "etc" || s == "Windows"),
            "{evil:?}: {siblings:?}"
        );
    }
}

/// Packages made before the package folder existed keep their destinations.
#[tokio::test]
async fn packages_from_before_keep_their_destinations() {
    let mut env = setup(Opts::default()).await;
    env.mock
        .state
        .add_file("8301", "Old one.zip", payload(2000, 1));
    env.core
        .add_package(
            "Old package".into(),
            env.dest_str(),
            None,
            vec![env.link("8301", "Old one.zip", Some(2000))],
            false,
            true,
        )
        .await
        .unwrap();
    // as a database of the previous version has it: no folder, nothing
    // decided yet
    let c = rusqlite::Connection::open(env.data_dir().join("mydownloader.sqlite3")).unwrap();
    c.execute("UPDATE packages SET subfolder=0", []).unwrap();
    c.execute("UPDATE items SET dest_dir=''", []).unwrap();
    drop(c);
    env.reopen(&Opts::default()).await;
    let id = env.item_by_file("8301").id;
    env.core.start_items(&[id]).unwrap();
    env.wait_state("8301", ItemState::Completed).await;
    assert_eq!(under(&env), vec!["Old one.zip"]);
    let pid = env.core.list_packages().unwrap()[0].id;
    assert_eq!(env.core.package_dir(pid).unwrap(), env.dest());
    // and a new package in the same destination gets its folder
    env.mock
        .state
        .add_file("8302", "New one.zip", payload(2000, 2));
    env.core
        .add_package(
            "New package".into(),
            env.dest_str(),
            None,
            vec![env.link("8302", "New one.zip", Some(2000))],
            true,
            true,
        )
        .await
        .unwrap();
    env.wait_state("8302", ItemState::Completed).await;
    assert_eq!(under(&env), vec!["New package/New one.zip", "Old one.zip"]);
}

#[tokio::test]
async fn the_setting_defaults_on_and_is_what_a_remote_package_can_override() {
    let env = setup(Opts::default()).await;
    assert!(env.core.get_settings().package_subfolder);
    assert!(env.core.get_settings().skip_duplicate_volumes);
    let f = RemoteFile {
        file_id: "8401".into(),
        name: "Remote one.zip".into(),
        size: 2000,
        created: 0,
        url: String::new(),
        hash: String::new(),
    };
    env.mock
        .state
        .add_file("8401", "Remote one.zip", payload(2000, 1));
    env.core
        .add_remote(
            "Remote pkg".into(),
            env.dest_str(),
            None,
            vec![f],
            vec![],
            true,
            true,
        )
        .await
        .unwrap();
    env.wait_state("8401", ItemState::Completed).await;
    assert_eq!(under(&env), vec!["Remote pkg/Remote one.zip"]);
}
