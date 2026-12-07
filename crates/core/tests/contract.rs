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

fn keys(v: &serde_json::Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

fn sorted(mut v: Vec<&str>) -> Vec<String> {
    v.sort();
    v.into_iter().map(String::from).collect()
}

#[tokio::test]
async fn new_dtos_match_types_ts() {
    let env = setup(Opts::default()).await;
    env.mock.state.add_file("9101", "a.bin", payload(10, 1));
    env.add(vec![env.link("9101", "a.bin", Some(10))], false)
        .await;
    let j = serde_json::to_value(env.core.list_packages().unwrap()).unwrap();
    let it = &j[0]["items"][0];
    assert_eq!(it["aiState"], "none");
    assert!(it["aiError"].is_null());
    for st in [
        AiState::None,
        AiState::Pending,
        AiState::Processing,
        AiState::Done,
        AiState::Failed,
    ] {
        assert_eq!(serde_json::to_value(st).unwrap(), st.as_str());
    }

    let s = serde_json::to_value(env.core.get_settings()).unwrap();
    for k in [
        "skipExisting",
        "skipDuplicateVolumes",
        "packageSubfolder",
        "packageNameFromPageTitle",
        "groupByWorkTitle",
        "folderRules",
        "ai",
    ] {
        assert!(s.get(k).is_some(), "settings.{k}");
    }
    assert_eq!(s["skipExisting"], true);
    assert_eq!(s["skipDuplicateVolumes"], true);
    assert_eq!(s["packageSubfolder"], true);
    assert_eq!(s["packageNameFromPageTitle"], true);
    assert_eq!(s["groupByWorkTitle"], false);
    assert_eq!(s["folderRules"], json!([]));
    assert_eq!(
        keys(&s["ai"]),
        sorted(vec![
            "enabled",
            "provider",
            "anthropicModel",
            "openaiBaseUrl",
            "openaiModel",
            "stagingDir",
            "renameTemplate",
            "renameTemplateNoVolume"
        ])
    );
    assert_eq!(s["ai"]["enabled"], false);
    assert_eq!(s["ai"]["provider"], "anthropic");
    assert_eq!(s["ai"]["anthropicModel"], "claude-opus-5-5");
    assert_eq!(s["ai"]["openaiBaseUrl"], "https://api.openai.com/v1");
    assert_eq!(s["ai"]["renameTemplate"], "{title} 第{volume2}巻");
    assert_eq!(s["ai"]["renameTemplateNoVolume"], "{title}");
    assert_eq!(
        s["ai"]["stagingDir"],
        format!("{}/_AI未処理", env.dest_str())
    );

    // a Settings document in the TS shape, with a rule and the other provider
    let ts = json!({
        "folderRules": [{"id": "r1", "name": "n", "enabled": true, "destDir": "/x/{title}",
            "conditions": [{"field": "workTitle", "op": "startsWith", "value": "a"},
                           {"field": "sourceUrl", "op": "regex", "value": "x"},
                           {"field": "packageName", "op": "endsWith", "value": "x"},
                           {"field": "fileName", "op": "equals", "value": "x"},
                           {"field": "extension", "op": "contains", "value": "x"},
                           {"field": "author", "op": "contains", "value": "x"},
                           {"field": "publisher", "op": "contains", "value": "x"}]}],
    });
    let mut full = s.clone();
    full["folderRules"] = ts["folderRules"].clone();
    full["ai"]["provider"] = json!("openai_compatible");
    let back: Settings = serde_json::from_value(full.clone()).unwrap();
    assert_eq!(back.ai.provider, AiProvider::OpenaiCompatible);
    assert_eq!(back.folder_rules[0].conditions.len(), 7);
    assert_eq!(serde_json::to_value(&back).unwrap(), full);

    let l = CheckedLink {
        url: "u".into(),
        file_id: "1".into(),
        name: None,
        size: None,
        status: LinkStatus::Online,
        relative_dir: String::new(),
        error: None,
        source_url: Some("p".into()),
        title_key: Some(TitleKey {
            title: "t".into(),
            volume: "1".into(),
            part: String::new(),
            ..Default::default()
        }),
        exists_locally: true,
        duplicate_of: None,
    };
    let lj = serde_json::to_value(&l).unwrap();
    assert_eq!(
        keys(&lj),
        sorted(vec![
            "url",
            "fileId",
            "name",
            "size",
            "status",
            "relativeDir",
            "error",
            "sourceUrl",
            "titleKey",
            "existsLocally",
            "duplicateOf"
        ])
    );
    assert_eq!(
        lj["titleKey"],
        json!({"title": "t", "volume": "1", "part": ""})
    );
    let r = LinkCheckResult {
        links: vec![l],
        pages: vec![PageInfo {
            url: "u".into(),
            title: "t".into(),
            clean_title: "c".into(),
            link_count: 1,
            error: None,
        }],
    };
    let rj = serde_json::to_value(&r).unwrap();
    assert_eq!(keys(&rj), sorted(vec!["links", "pages"]));
    assert_eq!(
        keys(&rj["pages"][0]),
        sorted(vec!["url", "title", "cleanTitle", "linkCount", "error"])
    );
    let w = WatchPage {
        id: 1,
        url: "u".into(),
        title: "t".into(),
        interval_minutes: 15,
        dest_dir: "/d".into(),
        enabled: true,
        last_checked_at: None,
        last_added_at: None,
        last_error: None,
        known_links: 0,
        added_links: 0,
        skipped_links: 0,
        package_name: None,
        package_subfolder: true,
        password: None,
    };
    assert_eq!(
        keys(&serde_json::to_value(w).unwrap()),
        sorted(vec![
            "id",
            "url",
            "title",
            "intervalMinutes",
            "destDir",
            "enabled",
            "lastCheckedAt",
            "lastAddedAt",
            "lastError",
            "knownLinks",
            "addedLinks",
            "skippedLinks",
            "packageName",
            "packageSubfolder",
            "password"
        ])
    );
    assert_eq!(
        serde_json::to_value(AiKeyStatus {
            anthropic: true,
            openai_compatible: false
        })
        .unwrap(),
        json!({"anthropic": true, "openaiCompatible": false})
    );
    let b: BookInfo = serde_json::from_value(
        json!({"title":"t","volume":"1","author":"a","publisher":"p","confidence":0.5}),
    )
    .unwrap();
    assert_eq!(b.confidence, 0.5);
    let n: NewLink = serde_json::from_value(
        json!({"url":"u","fileId":"1","name":null,"size":null,"relativeDir":"","sourceUrl":"p"}),
    )
    .unwrap();
    assert_eq!(n.source_url.as_deref(), Some("p"));
    // events
    let added = CoreEvent::WatchesAdded(WatchesAddedEvent {
        watch_id: 3,
        title: "T".into(),
        count: 2,
        skipped: 1,
    });
    assert_eq!(added.name(), "watches:added");
    assert_eq!(
        added.payload(),
        json!({"watchId": 3, "title": "T", "count": 2, "skipped": 1})
    );
    assert_eq!(CoreEvent::WatchesChanged.name(), "watches:changed");
    assert!(CoreEvent::WatchesChanged.payload().is_null());
}
