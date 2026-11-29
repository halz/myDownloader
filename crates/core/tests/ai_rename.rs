mod common;
use base64::Engine as _;
use common::web::*;
use common::*;
use mydownloader_core::extract::*;
use mydownloader_core::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEY: &str = "sk-ant-TESTKEY-123456";

#[derive(Clone)]
enum Cover {
    Image(Vec<u8>),
    NoImage,
    WrongPassword,
    Corrupt(String),
}

#[derive(Clone, Debug)]
struct CoverCall {
    volumes: Vec<String>,
    passwords: Vec<String>,
}

struct CoverFake {
    real: RealExtractor,
    covers: Mutex<HashMap<String, Cover>>,
    default: Mutex<Cover>,
    calls: Mutex<Vec<CoverCall>>,
    /// The first read waits for this (restart test).
    gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        image::Rgba([(x % 251) as u8, (y % 241) as u8, 80, 255])
    });
    let mut out = Vec::new();
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

impl CoverFake {
    fn new() -> Arc<CoverFake> {
        Arc::new(CoverFake {
            real: RealExtractor,
            covers: Mutex::new(HashMap::new()),
            default: Mutex::new(Cover::Image(png(400, 600))),
            calls: Mutex::new(vec![]),
            gate: Mutex::new(None),
        })
    }
    fn set(&self, first_volume_name: &str, c: Cover) {
        self.covers
            .lock()
            .unwrap()
            .insert(first_volume_name.into(), c);
    }
    fn calls(&self) -> Vec<CoverCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl Extractor for CoverFake {
    fn find_sets(&self, files: &[PathBuf]) -> Vec<ArchiveSet> {
        self.real.find_sets(files)
    }
    fn extract(
        &self,
        set: &ArchiveSet,
        dest: &Path,
        o: &ExtractOptions,
        p: &mut dyn FnMut(ExtractProgress),
        c: &AtomicBool,
    ) -> Result<ExtractReport, ExtractError> {
        self.real.extract(set, dest, o, p, c)
    }
    fn read_cover(
        &self,
        set: &ArchiveSet,
        passwords: &[String],
        _max: u64,
    ) -> Result<Option<CoverImage>, ExtractError> {
        let name = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().into_owned();
        self.calls.lock().unwrap().push(CoverCall {
            volumes: set.volumes.iter().map(name).collect(),
            passwords: passwords.to_vec(),
        });
        let gate = self.gate.lock().unwrap().take();
        if let Some(rx) = gate {
            let _ = rx.recv();
        }
        let first = name(&set.volumes[0]);
        let c = self
            .covers
            .lock()
            .unwrap()
            .get(&first)
            .cloned()
            .unwrap_or_else(|| self.default.lock().unwrap().clone());
        match c {
            Cover::Image(b) => Ok(Some(CoverImage {
                entry_name: "001.png".into(),
                bytes: b,
            })),
            Cover::NoImage => Ok(None),
            Cover::WrongPassword => Err(ExtractError::WrongPassword),
            Cover::Corrupt(m) => Err(ExtractError::Corrupt(m)),
        }
    }
}

struct Rig {
    env: Env,
    ai: MockAi,
    keys: Arc<MemoryKeyStore>,
    fake: Arc<CoverFake>,
}

impl Rig {
    fn staging(&self) -> PathBuf {
        self.env.dest().join("_AI未処理")
    }
    async fn wait_ai(&self, file_id: &str, st: AiState) -> DownloadItem {
        let t = Instant::now();
        loop {
            let it = self.env.item_by_file(file_id);
            if it.ai_state == st {
                return it;
            }
            if t.elapsed() > Duration::from_secs(20) {
                panic!("timeout waiting for {file_id} to be {st:?}, now {it:?}");
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    }
    /// Adds a downloadable archive and returns its file id.
    async fn add(&self, id: &str, name: &str) {
        self.env.mock.state.add_file(id, name, payload(3000, 5));
        self.env
            .add(vec![self.env.link(id, name, Some(3000))], true)
            .await;
    }
}

fn provider_opts(
    provider: AiProvider,
    keys: Arc<MemoryKeyStore>,
    ai: &MockAi,
    fake: Arc<CoverFake>,
    tweak: Option<Tweak>,
) -> Opts {
    let base = ai.openai_base();
    let eps = AiEndpoints {
        anthropic_base: Some(ai.root.clone()),
        openai_base: None,
    };
    Opts {
        extractor: Some(fake),
        ai: Some((keys, eps)),
        tweak: Some(Box::new(move |s| {
            s.ai.enabled = true;
            s.ai.provider = provider;
            s.ai.openai_base_url = base.clone();
            s.ai.openai_model = "local-model".into();
            if let Some(t) = &tweak {
                t(s);
            }
        })),
        ..Default::default()
    }
}

async fn rig_with(provider: AiProvider, key: Option<&str>, tweak: Option<Tweak>) -> Rig {
    let ai = start_ai().await;
    let keys = Arc::new(MemoryKeyStore::new());
    if let Some(k) = key {
        keys.set(provider, Some(k)).unwrap();
    }
    let fake = CoverFake::new();
    let env = setup(provider_opts(
        provider,
        keys.clone(),
        &ai,
        fake.clone(),
        tweak,
    ))
    .await;
    Rig {
        env,
        ai,
        keys,
        fake,
    }
}

async fn rig() -> Rig {
    rig_with(AiProvider::Anthropic, Some(KEY), None).await
}

fn files_under(dir: &Path) -> Vec<String> {
    let mut out = vec![];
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
    walk(dir, dir, &mut out);
    out.sort();
    out
}

// ------------------------------------------------------------- success

#[tokio::test]
async fn anthropic_success_renames_and_moves_and_sends_the_exact_request() {
    let r = rig().await;
    r.fake.set("scan_0001.zip", Cover::Image(png(3000, 2000)));
    r.add("8001", "scan_0001.zip").await;
    // while it is held in staging the state is visible
    let it = r.wait_ai("8001", AiState::Done).await;
    assert_eq!(it.ai_error, None);
    assert_eq!(it.name, "Sample Saga 第03巻.zip");
    assert_eq!(files_under(&r.env.dest()), vec!["Sample Saga 第03巻.zip"]);
    assert!(files_under(&r.staging()).is_empty());
    assert_eq!(r.env.item_by_file("8001").state, ItemState::Completed);
    assert!(r.env.item_by_file("8001").verified);

    let reqs = r.ai.requests();
    assert_eq!(reqs.len(), 1);
    let q = &reqs[0];
    assert_eq!(q.path, "/v1/messages");
    assert_eq!(q.headers["x-api-key"], KEY);
    assert_eq!(q.headers["anthropic-version"], "2026-10-21");
    assert_eq!(q.headers["content-type"], "application/json");
    assert_eq!(
        q.headers["anthropic-beta"],
        "server-side-fallback-2026-07-01"
    );
    assert!(!q.headers.contains_key("authorization"));
    let b = &q.body;
    assert_eq!(b["model"], "claude-opus-5-5");
    assert_eq!(b["max_tokens"], 16000);
    assert_eq!(b["fallbacks"], "default");
    assert_eq!(b["output_config"]["effort"], "low");
    let fmt = &b["output_config"]["format"];
    assert_eq!(fmt["type"], "json_schema");
    assert_eq!(fmt["schema"]["additionalProperties"], false);
    let required: Vec<&str> = fmt["schema"]["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for k in ["title", "volume", "author", "publisher", "confidence"] {
        assert!(required.contains(&k), "{k}");
        assert!(fmt["schema"]["properties"].get(k).is_some());
    }
    let schema_text = fmt["schema"].to_string();
    for banned in ["minimum", "maximum", "minLength", "maxLength", "multipleOf"] {
        assert!(!schema_text.contains(banned), "{banned}");
    }
    for k in [
        "temperature",
        "top_p",
        "top_k",
        "thinking",
        "tool_choice",
        "stream",
    ] {
        assert!(b.get(k).is_none(), "{k} must not be sent");
    }
    let msgs = b["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 1, "one user message, no assistant prefill");
    assert_eq!(msgs[0]["role"], "user");
    let content = msgs[0]["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "image");
    assert_eq!(content[0]["source"]["type"], "base64");
    assert_eq!(content[0]["source"]["media_type"], "image/jpeg");
    assert_eq!(content[1]["type"], "text");
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(content[0]["source"]["data"].as_str().unwrap())
        .unwrap();
    assert_eq!(&jpeg[..3], &[0xFF, 0xD8, 0xFF]);
    let img = image::load_from_memory(&jpeg).unwrap();
    assert_eq!(
        img.width().max(img.height()),
        1568,
        "scaled to 1568 px on the long edge"
    );
    assert!(content[1]["text"].as_str().unwrap().contains("front cover"));
    // the reader got the saved passwords list (none) and the file in staging
    let calls = r.fake.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].volumes, vec!["scan_0001.zip"]);
}

#[tokio::test]
async fn effort_and_fallbacks_depend_on_the_model() {
    // (model, effort, fallbacks, structured output)
    for (model, effort, fallback, structured) in [
        ("claude-opus-5-5", true, true, true),
        ("claude-opus-5", true, true, true),
        ("claude-sonnet-5-5", true, true, true),
        ("claude-fable-5-2", true, true, true),
        ("claude-sonnet-5", true, false, true),
        ("claude-haiku-5-5", true, false, true),
        ("claude-opus-4-8", true, false, true),
        ("claude-sonnet-4-6", true, false, false),
        ("claude-sonnet-4-5", false, false, false),
        ("claude-haiku-4-5", false, false, true),
        ("claude-opus-4-5", false, false, true),
        ("claude-opus-4-1", false, false, true),
        ("claude-haiku-4-5-20251001", false, false, true),
        ("claude-3-5-haiku-latest", false, false, false),
    ] {
        let m = model.to_string();
        let r = rig_with(
            AiProvider::Anthropic,
            Some(KEY),
            Some(Box::new(move |s| s.ai.anthropic_model = m.clone())),
        )
        .await;
        r.add("8101", "x.zip").await;
        r.wait_ai("8101", AiState::Done).await;
        let q = &r.ai.requests()[0];
        assert_eq!(q.body["model"], model);
        assert_eq!(
            q.body["output_config"].get("effort").is_some(),
            effort,
            "{model} effort"
        );
        assert_eq!(
            q.body.get("fallbacks").is_some(),
            fallback,
            "{model} fallbacks"
        );
        assert_eq!(
            q.headers.contains_key("anthropic-beta"),
            fallback,
            "{model} beta header"
        );
        // only models documented to accept a schema get one; the others are
        // told in the prompt and their reply is read tolerantly
        assert_eq!(
            q.body["output_config"].get("format").is_some(),
            structured,
            "{model} format"
        );
        assert!(q.body["messages"][0]["content"][1]["text"]
            .as_str()
            .unwrap()
            .contains("JSON"));
    }
}

#[tokio::test]
async fn naming_templates_rules_grouping_and_hostile_output() {
    let author_dir = tempfile::tempdir().unwrap();
    let ad = author_dir.path().to_string_lossy().into_owned();
    let r = rig_with(
        AiProvider::Anthropic,
        Some(KEY),
        Some(Box::new(move |s| {
            s.group_by_work_title = true;
            s.folder_rules = vec![FolderRule {
                id: "a".into(),
                name: "by author".into(),
                enabled: true,
                conditions: vec![RuleCondition {
                    field: RuleField::Author,
                    op: RuleOp::Contains,
                    value: "some author".into(),
                }],
                dest_dir: format!("{ad}/{{author}}"),
            }];
        })),
    )
    .await;
    r.add("8201", "a.zip").await;
    r.wait_ai("8201", AiState::Done).await;
    // rule by AI author, then the grouping folder named after the work
    assert_eq!(
        files_under(author_dir.path()),
        vec!["Some Author/Sample Saga/Sample Saga 第03巻.zip"]
    );
    assert!(
        files_under(&r.env.dest()).is_empty()
            || files_under(&r.env.dest())
                .iter()
                .all(|f| f.starts_with("_AI"))
    );
    // no author known: package folder + grouping
    r.ai.set_book(json!({"title": "Lone Tale", "volume": "", "author": "", "publisher": "", "confidence": 0.9}));
    r.add("8202", "b.zip").await;
    r.wait_ai("8202", AiState::Done).await;
    assert!(r.env.dest().join("Lone Tale/Lone Tale.zip").exists());
    // hostile model output cannot leave the destination
    r.ai.set_book(json!({"title": "../../evil/..\\x", "volume": "2", "author": "../..", "publisher": "/abs", "confidence": 0.9}));
    r.add("8203", "c.zip").await;
    let it = r.wait_ai("8203", AiState::Done).await;
    assert!(!it.name.contains(['/', '\\']), "{}", it.name);
    let all = files_under(author_dir.path());
    let all_dest = files_under(&r.env.dest());
    for f in all.iter().chain(all_dest.iter()) {
        assert!(f.split('/').all(|c| c != ".." && c != "."), "{f}");
    }
    let outside = r.env.dir.path().parent().unwrap();
    assert!(!outside.join("evil").exists());
    assert!(!r.env.dir.path().join("evil").exists());
}

#[tokio::test]
async fn name_collision_never_replaces_an_existing_file() {
    let r = rig().await;
    std::fs::create_dir_all(r.env.dest()).unwrap();
    std::fs::write(r.env.dest().join("Sample Saga 第03巻.zip"), b"OLD CONTENT").unwrap();
    r.add("8301", "scan.zip").await;
    let it = r.wait_ai("8301", AiState::Done).await;
    assert_eq!(it.name, "Sample Saga 第03巻 (1).zip");
    assert_eq!(
        std::fs::read(r.env.dest().join("Sample Saga 第03巻.zip")).unwrap(),
        b"OLD CONTENT"
    );
    assert_eq!(
        std::fs::read(r.env.dest().join("Sample Saga 第03巻 (1).zip"))
            .unwrap()
            .len(),
        3000
    );
    // and once more
    r.add("8302", "scan2.zip").await;
    let it = r.wait_ai("8302", AiState::Done).await;
    assert_eq!(it.name, "Sample Saga 第03巻 (2).zip");
}

#[tokio::test]
async fn split_archive_is_read_once_and_every_part_keeps_its_suffix() {
    let r = rig().await;
    r.env
        .mock
        .state
        .chunk_delay_ms
        .store(15, std::sync::atomic::Ordering::SeqCst);
    r.env
        .mock
        .state
        .add_file("8401", "scan.part1.rar", payload(3000, 1));
    r.env
        .mock
        .state
        .add_file("8402", "scan.part2.rar", payload(150_000, 2));
    r.env
        .add(
            vec![
                r.env.link("8401", "scan.part1.rar", Some(3000)),
                r.env.link("8402", "scan.part2.rar", Some(150_000)),
            ],
            true,
        )
        .await;
    r.wait_ai("8401", AiState::Done).await;
    r.wait_ai("8402", AiState::Done).await;
    assert_eq!(
        files_under(&r.env.dest()),
        vec![
            "Sample Saga 第03巻.part1.rar",
            "Sample Saga 第03巻.part2.rar"
        ]
    );
    let calls = r.fake.calls();
    assert_eq!(calls.len(), 1, "one book, one cover: {calls:?}");
    assert_eq!(calls[0].volumes, vec!["scan.part1.rar", "scan.part2.rar"]);
    assert_eq!(r.ai.count(), 1);
    assert_eq!(
        r.env.item_by_file("8402").name,
        "Sample Saga 第03巻.part2.rar"
    );
}

// ------------------------------------------------------------ failures

#[tokio::test]
async fn low_confidence_fails_then_retry_and_resolve() {
    let r = rig().await;
    r.ai.set_book(json!({"title": "Maybe Title", "volume": "1", "author": "", "publisher": "", "confidence": 0.2}));
    r.add("8501", "unknown.zip").await;
    let it = r.wait_ai("8501", AiState::Failed).await;
    let e = it.ai_error.unwrap();
    assert!(
        e.contains("not sure") && e.contains("Maybe Title") && e.contains("0.20"),
        "{e}"
    );
    assert_eq!(it.name, "unknown.zip");
    assert_eq!(files_under(&r.staging()), vec!["unknown.zip"]);
    assert_eq!(r.env.item_by_file("8501").state, ItemState::Completed);
    // retry runs the step again
    r.ai.set_book(json!({"title": "Sure Title", "volume": "7", "author": "", "publisher": "", "confidence": 0.95}));
    r.env.core.ai_retry_items(&[it.id]).unwrap();
    let it = r.wait_ai("8501", AiState::Done).await;
    assert_eq!(it.name, "Sure Title 第07巻.zip");
    assert_eq!(it.ai_error, None);
    assert_eq!(r.ai.count(), 2);
    // retry of a finished item does nothing
    r.env.core.ai_retry_items(&[it.id]).unwrap();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(r.ai.count(), 2);

    // resolve by hand: no provider request at all
    r.ai.set_book(
        json!({"title": "", "volume": "", "author": "", "publisher": "", "confidence": 0.9}),
    );
    r.add("8502", "empty.zip").await;
    let it = r.wait_ai("8502", AiState::Failed).await;
    assert!(it.ai_error.unwrap().contains("title"));
    let before = r.ai.count();
    let e = r
        .env
        .core
        .ai_resolve_item(
            it.id,
            BookInfo {
                title: "  ".into(),
                volume: "".into(),
                author: "".into(),
                publisher: "".into(),
                confidence: 1.0,
            },
        )
        .await
        .unwrap_err();
    assert!(e.contains("title"), "{e}");
    r.env
        .core
        .ai_resolve_item(
            it.id,
            BookInfo {
                title: "Typed Title".into(),
                volume: "２".into(),
                author: "Me".into(),
                publisher: "".into(),
                confidence: 1.0,
            },
        )
        .await
        .unwrap();
    assert_eq!(r.ai.count(), before);
    let it = r.env.item_by_file("8502");
    assert_eq!(it.ai_state, AiState::Done);
    assert_eq!(it.name, "Typed Title 第02巻.zip");
    assert!(r.env.dest().join("Typed Title 第02巻.zip").exists());
    // a finished item cannot be resolved again
    let e = r
        .env
        .core
        .ai_resolve_item(
            it.id,
            BookInfo {
                title: "X".into(),
                volume: "".into(),
                author: "".into(),
                publisher: "".into(),
                confidence: 1.0,
            },
        )
        .await
        .unwrap_err();
    assert!(e.contains("not waiting"), "{e}");
}

#[tokio::test]
async fn refusal_max_tokens_and_http_errors_fail_readably() {
    let r = rig().await;
    r.ai.push(Scripted::anthropic_refusal("bio"));
    r.add("8601", "a.zip").await;
    let e = r.wait_ai("8601", AiState::Failed).await.ai_error.unwrap();
    assert!(e.contains("declined") && e.contains("bio"), "{e}");
    assert_eq!(r.ai.count(), 1);

    r.ai.push(Scripted::anthropic_max_tokens());
    r.add("8602", "b.zip").await;
    let e = r.wait_ai("8602", AiState::Failed).await.ai_error.unwrap();
    assert!(e.contains("ran out"), "{e}");

    // 401 / 403 / 404 / 400: not retried, the provider's message is shown
    for (n, (status, kind, msg)) in [
        (401, "authentication_error", "invalid x-api-key"),
        (403, "permission_error", "not allowed for this key"),
        (404, "not_found_error", "model: claude-nope"),
        (400, "invalid_request_error", "messages.0: bad shape"),
    ]
    .into_iter()
    .enumerate()
    {
        let before = r.ai.count();
        r.ai.push(Scripted::anthropic_error(status, kind, msg, None));
        let id = format!("87{n:02}");
        r.add(&id, &format!("e{n}.zip")).await;
        let e = r.wait_ai(&id, AiState::Failed).await.ai_error.unwrap();
        assert!(e.contains(msg) && e.contains(&status.to_string()), "{e}");
        assert_eq!(r.ai.count(), before + 1, "{status} must not be retried");
        assert_eq!(r.env.item_by_file(&id).name, format!("e{n}.zip"));
    }
}

#[tokio::test]
async fn rate_limits_are_retried_with_retry_after_up_to_three_tries() {
    let r = rig().await;
    // 429 with retry-after, 529, then success
    r.ai.push(Scripted::anthropic_error(
        429,
        "rate_limit_error",
        "slow down",
        Some("1"),
    ));
    r.ai.push(Scripted::anthropic_error(
        529,
        "overloaded_error",
        "busy",
        None,
    ));
    r.add("8801", "a.zip").await;
    let t = Instant::now();
    r.wait_ai("8801", AiState::Done).await;
    assert_eq!(r.ai.count(), 3);
    // retry-after of 1 s is capped by the test tuning (200 ms)
    assert!(t.elapsed() < Duration::from_secs(5));

    // always 429: exactly three tries, then a readable failure
    for _ in 0..5 {
        r.ai.push(Scripted::anthropic_error(
            429,
            "rate_limit_error",
            "rate limit reached",
            Some("0"),
        ));
    }
    let before = r.ai.count();
    r.add("8802", "b.zip").await;
    let e = r.wait_ai("8802", AiState::Failed).await.ai_error.unwrap();
    assert!(e.contains("rate limit reached") && e.contains("429"), "{e}");
    assert_eq!(r.ai.count() - before, 3);
    // 500 is retried too
    r.ai.state.script.lock().unwrap().clear();
    r.ai.push(Scripted::anthropic_error(500, "api_error", "oops", None));
    r.env
        .core
        .ai_retry_items(&[r.env.item_by_file("8802").id])
        .unwrap();
    r.wait_ai("8802", AiState::Done).await;
}

#[tokio::test]
async fn missing_key_fails_without_a_request_and_other_failures() {
    let r = rig_with(AiProvider::Anthropic, None, None).await;
    r.add("8901", "a.zip").await;
    let e = r.wait_ai("8901", AiState::Failed).await.ai_error.unwrap();
    assert!(e.contains("No Anthropic API key"), "{e}");
    assert_eq!(r.ai.count(), 0);
    // key stored later, retry works
    let status = r.env.core.set_ai_key(AiProvider::Anthropic, KEY).unwrap();
    assert!(status.anthropic && !status.openai_compatible);
    assert_eq!(r.env.core.get_ai_key_status(), status);
    r.env
        .core
        .ai_retry_items(&[r.env.item_by_file("8901").id])
        .unwrap();
    r.wait_ai("8901", AiState::Done).await;
    // removing it: empty key
    let status = r.env.core.set_ai_key(AiProvider::Anthropic, "  ").unwrap();
    assert!(!status.anthropic);
    assert!(r
        .env
        .core
        .set_ai_key(AiProvider::Anthropic, "a\nb")
        .is_err());

    // wrong archive password
    r.keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    r.fake.set("locked.zip", Cover::WrongPassword);
    r.fake
        .set("broken.zip", Cover::Corrupt("bad header".into()));
    let mut s = r.env.core.get_settings();
    s.extract_passwords = vec!["pw-one".into(), "pw-two".into()];
    r.env.core.set_settings(s).unwrap();
    r.add("8902", "locked.zip").await;
    let it = r.wait_ai("8902", AiState::Failed).await;
    assert!(it.ai_error.unwrap().contains("password"));
    let call = r
        .fake
        .calls()
        .into_iter()
        .find(|c| c.volumes == vec!["locked.zip"])
        .unwrap();
    assert_eq!(call.passwords, vec!["pw-one", "pw-two"]);
    r.add("8903", "broken.zip").await;
    let e = r.wait_ai("8903", AiState::Failed).await.ai_error.unwrap();
    assert!(
        e.contains("Cannot read the cover") && e.contains("bad header"),
        "{e}"
    );
    assert!(files_under(&r.staging()).contains(&"broken.zip".to_string()));
}

#[tokio::test]
async fn files_that_are_not_image_archives_are_not_held_back() {
    let r = rig().await;
    // not an archive by name: never staged
    r.add("9001", "notes.pdf").await;
    r.env.wait_state("9001", ItemState::Completed).await;
    let it = r.env.item_by_file("9001");
    assert_eq!(it.ai_state, AiState::None);
    assert!(r.env.dest().join("notes.pdf").exists());
    // an archive without images: goes to the normal destination, state none
    r.fake.set("docs.zip", Cover::NoImage);
    r.add("9002", "docs.zip").await;
    r.env.wait_state("9002", ItemState::Completed).await;
    let t = Instant::now();
    loop {
        let it = r.env.item_by_file("9002");
        if r.env.dest().join("docs.zip").exists() && it.ai_state == AiState::None {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(10), "{it:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        r.ai.count(),
        0,
        "the provider is not asked about a non-image archive"
    );
    assert!(files_under(&r.staging()).is_empty());
    // AI archives are not auto-extracted (the fake would have been called)
    assert_eq!(r.fake.calls().len(), 1);
}

#[tokio::test]
async fn disabled_ai_changes_nothing_for_archives() {
    let r = rig_with(
        AiProvider::Anthropic,
        Some(KEY),
        Some(Box::new(|s| s.ai.enabled = false)),
    )
    .await;
    r.add("9101", "plain.zip").await;
    r.env.wait_state("9101", ItemState::Completed).await;
    assert_eq!(r.env.item_by_file("9101").ai_state, AiState::None);
    assert!(r.env.dest().join("plain.zip").exists());
    assert_eq!(r.ai.count(), 0);
}

// ------------------------------------------------------------- restart

#[tokio::test]
async fn an_unfinished_ai_step_is_resumed_after_a_restart() {
    let ai = start_ai().await;
    let keys = Arc::new(MemoryKeyStore::new());
    keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    let fake = CoverFake::new();
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    *fake.gate.lock().unwrap() = Some(rx);
    let opts = provider_opts(AiProvider::Anthropic, keys, &ai, fake.clone(), None);
    let mut env = setup(Opts { ..opts }).await;
    env.mock
        .state
        .add_file("9201", "resume.zip", payload(3000, 3));
    env.add(vec![env.link("9201", "resume.zip", Some(3000))], true)
        .await;
    // the step starts and hangs in the cover reader
    let t = Instant::now();
    while fake.calls().is_empty() {
        assert!(t.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(env.item_by_file("9201").ai_state, AiState::Processing);
    // the app is closed and opened again
    let opts2 = provider_opts(
        AiProvider::Anthropic,
        {
            let k = Arc::new(MemoryKeyStore::new());
            k.set(AiProvider::Anthropic, Some(KEY)).unwrap();
            k
        },
        &ai,
        fake.clone(),
        None,
    );
    env.reopen(&Opts {
        tweak: None,
        ..opts2
    })
    .await;
    let it = {
        let t = Instant::now();
        loop {
            let it = env.item_by_file("9201");
            if it.ai_state == AiState::Done {
                break it;
            }
            assert!(t.elapsed() < Duration::from_secs(15), "{it:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    assert_eq!(it.name, "Sample Saga 第03巻.zip");
    assert!(env.dest().join("Sample Saga 第03巻.zip").exists());
    let _ = tx.send(()); // let the abandoned first run end
}

// -------------------------------------------------------------- OpenAI

#[tokio::test]
async fn openai_compatible_request_shape_with_and_without_a_key() {
    let r = rig_with(AiProvider::OpenaiCompatible, None, None).await;
    r.add("9301", "o.zip").await;
    let it = r.wait_ai("9301", AiState::Done).await;
    assert_eq!(it.name, "Sample Saga 第03巻.zip");
    let q = &r.ai.requests()[0];
    assert_eq!(q.path, "/v1/chat/completions");
    assert!(
        !q.headers.contains_key("authorization"),
        "no key stored: no Authorization header"
    );
    assert!(!q.headers.contains_key("x-api-key"));
    let b = &q.body;
    assert_eq!(b["model"], "local-model");
    for k in [
        "temperature",
        "top_p",
        "top_k",
        "max_tokens",
        "max_completion_tokens",
        "stream",
    ] {
        assert!(b.get(k).is_none(), "{k}");
    }
    assert_eq!(b["response_format"]["type"], "json_schema");
    assert_eq!(
        b["response_format"]["json_schema"]["schema"]["additionalProperties"],
        false
    );
    let parts = b["messages"][0]["content"].as_array().unwrap();
    assert!(parts.iter().any(|p| p["type"] == "text"));
    let img = parts.iter().find(|p| p["type"] == "image_url").unwrap();
    assert!(img["image_url"]["url"]
        .as_str()
        .unwrap()
        .starts_with("data:image/jpeg;base64,"));

    // with a key: bearer
    r.env
        .core
        .set_ai_key(AiProvider::OpenaiCompatible, "local-key-xyz")
        .unwrap();
    r.add("9302", "o2.zip").await;
    r.wait_ai("9302", AiState::Done).await;
    let q = &r.ai.requests()[1];
    assert_eq!(q.headers["authorization"], "Bearer local-key-xyz");
}

#[tokio::test]
async fn openai_compatible_falls_back_without_response_format_and_reads_chatty_replies() {
    let r = rig_with(AiProvider::OpenaiCompatible, None, None).await;
    r.ai.state
        .reject_response_format
        .store(true, std::sync::atomic::Ordering::SeqCst);
    r.ai.state
        .chatty_openai
        .store(true, std::sync::atomic::Ordering::SeqCst);
    r.add("9401", "o.zip").await;
    r.wait_ai("9401", AiState::Done).await;
    let reqs = r.ai.requests();
    assert_eq!(
        reqs.len(),
        2,
        "rejected once, retried once without response_format"
    );
    assert!(reqs[0].body.get("response_format").is_some());
    assert!(reqs[1].body.get("response_format").is_none());
    // errors that are not about the format are not retried that way
    r.ai.state
        .reject_response_format
        .store(false, std::sync::atomic::Ordering::SeqCst);
    r.ai.push(Scripted::openai_error(
        401,
        "Incorrect API key provided",
        None,
    ));
    r.add("9402", "o2.zip").await;
    let e = r.wait_ai("9402", AiState::Failed).await.ai_error.unwrap();
    assert!(e.contains("Incorrect API key") && e.contains("401"), "{e}");
    assert_eq!(r.ai.count(), 3);
    // a model name is required
    let mut s = r.env.core.get_settings();
    s.ai.openai_model = "".into();
    assert!(r
        .env
        .core
        .set_settings(s)
        .unwrap_err()
        .contains("model name"));
}

// ------------------------------------------------------------- test_ai

#[tokio::test]
async fn test_ai_sends_one_small_text_request() {
    let r = rig().await;
    r.env.core.test_ai().await.unwrap();
    let reqs = r.ai.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].headers["x-api-key"], KEY);
    assert!(!reqs[0].body.to_string().contains("\"image\""));
    assert!(reqs[0].body["output_config"].get("format").is_none());
    r.ai.push(Scripted::anthropic_error(
        401,
        "authentication_error",
        "invalid x-api-key",
        None,
    ));
    let e = r.env.core.test_ai().await.unwrap_err();
    assert!(e.contains("invalid x-api-key"), "{e}");
    assert!(!e.contains(KEY));
    r.keys.set(AiProvider::Anthropic, None).unwrap();
    assert!(r
        .env
        .core
        .test_ai()
        .await
        .unwrap_err()
        .contains("No Anthropic API key"));
    // the other protocol
    let r = rig_with(AiProvider::OpenaiCompatible, None, None).await;
    r.env.core.test_ai().await.unwrap();
    assert_eq!(r.ai.requests()[0].path, "/v1/chat/completions");
    assert!(r.ai.requests()[0].body.get("response_format").is_none());
    r.ai.push(Scripted::openai_error(
        404,
        "The model `local-model` does not exist",
        None,
    ));
    assert!(r
        .env
        .core
        .test_ai()
        .await
        .unwrap_err()
        .contains("does not exist"));
}

// ---------------------------------------------------------- no leaking

#[tokio::test]
async fn the_api_key_is_nowhere_but_the_key_store_and_the_request() {
    let r = rig().await;
    r.env
        .core
        .set_settings({
            let mut s = r.env.core.get_settings();
            s.api_log = true;
            s
        })
        .unwrap();
    r.ai.push(Scripted::anthropic_error(
        401,
        "authentication_error",
        "invalid x-api-key",
        None,
    ));
    r.add("9501", "k1.zip").await;
    let e1 = r.wait_ai("9501", AiState::Failed).await.ai_error.unwrap();
    r.add("9502", "k2.zip").await;
    r.wait_ai("9502", AiState::Done).await;
    let _ = r.env.core.test_ai().await;
    let snapshot = serde_json::to_string(&r.env.core.list_packages().unwrap()).unwrap();
    let settings = serde_json::to_string(&r.env.core.get_settings()).unwrap();
    let events = format!(
        "{:?}",
        r.env
            .events
            .lock()
            .unwrap()
            .iter()
            .map(|e| (e.name(), e.payload()))
            .collect::<Vec<_>>()
    );
    assert!(
        !e1.contains(KEY)
            && !snapshot.contains(KEY)
            && !settings.contains(KEY)
            && !events.contains(KEY)
    );
    r.env.core.shutdown().await;
    let mut seen_files = 0;
    for dir in [r.env.data_dir(), r.env.dir.path().join("logs")] {
        for f in files_under(&dir) {
            seen_files += 1;
            let bytes = std::fs::read(dir.join(&f)).unwrap();
            let hay = String::from_utf8_lossy(&bytes);
            assert!(!hay.contains(KEY), "the key is in {f}");
            assert!(!hay.contains("TESTKEY"), "the key is in {f}");
        }
    }
    assert!(seen_files >= 1);
}

// -------------------------------------------------- places and cleanup

#[tokio::test]
async fn reveal_and_removal_follow_the_item_to_its_new_folder() {
    let r = rig().await;
    r.add("9601", "scan.zip").await;
    let it = r.wait_ai("9601", AiState::Done).await;
    match r.env.core.reveal_target(it.id).unwrap() {
        RevealTarget::File(p) => assert_eq!(p, r.env.dest().join("Sample Saga 第03巻.zip")),
        other => panic!("{other:?}"),
    }
    r.env.core.remove_items(&[it.id], true).await.unwrap();
    assert!(
        files_under(&r.env.dest()).is_empty(),
        "{:?}",
        files_under(&r.env.dest())
    );

    // an item still waiting in staging: reveal shows the staging folder
    r.ai.push(Scripted::anthropic_error(
        401,
        "authentication_error",
        "nope",
        None,
    ));
    r.add("9602", "waits.zip").await;
    let it = r.wait_ai("9602", AiState::Failed).await;
    match r.env.core.reveal_target(it.id).unwrap() {
        RevealTarget::File(p) => assert_eq!(p, r.staging().join("waits.zip")),
        other => panic!("{other:?}"),
    }
    r.env.core.remove_items(&[it.id], true).await.unwrap();
    assert!(files_under(&r.staging()).is_empty());
}

#[tokio::test]
async fn moves_across_file_systems_copy_verify_and_delete() {
    let r = rig_with(AiProvider::Anthropic, Some(KEY), None).await;
    drop(r);
    let ai = start_ai().await;
    let keys = Arc::new(MemoryKeyStore::new());
    keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    let fake = CoverFake::new();
    let mut o = provider_opts(AiProvider::Anthropic, keys, &ai, fake, None);
    o.tuning = Some(Box::new(|t| t.ai_force_copy = true));
    let env = setup(o).await;
    env.mock
        .state
        .add_file("9701", "cp.zip", payload(50_000, 9));
    env.add(vec![env.link("9701", "cp.zip", Some(50_000))], true)
        .await;
    let t = Instant::now();
    loop {
        if env.item_by_file("9701").ai_state == AiState::Done {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(15));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let data = std::fs::read(env.dest().join("Sample Saga 第03巻.zip")).unwrap();
    assert_eq!(md5_hex(&data), md5_hex(&payload(50_000, 9)));
    assert!(!env.dest().join("_AI未処理/cp.zip").exists());
}

// ---------------------------------------------------------- settings

#[tokio::test]
async fn invalid_settings_are_rejected_whole_with_a_readable_message() {
    let env = setup(Opts::default()).await;
    let base = env.core.get_settings();
    let rule = |conds: Vec<RuleCondition>, dest: &str| FolderRule {
        id: "x".into(),
        name: "Books rule".into(),
        enabled: true,
        conditions: conds,
        dest_dir: dest.into(),
    };
    let regex = |v: &str| RuleCondition {
        field: RuleField::FileName,
        op: RuleOp::Regex,
        value: v.into(),
    };
    let abs = env.dir.path().join("books").to_string_lossy().into_owned();

    let mut s = base.clone();
    s.max_concurrent_downloads = 7;
    s.folder_rules = vec![rule(vec![regex("(oops")], &abs)];
    let e = env.core.set_settings(s).unwrap_err();
    assert!(
        e.contains("Books rule") && e.contains("regular expression"),
        "{e}"
    );
    assert_eq!(env.core.get_settings(), base, "nothing is stored");

    let mut s = base.clone();
    s.folder_rules = vec![rule(vec![], "relative/books")];
    assert!(env.core.set_settings(s).unwrap_err().contains("full path"));
    let mut s = base.clone();
    s.folder_rules = vec![rule(vec![], &format!("{abs}/{{genre}}"))];
    assert!(env.core.set_settings(s).unwrap_err().contains("{genre}"));
    let mut s = base.clone();
    s.ai.staging_dir = "staging".into();
    assert!(env.core.set_settings(s).unwrap_err().contains("full path"));
    let mut s = base.clone();
    s.ai.rename_template = "{title} {nope}".into();
    assert!(env.core.set_settings(s).unwrap_err().contains("{nope}"));
    let mut s = base.clone();
    s.ai.rename_template_no_volume = "  ".into();
    assert!(env.core.set_settings(s).is_err());
    let mut s = base.clone();
    s.ai.enabled = true;
    s.ai.anthropic_model = "".into();
    assert!(env.core.set_settings(s).unwrap_err().contains("model"));
    let mut s = base.clone();
    s.ai.openai_base_url = "ftp://x".into();
    assert!(env.core.set_settings(s).unwrap_err().contains("http"));
    assert_eq!(env.core.get_settings(), base);

    // a good one is normalised and stored
    let mut s = base.clone();
    s.folder_rules = vec![rule(
        vec![regex("第\\d+巻")],
        &format!("{abs}/../books/{{title}}"),
    )];
    s.ai.openai_base_url = " http://localhost:11434/v1/ ".into();
    let saved = env.core.set_settings(s).unwrap();
    assert_eq!(
        saved.folder_rules[0].dest_dir,
        format!("{}/books/{{title}}", env.dir.path().to_string_lossy())
    );
    assert_eq!(saved.ai.openai_base_url, "http://localhost:11434/v1");
    assert_eq!(env.core.get_settings(), saved);
}

#[tokio::test]
async fn defaults_and_migration_of_an_old_database() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    {
        // the schema and settings of the first release
        let c = rusqlite::Connection::open(data.join("mydownloader.sqlite3")).unwrap();
        c.execute_batch(
            "CREATE TABLE packages(id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, dest_dir TEXT NOT NULL,
                created_at INTEGER NOT NULL, password TEXT, extract_state TEXT NOT NULL DEFAULT 'none',
                extract_progress REAL NOT NULL DEFAULT 0, extract_error TEXT);
             CREATE TABLE items(id INTEGER PRIMARY KEY AUTOINCREMENT, package_id INTEGER NOT NULL REFERENCES packages(id) ON DELETE CASCADE,
                file_id TEXT NOT NULL, url TEXT NOT NULL, name TEXT NOT NULL, relative_dir TEXT NOT NULL DEFAULT '',
                size INTEGER NOT NULL DEFAULT 0, downloaded INTEGER NOT NULL DEFAULT 0, state TEXT NOT NULL, error TEXT,
                hash TEXT NOT NULL DEFAULT '', info_done INTEGER NOT NULL DEFAULT 0, final_path TEXT, single_conn INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE segments(item_id INTEGER NOT NULL, idx INTEGER NOT NULL, start INTEGER NOT NULL, end INTEGER NOT NULL, pos INTEGER NOT NULL, PRIMARY KEY(item_id, idx));
             CREATE TABLE kv(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             INSERT INTO packages(name,dest_dir,created_at) VALUES('old','/tmp/old',1);
             INSERT INTO items(package_id,file_id,url,name,state) VALUES(1,'1','u','old.zip','paused');",
        )
        .unwrap();
        c.execute(
            "INSERT INTO kv VALUES('settings', ?1)",
            [json!({"defaultDestDir": "/tmp/olddl", "maxConcurrentDownloads": 2, "language": "en"}).to_string()],
        )
        .unwrap();
    }
    let cfg = CoreConfig::new(
        &data,
        dir.path().join("logs"),
        Arc::new(MemoryCredentialStore::new()),
        dir.path().join("dl"),
    );
    let core = Core::open(cfg).await.unwrap();
    let s = core.get_settings();
    assert_eq!(s.default_dest_dir, "/tmp/olddl");
    assert_eq!(s.max_concurrent_downloads, 2);
    assert!(s.skip_existing && s.package_name_from_page_title && !s.group_by_work_title);
    assert!(s.folder_rules.is_empty());
    assert!(!s.ai.enabled);
    assert_eq!(s.ai.provider, AiProvider::Anthropic);
    assert_eq!(s.ai.anthropic_model, "claude-opus-5-5");
    assert_eq!(s.ai.openai_base_url, "https://api.openai.com/v1");
    assert_eq!(s.ai.rename_template, "{title} 第{volume2}巻");
    assert_eq!(s.ai.rename_template_no_volume, "{title}");
    assert!(
        s.ai.staging_dir.ends_with("_AI未処理"),
        "{}",
        s.ai.staging_dir
    );
    let pk = core.list_packages().unwrap();
    assert_eq!(pk[0].items[0].ai_state, AiState::None);
    assert_eq!(pk[0].items[0].ai_error, None);
    assert!(core.list_watches().unwrap().is_empty());
    assert_eq!(
        core.get_ai_key_status(),
        AiKeyStatus {
            anthropic: false,
            openai_compatible: false
        }
    );
}

#[allow(dead_code)]
fn _unused(_: Value) {}
