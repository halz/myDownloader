mod common;
use common::*;
use mydownloader_core::*;
use serde_json::json;

#[tokio::test]
async fn dto_json_matches_types_ts() {
    let env = setup(Opts::default()).await;
    env.mock.state.add_file("9001", "a.bin", payload(10, 1));
    let pid = env
        .add(vec![env.link("9001", "a.bin", Some(10))], false)
        .await;
    let pk = env.core.list_packages().unwrap();
    let j = serde_json::to_value(&pk).unwrap();
    assert_eq!(j[0]["id"], pid);
    for k in [
        "name",
        "destDir",
        "createdAt",
        "hasPassword",
        "extractState",
        "extractProgress",
        "extractError",
        "items",
    ] {
        assert!(j[0].get(k).is_some(), "package.{k}");
    }
    assert_eq!(j[0]["extractState"], "none");
    let it = &j[0]["items"][0];
    for k in [
        "id",
        "packageId",
        "fileId",
        "url",
        "name",
        "relativeDir",
        "size",
        "downloaded",
        "state",
        "error",
        "speed",
        "verified",
    ] {
        assert!(it.get(k).is_some(), "item.{k}");
    }
    assert_eq!(it["state"], "paused");
    assert_eq!(it["verified"], false);
    assert_eq!(it["fileId"], "9001");
    assert!(it["error"].is_null());

    let s = serde_json::to_value(env.core.get_settings()).unwrap();
    for k in [
        "defaultDestDir",
        "recentDestDirs",
        "maxConcurrentDownloads",
        "connectionsPerFile",
        "speedLimitEnabled",
        "speedLimitKib",
        "autoStart",
        "verifyMd5",
        "clipboardMonitor",
        "autoExtract",
        "extractToSubfolder",
        "deleteArchivesAfterExtract",
        "extractPasswords",
        "notifyOnComplete",
        "apiLog",
        "language",
    ] {
        assert!(s.get(k).is_some(), "settings.{k}");
    }
    assert_eq!(s["language"], "ja");
    assert_eq!(s["connectionsPerFile"], 1);
    let back: Settings = serde_json::from_value(s).unwrap();
    assert_eq!(back, env.core.get_settings());

    let a = serde_json::to_value(env.core.get_account()).unwrap();
    for k in [
        "loggedIn",
        "email",
        "isPremium",
        "premiumEndTime",
        "trafficLeft",
        "trafficTotal",
        "credentialsSaved",
    ] {
        assert!(a.get(k).is_some(), "account.{k}");
    }
    // commands accept the TS shapes
    let l: NewLink = serde_json::from_value(
        json!({"url":"u","fileId":"1","name":null,"size":null,"relativeDir":""}),
    )
    .unwrap();
    assert_eq!(l.file_id, "1");
    let c: SortColumn = serde_json::from_value(json!("created")).unwrap();
    let d: SortDirection = serde_json::from_value(json!("DESC")).unwrap();
    assert_eq!((c, d), (SortColumn::Created, SortDirection::Desc));
}

#[test]
fn events_match_names_and_payloads() {
    let ev = CoreEvent::DownloadsProgress(ProgressEvent {
        items: vec![ProgressItem {
            id: 1,
            downloaded: 2,
            speed: 3,
            state: ItemState::Downloading,
        }],
        total_speed: 3,
    });
    assert_eq!(ev.name(), "downloads:progress");
    assert_eq!(
        ev.payload(),
        json!({"items":[{"id":1,"downloaded":2,"speed":3,"state":"downloading"}],"totalSpeed":3})
    );
    let st = CoreEvent::ApiStatus(ApiStatus {
        available: false,
        message: Some("boom".into()),
        retry_at: Some(1_900_000_000),
    });
    assert_eq!(st.name(), "api:status");
    assert_eq!(
        st.payload(),
        json!({"available":false,"message":"boom","retryAt":1900000000})
    );
    assert_eq!(CoreEvent::DownloadsChanged.name(), "downloads:changed");
    assert!(CoreEvent::DownloadsChanged.payload().is_null());
    let a = CoreEvent::AuthRequired(AuthRequiredEvent {
        reason: AuthReason::TwoFactor,
        message: "m".into(),
    });
    assert_eq!(a.payload(), json!({"reason":"two_factor","message":"m"}));
    let x = CoreEvent::ExtractProgress(ExtractEvent {
        package_id: 4,
        state: ExtractState::Extracting,
        progress: 0.5,
        current_file: None,
        error: None,
    });
    assert_eq!(
        x.payload(),
        json!({"packageId":4,"state":"extracting","progress":0.5,"currentFile":null,"error":null})
    );
    assert_eq!(
        serde_json::to_value(&x).unwrap()["event"],
        "extract:progress"
    );
}

#[tokio::test]
async fn settings_are_clamped_persisted_and_applied() {
    let mut env = setup(Opts::default()).await;
    let mut s = env.core.get_settings();
    assert_eq!(s.default_dest_dir, env.dest_str());
    s.max_concurrent_downloads = 99;
    s.connections_per_file = 0;
    s.recent_dest_dirs = (0..15).map(|i| format!("/d{i}")).collect();
    s.extract_passwords = vec!["x".into()];
    let s2 = env.core.set_settings(s).unwrap();
    assert_eq!(
        (s2.max_concurrent_downloads, s2.connections_per_file),
        (10, 1)
    );
    assert_eq!(s2.recent_dest_dirs.len(), 10);
    env.reopen(&Opts::default()).await;
    assert_eq!(env.core.get_settings(), s2);
}
