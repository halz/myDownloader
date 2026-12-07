mod common;
use base64::Engine as _;
use common::web::*;
use common::*;
use mydownloader_core::extract::*;
use mydownloader_core::*;
use serde_json::json;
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
    gate: Mutex<Vec<std::sync::mpsc::Receiver<()>>>,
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
            gate: Mutex::new(vec![]),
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
        let gate = {
            let mut g = self.gate.lock().unwrap();
            (!g.is_empty()).then(|| g.remove(0))
        };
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
    fake.gate.lock().unwrap().push(rx);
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
// ======================================================================
// The move is a journal: the answer and the final names are kept before
// anything moves; a crash at any step is finished after a restart.
// ======================================================================
use std::sync::atomic::{AtomicBool as Flag, AtomicUsize, Ordering as Ord};

/// What a clean run leaves for a set of `parts` volumes (1 = a plain .zip).
fn expected_names(parts: usize) -> Vec<String> {
    if parts == 1 {
        vec!["Sample Saga 第03巻.zip".into()]
    } else {
        (1..=parts)
            .map(|i| format!("Sample Saga 第03巻.part{i}.rar"))
            .collect()
    }
}

fn source_names(parts: usize) -> Vec<String> {
    if parts == 1 {
        vec!["scan_0017.zip".into()]
    } else {
        (1..=parts)
            .map(|i| format!("scan_0017.part{i}.rar"))
            .collect()
    }
}

/// The content of volume `i` (1-based), different for every volume.
fn content(i: usize) -> Vec<u8> {
    payload(3000, 10 + i as u8)
}

fn contents_of(env: &Env, parts: usize) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = expected_names(parts)
        .into_iter()
        .map(|n| {
            let d = std::fs::read(env.dest().join(&n)).unwrap_or_default();
            (n, d)
        })
        .collect();
    v.sort();
    v
}

async fn journal_env(
    ai: &MockAi,
    fake: &Arc<CoverFake>,
    fault: Option<Fault>,
    force_copy: bool,
) -> Env {
    let keys = Arc::new(MemoryKeyStore::new());
    keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    let mut o = provider_opts(AiProvider::Anthropic, keys, ai, fake.clone(), None);
    o.tuning = Some(Box::new(move |t| {
        t.ai_force_copy = force_copy;
        t.ai_fault = fault.clone();
    }));
    setup(o).await
}

async fn add_set(env: &Env, parts: usize) {
    let names = source_names(parts);
    let mut links = vec![];
    for (i, n) in names.iter().enumerate() {
        let id = format!("96{}{}", parts, i);
        env.mock.state.add_file(&id, n, content(i + 1));
        links.push(env.link(&id, n, Some(3000)));
    }
    env.add(links, true).await;
}

async fn wait_all(env: &Env, what: &str, f: impl Fn(&DownloadItem) -> bool) {
    let t = Instant::now();
    loop {
        let items = env.items();
        if !items.is_empty() && items.iter().all(&f) {
            return;
        }
        if t.elapsed() > Duration::from_secs(20) {
            panic!("timeout waiting for {what}: {items:#?}");
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

/// Runs one set through the AI step, "killing the process" at the `n`-th
/// step of the move (every file system step and every record change is
/// numbered), restarts, and checks everything. Returns false once `n` is
/// past the last step (the run finished without a crash).
async fn crash_run(n: usize, parts: usize, force_copy: bool) -> bool {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let counter = Arc::new(AtomicUsize::new(0));
    let crashed = Arc::new(Flag::new(false));
    let (c2, k2) = (counter.clone(), crashed.clone());
    // three chunks per volume: a copy can be cut in the middle
    let fault = Fault::new(1000, move |p| {
        // (the delay hooks are not steps of the move)
        if p == "ai_run_item_read" || p == "rename_planned" {
            return false;
        }
        if c2.fetch_add(1, Ord::SeqCst) == n {
            k2.store(true, Ord::SeqCst);
            true
        } else {
            false
        }
    });
    let mut env = journal_env(&ai, &fake, Some(fault), force_copy).await;
    add_set(&env, parts).await;
    let t = Instant::now();
    loop {
        if crashed.load(Ord::SeqCst) {
            break;
        }
        let items = env.items();
        if items.len() == parts && items.iter().all(|i| i.ai_state == AiState::Done) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "stuck at step {n}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let did_crash = crashed.load(Ord::SeqCst);
    if did_crash {
        // what the disk and the records look like the moment the process died
        let mid = files_under(&env.dest());
        assert!(
            !mid.iter().any(|f| {
                // never a partial file under a final name
                f.starts_with("Sample Saga 第03巻")
                    && std::fs::metadata(env.dest().join(f))
                        .map(|m| m.len())
                        .unwrap_or(0)
                        != 3000
            }),
            "step {n}: a partial file carries a final name: {mid:?}"
        );
        let o = {
            let keys = Arc::new(MemoryKeyStore::new());
            keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
            provider_opts(AiProvider::Anthropic, keys, &ai, fake.clone(), None)
        };
        env.reopen(&Opts {
            tweak: None,
            tuning: Some(Box::new(move |t| t.ai_force_copy = force_copy)),
            ..o
        })
        .await;
    }
    wait_all(
        &env,
        &format!("every part done after a crash at step {n}"),
        |i| i.ai_state == AiState::Done,
    )
    .await;
    // names, contents, states
    let got = files_under(&env.dest());
    assert_eq!(got, expected_names(parts), "step {n}: files");
    let want: Vec<(String, Vec<u8>)> = {
        let mut w: Vec<(String, Vec<u8>)> = expected_names(parts)
            .into_iter()
            .enumerate()
            .map(|(i, name)| (name, content(i + 1)))
            .collect();
        w.sort();
        w
    };
    assert_eq!(contents_of(&env, parts), want, "step {n}: contents");
    // every record points at the file that is there
    for it in env.items() {
        assert_eq!(it.ai_error, None, "step {n}");
        let id = it.id;
        match env.core.reveal_target(id).unwrap() {
            RevealTarget::File(p) => {
                assert!(p.starts_with(env.dest()) && !p.starts_with(env.dest().join("_AI未処理")));
                assert_eq!(
                    p.file_name().unwrap().to_string_lossy(),
                    it.name,
                    "step {n}"
                );
            }
            other => panic!("step {n}: {it:?} is not at a file: {other:?}"),
        }
    }
    // the staging folder is empty, no temporary file is left anywhere
    assert!(
        files_under(&env.dest().join("_AI未処理")).is_empty(),
        "step {n}: staging not empty"
    );
    // one cover read and one AI request for the whole book, however often it died
    assert_eq!(ai.count(), 1, "step {n}: AI requests");
    assert_eq!(fake.calls().len(), 1, "step {n}: cover reads");
    // and it is stable: nothing more happens
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(files_under(&env.dest()), expected_names(parts));
    env.core.shutdown().await;
    did_crash
}

async fn crash_matrix(parts: usize, force_copy: bool, at_least: usize) {
    let mut n = 0;
    loop {
        if !crash_run(n, parts, force_copy).await {
            break;
        }
        n += 1;
        assert!(n < 400, "never ran to the end");
    }
    assert!(
        n >= at_least,
        "only {n} crash points for {parts} part(s), force_copy={force_copy}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_at_any_step_of_a_split_set_move_is_finished_after_a_restart() {
    // decided + planned + per volume: start, 3 chunks, copied, verified,
    // linked, tmp removed, source removed, record = 11 steps
    crash_matrix(3, true, 30).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_at_any_step_of_a_single_file_copy_leaves_no_partial_file() {
    crash_matrix(1, true, 10).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_crash_at_any_step_of_a_same_file_system_move_is_finished_too() {
    crash_matrix(3, false, 8).await;
    crash_matrix(1, false, 4).await;
}

/// The names stay what they were chosen to be, also when the destination
/// already holds a book of that name: the counter is part of the plan.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_collision_counter_is_chosen_once_and_survives_a_crash() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let counter = Arc::new(AtomicUsize::new(0));
    let crashed = Arc::new(Flag::new(false));
    let (c2, k2) = (counter.clone(), crashed.clone());
    // die right after the plan, before the first volume moves
    let fault = Fault::new(1000, move |p| {
        if p == "planned" {
            k2.store(true, Ord::SeqCst);
            c2.fetch_add(1, Ord::SeqCst);
            return true;
        }
        false
    });
    let mut env = journal_env(&ai, &fake, Some(fault), true).await;
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(env.dest().join("Sample Saga 第03巻.part1.rar"), b"MINE").unwrap();
    add_set(&env, 2).await;
    let t = Instant::now();
    while !crashed.load(Ord::SeqCst) {
        assert!(t.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // the destination changes while the app is down: another file takes the
    // name the plan would have had without the counter, and the old one goes
    std::fs::remove_file(env.dest().join("Sample Saga 第03巻.part1.rar")).unwrap();
    let keys = Arc::new(MemoryKeyStore::new());
    keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    let o = provider_opts(AiProvider::Anthropic, keys, &ai, fake.clone(), None);
    env.reopen(&Opts {
        tweak: None,
        tuning: Some(Box::new(|t| t.ai_force_copy = true)),
        ..o
    })
    .await;
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    // still " (1)": the name was decided before the restart
    assert_eq!(
        files_under(&env.dest()),
        vec![
            "Sample Saga 第03巻 (1).part1.rar",
            "Sample Saga 第03巻 (1).part2.rar"
        ]
    );
    assert_eq!(ai.count(), 1);
}

/// A part that cannot be moved fails alone; what was moved stays done, and
/// the retry finishes the rest under the same name without asking again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_part_never_marks_the_moved_ones_failed_and_a_retry_asks_nothing() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let dest: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let d2 = dest.clone();
    let once = Arc::new(Flag::new(false));
    // after the plan: something else takes the name of part 2
    let fault = Fault::new(1000, move |p| {
        if p == "planned" && !once.swap(true, Ord::SeqCst) {
            if let Some(d) = d2.lock().unwrap().as_ref() {
                let _ = std::fs::write(d.join("Sample Saga 第03巻.part2.rar"), b"SOMEONE ELSE");
            }
        }
        false
    });
    let env = journal_env(&ai, &fake, Some(fault), true).await;
    *dest.lock().unwrap() = Some(env.dest());
    std::fs::create_dir_all(env.dest()).unwrap();
    add_set(&env, 3).await;
    let t = Instant::now();
    loop {
        let items = env.items();
        if items.len() == 3 && items.iter().any(|i| i.ai_state == AiState::Failed) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "{items:#?}");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let by = |n: &str| {
        env.items()
            .into_iter()
            .find(|i| i.name.ends_with(n) || i.name == format!("scan_0017{n}"))
            .unwrap()
    };
    let p1 = by(".part1.rar");
    let p2 = by(".part2.rar");
    let p3 = by(".part3.rar");
    // part 1 was moved before part 2 stopped it
    assert_eq!(p1.ai_state, AiState::Done, "{p1:?}");
    assert_eq!(p1.name, "Sample Saga 第03巻.part1.rar");
    assert_eq!(p2.ai_state, AiState::Failed, "{p2:?}");
    assert_eq!(p3.ai_state, AiState::Failed, "{p3:?}");
    let msg = p2.ai_error.unwrap();
    assert!(msg.contains("already exists"), "{msg}");
    // it names the file in the way and says what to do
    assert!(msg.contains("Sample Saga 第03巻.part2.rar"), "{msg}");
    assert!(msg.contains("Retry"), "{msg}");
    assert_eq!(
        std::fs::read(env.dest().join("Sample Saga 第03巻.part2.rar")).unwrap(),
        b"SOMEONE ELSE"
    );
    // the other file goes away, the user retries the failed parts
    std::fs::remove_file(env.dest().join("Sample Saga 第03巻.part2.rar")).unwrap();
    env.core.ai_retry_items(&[p2.id, p3.id]).unwrap();
    wait_all(&env, "all done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(files_under(&env.dest()), expected_names(3));
    assert_eq!(ai.count(), 1, "the retry must not ask again");
    assert_eq!(fake.calls().len(), 1);
    // no second rename: no " (1)" anywhere
    assert!(!files_under(&env.dest()).iter().any(|f| f.contains("(1)")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_move_that_fails_keeps_the_answer_for_the_retry() {
    // the destination folder cannot be written: a file is in its way
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let env = journal_env(&ai, &fake, None, true).await;
    let blocker = env.dest().join("blocked");
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(&blocker, b"x").unwrap();
    // a folder rule sends the book into the blocked path
    let mut s = env.core.get_settings();
    s.folder_rules.push(FolderRule {
        id: "r".into(),
        name: "books".into(),
        enabled: true,
        conditions: vec![RuleCondition {
            field: RuleField::WorkTitle,
            op: RuleOp::Contains,
            value: "Sample Saga".into(),
        }],
        dest_dir: blocker.join("inner").to_string_lossy().into_owned(),
    });
    env.core.set_settings(s).unwrap();
    add_set(&env, 1).await;
    wait_all(&env, "failed", |i| i.ai_state == AiState::Failed).await;
    assert_eq!(ai.count(), 1);
    // the NAS comes back
    std::fs::remove_file(&blocker).unwrap();
    let id = env.items()[0].id;
    env.core.ai_retry_items(&[id]).unwrap();
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(ai.count(), 1, "the retry must not pay for the cover again");
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(
        std::fs::read(blocker.join("inner/Sample Saga 第03巻.zip")).unwrap(),
        content(1)
    );
}

// ------------------------------------------------- sets: orphans, packages

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lone_later_volume_waits_for_its_first_one_and_is_never_moved_as_a_plain_file() {
    let r = rig().await;
    r.env
        .mock
        .state
        .add_file("9701", "book.part2.rar", payload(3000, 2));
    r.env
        .add(vec![r.env.link("9701", "book.part2.rar", Some(3000))], true)
        .await;
    r.env.wait_state("9701", ItemState::Completed).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let it = r.env.item_by_file("9701");
    assert_eq!(it.ai_state, AiState::Pending, "{it:?}");
    assert!(it.ai_error.unwrap().contains("first part"));
    assert!(r.staging().join("book.part2.rar").exists());
    assert_eq!(files_under(&r.env.dest()), vec!["_AI未処理/book.part2.rar"]);
    assert_eq!(r.ai.count(), 0);
    // the first volume arrives (a different package): one set, one request
    r.env
        .mock
        .state
        .add_file("9702", "book.part1.rar", payload(3000, 1));
    r.env
        .core
        .add_package(
            "other".into(),
            r.env.dest_str(),
            None,
            vec![r.env.link("9702", "book.part1.rar", Some(3000))],
            true,
            false,
        )
        .await
        .unwrap();
    r.wait_ai("9702", AiState::Done).await;
    r.wait_ai("9701", AiState::Done).await;
    assert_eq!(
        files_under(&r.env.dest()),
        vec![
            "Sample Saga 第03巻.part1.rar",
            "Sample Saga 第03巻.part2.rar"
        ]
    );
    assert_eq!(r.ai.count(), 1);
    assert_eq!(
        r.fake.calls()[0].volumes,
        vec!["book.part1.rar", "book.part2.rar"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parts_that_arrive_in_two_packages_are_one_set() {
    let r = rig().await;
    for (id, n, seed) in [
        ("9801", "pair.part1.rar", 1u8),
        ("9802", "pair.part2.rar", 2),
    ] {
        r.env.mock.state.add_file(id, n, payload(3000, seed));
        r.env
            .core
            .add_package(
                format!("pkg {id}"),
                r.env.dest_str(),
                None,
                vec![r.env.link(id, n, Some(3000))],
                true,
                false,
            )
            .await
            .unwrap();
    }
    r.wait_ai("9801", AiState::Done).await;
    r.wait_ai("9802", AiState::Done).await;
    assert_eq!(r.ai.count(), 1);
    assert_eq!(
        files_under(&r.env.dest()),
        vec![
            "Sample Saga 第03巻.part1.rar",
            "Sample Saga 第03巻.part2.rar"
        ]
    );
}

// ------------------------------------------------ AI off, auto-extract, clear

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_ai_off_releases_pending_files_and_leaves_failed_ones() {
    let r = rig().await;
    // a failed one (the AI cannot read it)
    r.fake.set("bad.zip", Cover::Corrupt("broken".into()));
    r.add("9901", "bad.zip").await;
    r.wait_ai("9901", AiState::Failed).await;
    // a pending one: part 1 of a set whose part 2 is paused
    r.env
        .mock
        .state
        .add_file("9902", "wait.part1.rar", payload(3000, 1));
    r.env
        .mock
        .state
        .add_file("9903", "wait.part2.rar", payload(3000, 2));
    let pid = r
        .env
        .add(
            vec![
                r.env.link("9902", "wait.part1.rar", Some(3000)),
                r.env.link("9903", "wait.part2.rar", Some(3000)),
            ],
            false,
        )
        .await;
    let _ = pid;
    let p1 = r.env.item_by_file("9902").id;
    r.env.core.start_items(&[p1]).unwrap();
    r.env.wait_state("9902", ItemState::Completed).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(r.env.item_by_file("9902").ai_state, AiState::Pending);
    // the user turns AI off
    let mut s = r.env.core.get_settings();
    s.ai.enabled = false;
    r.env.core.set_settings(s).unwrap();
    r.wait_ai("9902", AiState::None).await;
    assert!(r.env.dest().join("wait.part1.rar").exists());
    assert!(!r.staging().join("wait.part1.rar").exists());
    // the paused part 2 downloads straight to its normal place
    let p2 = r.env.item_by_file("9903").id;
    r.env.core.start_items(&[p2]).unwrap();
    r.env.wait_state("9903", ItemState::Completed).await;
    assert_eq!(r.env.item_by_file("9903").ai_state, AiState::None);
    assert!(r.env.dest().join("wait.part2.rar").exists());
    // the failed one stays for manual handling
    let bad = r.env.item_by_file("9901");
    assert_eq!(bad.ai_state, AiState::Failed);
    assert!(r.staging().join("bad.zip").exists());
    assert_eq!(r.ai.count(), 0, "nothing was asked");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clear_completed_keeps_packages_with_a_file_in_the_ai_step() {
    let r = rig_with(AiProvider::Anthropic, None, None).await;
    // no key: the AI step fails and the file stays in staging
    r.add("9001", "Sample Saga 第7巻.zip").await;
    r.wait_ai("9001", AiState::Failed).await;
    // a normal finished package next to it
    r.env
        .mock
        .state
        .add_file("9002", "notes.pdf", payload(2000, 3));
    r.env
        .add(vec![r.env.link("9002", "notes.pdf", Some(2000))], true)
        .await;
    r.env.wait_state("9002", ItemState::Completed).await;
    r.env.core.clear_completed().unwrap();
    let pk = r.env.core.list_packages().unwrap();
    assert_eq!(pk.len(), 1, "{pk:?}");
    assert_eq!(pk[0].items[0].file_id, "9001");
    assert!(r.staging().join("Sample Saga 第7巻.zip").exists());
    // fix the key, retry: the package leaves with the next clear
    r.keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    r.env
        .core
        .ai_retry_items(&[r.env.item_by_file("9001").id])
        .unwrap();
    r.wait_ai("9001", AiState::Done).await;
    r.env.core.clear_completed().unwrap();
    assert!(r.env.core.list_packages().unwrap().is_empty());
}

fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (n, d) in entries {
        w.start_file(*n, zip::write::SimpleFileOptions::default())
            .unwrap();
        w.write_all(d).unwrap();
    }
    w.finish().unwrap().into_inner()
}

/// With AI on and auto-extract on, a normal archive is still extracted, and
/// a `.cbz` reaches the AI (and is not extracted: it is a book).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auto_extract_still_runs_with_ai_on_and_cbz_reaches_the_ai() {
    let ai = start_ai().await;
    let keys = Arc::new(MemoryKeyStore::new());
    keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    let o = Opts {
        extractor: None,
        ai: Some((
            keys,
            AiEndpoints {
                anthropic_base: Some(ai.root.clone()),
                openai_base: None,
            },
        )),
        tweak: Some(Box::new(|s| {
            s.ai.enabled = true;
            s.auto_extract = true;
        })),
        ..Default::default()
    };
    let env = setup(o).await;
    // tools.zip holds no image: the AI step releases it, then it is extracted
    let z = zip_bytes(&[("readme.txt", b"hello"), ("data/manual.pdf", b"%PDF-1.4 x")]);
    env.mock.state.add_file("7001", "tools.zip", z.clone());
    env.add(
        vec![env.link("7001", "tools.zip", Some(z.len() as u64))],
        true,
    )
    .await;
    let t = Instant::now();
    loop {
        if env.dest().join("tools/readme.txt").exists()
            && env.dest().join("tools/data/manual.pdf").exists()
        {
            break;
        }
        assert!(
            t.elapsed() < Duration::from_secs(15),
            "not extracted: {:?}",
            files_under(&env.dest())
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let it = env.item_by_file("7001");
    assert_eq!(it.ai_state, AiState::None);
    assert_eq!(ai.count(), 0, "no image, no request");
    // a .cbz with a page image: read, renamed, not extracted
    let c = zip_bytes(&[("001.png", &png(300, 400))]);
    env.mock.state.add_file("7002", "scan_0042.cbz", c.clone());
    env.add(
        vec![env.link("7002", "scan_0042.cbz", Some(c.len() as u64))],
        true,
    )
    .await;
    let t = Instant::now();
    while env.item_by_file("7002").ai_state != AiState::Done {
        assert!(t.elapsed() < Duration::from_secs(15));
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(ai.count(), 1);
    assert!(env.dest().join("Sample Saga 第03巻.cbz").exists());
    assert!(!env.dest().join("001.png").exists());
    // each archive was extracted at most once (no "(1)" duplicates)
    let files = files_under(&env.dest());
    assert!(!files.iter().any(|f| f.contains("(1)")), "{files:?}");
}

// ----------------------------------------------- Tauri's synchronous commands

/// Synchronous commands run on a thread with no Tokio runtime. Every one of
/// them (and the AI retry above all) must work from there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn synchronous_commands_work_without_a_runtime_on_the_calling_thread() {
    let r = rig_with(AiProvider::Anthropic, None, None).await;
    r.add("9301", "Sample Saga 第7巻.zip").await;
    r.wait_ai("9301", AiState::Failed).await;
    r.keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    let core = r.env.core.clone();
    let id = r.env.item_by_file("9301").id;
    let h = std::thread::spawn(move || {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // the whole synchronous surface of the shell
            core.ai_retry_items(&[id]).unwrap();
            let _ = core.get_account();
            let _ = core.list_watches();
            let _ = core.list_packages();
            let _ = core.get_ai_key_status();
            let _ = core.set_ai_key(AiProvider::OpenaiCompatible, "k");
            let _ = core.set_ai_key(AiProvider::OpenaiCompatible, "");
            let _ = core.start_items(&[id]);
            let _ = core.retry_items(&[id]);
            let _ = core.start_all();
            let _ = core.clear_completed();
            let _ = core.get_api_status();
            let _ = core.resume_api();
            let s = core.get_settings();
            let _ = core.set_settings(s);
            // (switching AI off is covered on its own: it releases pending
            // files by design, which would race with the retry here)
            core.logout();
            let _ = core.log_dir();
            let _ = core.reveal_target(id);
            let _ = core.package_dir(1);
            core.emit(CoreEvent::WatchesChanged);
        }))
    });
    let res = h.join().unwrap();
    assert!(
        res.is_ok(),
        "a synchronous command panicked outside the runtime"
    );
    // and the retry really ran
    r.wait_ai("9301", AiState::Done).await;
    assert_eq!(r.ai.count(), 1);
}

// ------------------------------------------------------------- secrets

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_key_is_not_sent_to_another_service_address() {
    let r = rig_with(AiProvider::OpenaiCompatible, None, None).await;
    let set_base = |base: &str| {
        let mut s = r.env.core.get_settings();
        s.ai.provider = AiProvider::OpenaiCompatible;
        s.ai.openai_base_url = base.to_string();
        s.ai.openai_model = "m".into();
        r.env.core.set_settings(s).unwrap();
    };
    // the key is saved for the address in the settings
    set_base("http://10.255.255.1:9/v1");
    r.env
        .core
        .set_ai_key(AiProvider::OpenaiCompatible, "key-for-the-first-service")
        .unwrap();
    // the address is changed to another host: the key must not follow
    set_base("http://10.255.255.2:9/v1");
    let t = Instant::now();
    let e = r.env.core.test_ai().await.unwrap_err();
    assert!(
        t.elapsed() < Duration::from_secs(3),
        "must not even try to connect"
    );
    assert!(
        e.contains("10.255.255.1")
            && e.contains("10.255.255.2")
            && e.contains("save the API key again"),
        "{e}"
    );
    assert!(!e.contains("key-for-the-first-service"));
    // an item fails the same readable way and nothing was sent
    r.add("9501", "Sample Saga 第7巻.zip").await;
    let it = r.wait_ai("9501", AiState::Failed).await;
    assert!(it.ai_error.unwrap().contains("save the API key again"));
    assert_eq!(r.ai.count(), 0);
    // saving the key again binds it to the new address; and removing it
    // forgets the address
    r.env
        .core
        .set_ai_key(AiProvider::OpenaiCompatible, "key-for-the-second")
        .unwrap();
    set_base("http://10.255.255.1:9/v1");
    let e = r.env.core.test_ai().await.unwrap_err();
    assert!(e.contains("10.255.255.2"), "{e}");
    // this computer always works, whatever the key was saved for
    set_base(&r.ai.openai_base());
    r.env.core.test_ai().await.unwrap();
    let reqs = r.ai.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(
        reqs[0].headers.get("authorization").map(String::as_str),
        Some("Bearer key-for-the-second")
    );
}

#[tokio::test]
async fn plain_http_is_refused_for_public_hosts_when_the_settings_are_saved() {
    let r = rig().await;
    let try_base = |base: &str| {
        let mut s = r.env.core.get_settings();
        s.ai.openai_base_url = base.to_string();
        r.env.core.set_settings(s)
    };
    let e = try_base("http://api.example.com/v1").unwrap_err();
    assert!(e.contains("https://") && e.contains("unencrypted"), "{e}");
    assert!(try_base("http://8.8.8.8/v1").is_err());
    for ok in [
        "https://api.example.com/v1",
        "http://localhost:11434/v1",
        "http://192.168.1.20:11434/v1",
        "http://my-nas:8080/v1",
    ] {
        try_base(ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    // nothing of the refused change was kept
    assert_eq!(
        r.env.core.get_settings().ai.openai_base_url,
        "http://my-nas:8080/v1"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_key_never_appears_in_stored_or_shown_error_text() {
    let r = rig().await;
    // a service that echoes the key back in its complaint
    r.ai.push(Scripted::anthropic_error(
        401,
        "authentication_error",
        &format!("invalid x-api-key: {KEY} (also Bearer abcdefgh12345)"),
        None,
    ));
    r.add("9601", "a.zip").await;
    let it = r.wait_ai("9601", AiState::Failed).await;
    let e = it.ai_error.unwrap();
    assert!(e.contains("401"), "{e}");
    assert!(
        !e.contains("TESTKEY") && !e.contains("abcdefgh12345"),
        "{e}"
    );
    // and in what test_ai returns
    r.ai.push(Scripted::anthropic_error(
        401,
        "authentication_error",
        &format!("bad key {KEY}"),
        None,
    ));
    let e = r.env.core.test_ai().await.unwrap_err();
    assert!(!e.contains("TESTKEY"), "{e}");
    // nor in the database
    let db = rusqlite::Connection::open(r.env.data_dir().join("mydownloader.sqlite3")).unwrap();
    let found: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM items WHERE ai_error LIKE '%TESTKEY%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(found, 0);
}

// ------------------------------------------------- follow-ups of the review

/// "Already extracted" is remembered for the file that was extracted, not for
/// its path for the rest of the session: remove the package with its files,
/// add the same link again, and the new file is extracted too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_archive_downloaded_again_in_one_session_is_extracted_again() {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| s.auto_extract = true)),
        ..Default::default()
    })
    .await;
    let z = zip_bytes(&[("readme.txt", b"hello")]);
    env.mock.state.add_file("7101", "tools.zip", z.clone());
    for round in 1..=3 {
        let pid = env
            .add(
                vec![env.link("7101", "tools.zip", Some(z.len() as u64))],
                true,
            )
            .await;
        let t = Instant::now();
        loop {
            let p = env
                .core
                .list_packages()
                .unwrap()
                .into_iter()
                .find(|p| p.id == pid)
                .unwrap();
            if p.extract_state == ExtractState::Done && env.dest().join("tools/readme.txt").exists()
            {
                break;
            }
            assert!(
                t.elapsed() < Duration::from_secs(15),
                "round {round}: not extracted: {:?} {:?}",
                p.extract_state,
                files_under(&env.dest())
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        // the user removes the package with its files and the folder
        env.core.remove_packages(&[pid], true).await.unwrap();
        let _ = std::fs::remove_dir_all(env.dest().join("tools"));
    }
}

/// Runs a single staged archive up to the point where the move is planned
/// and "kills the process" there. Returns the env (not yet restarted), the
/// planned target and the staged file.
async fn planned_then_dead(ai: &MockAi, fake: &Arc<CoverFake>) -> (Env, PathBuf, PathBuf) {
    let died = Arc::new(Flag::new(false));
    let d2 = died.clone();
    let fault = Fault::new(1000, move |p| p == "planned" && !d2.swap(true, Ord::SeqCst));
    let env = journal_env(ai, fake, Some(fault), true).await;
    add_set(&env, 1).await;
    let t = Instant::now();
    while !died.load(Ord::SeqCst) {
        assert!(t.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    let staged = env.dest().join("_AI未処理").join("scan_0017.zip");
    assert!(staged.exists(), "{:?}", files_under(&env.dest()));
    let target = env.dest().join("Sample Saga 第03巻.zip");
    (env, target, staged)
}

async fn restart_plain(env: &mut Env, ai: &MockAi, fake: &Arc<CoverFake>) {
    let keys = Arc::new(MemoryKeyStore::new());
    keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
    let o = provider_opts(AiProvider::Anthropic, keys, ai, fake.clone(), None);
    env.reopen(&Opts {
        tweak: None,
        tuning: Some(Box::new(|t| t.ai_force_copy = true)),
        ..o
    })
    .await;
}

/// The staged file is gone and something else has the planned name: it is not
/// the book, so it is neither recorded as the book nor ever deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_foreign_file_at_the_planned_name_is_never_adopted_or_deleted() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let (mut env, target, staged) = planned_then_dead(&ai, &fake).await;
    // while the app is closed
    std::fs::remove_file(&staged).unwrap();
    std::fs::write(&target, b"the user's own, different file").unwrap();
    restart_plain(&mut env, &ai, &fake).await;
    wait_all(&env, "failed", |i| i.ai_state == AiState::Failed).await;
    let it = &env.items()[0];
    let msg = it.ai_error.clone().unwrap();
    assert!(msg.contains("Sample Saga 第03巻.zip"), "{msg}");
    assert!(msg.contains("not the book"), "{msg}");
    assert_ne!(it.name, "Sample Saga 第03巻.zip", "not recorded as moved");
    // removing the package with its files must not touch the foreign file
    let pids: Vec<i64> = env
        .core
        .list_packages()
        .unwrap()
        .iter()
        .map(|p| p.id)
        .collect();
    env.core.remove_packages(&pids, true).await.unwrap();
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"the user's own, different file"
    );
    assert_eq!(ai.count(), 1);
}

/// The same file at the planned name (checked by size and MD5 against what
/// was staged) is the book: the move is recorded, nothing is copied again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_staged_book_found_at_its_planned_name_is_adopted() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let (mut env, target, staged) = planned_then_dead(&ai, &fake).await;
    std::fs::rename(&staged, &target).unwrap();
    restart_plain(&mut env, &ai, &fake).await;
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(std::fs::read(&target).unwrap(), content(1));
    assert_eq!(env.items()[0].name, "Sample Saga 第03巻.zip");
    assert_eq!(ai.count(), 1);
}

/// The original is gone, only the verified temporary copy is left (the
/// directory entry of the new name did not survive the power cut): the copy is
/// given its name, not deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_temp_copy_whose_original_is_gone_is_finished_not_deleted() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let (mut env, target, staged) = planned_then_dead(&ai, &fake).await;
    let tmp = env.dest().join(".Sample Saga 第03巻.zip.aitmp");
    std::fs::copy(&staged, &tmp).unwrap();
    std::fs::remove_file(&staged).unwrap();
    restart_plain(&mut env, &ai, &fake).await;
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(std::fs::read(&target).unwrap(), content(1));
    assert!(!tmp.exists());
    assert_eq!(files_under(&env.dest()), vec!["Sample Saga 第03巻.zip"]);
    assert_eq!(ai.count(), 1);
}

/// A temporary copy that cannot be checked against the original (which is
/// gone) is kept, and the item says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_temp_copy_that_does_not_match_is_kept_and_reported() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let (mut env, target, staged) = planned_then_dead(&ai, &fake).await;
    let tmp = env.dest().join(".Sample Saga 第03巻.zip.aitmp");
    std::fs::write(&tmp, b"half a book").unwrap();
    std::fs::remove_file(&staged).unwrap();
    restart_plain(&mut env, &ai, &fake).await;
    wait_all(&env, "failed", |i| i.ai_state == AiState::Failed).await;
    assert_eq!(std::fs::read(&tmp).unwrap(), b"half a book");
    assert!(!target.exists());
    let msg = env.items()[0].ai_error.clone().unwrap();
    assert!(msg.contains(".Sample Saga 第03巻.zip.aitmp"), "{msg}");
    // and it is still there after another start
    restart_plain(&mut env, &ai, &fake).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(tmp.exists());
}

/// A temporary copy beside an intact original is litter and goes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_temp_copy_beside_an_intact_original_is_removed_at_start() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let (mut env, _target, staged) = planned_then_dead(&ai, &fake).await;
    let tmp = env.dest().join(".Sample Saga 第03巻.zip.aitmp");
    std::fs::write(&tmp, b"half a book").unwrap();
    restart_plain(&mut env, &ai, &fake).await;
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert!(!tmp.exists());
    assert!(!staged.exists());
    assert_eq!(files_under(&env.dest()), vec!["Sample Saga 第03巻.zip"]);
}

/// Retry plans again while no part has moved: a changed folder rule is
/// followed, and the AI's answer is kept (nothing is asked twice).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retry_plans_again_when_nothing_moved_yet() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let env = journal_env(&ai, &fake, None, true).await;
    let blocker = env.dest().join("blocked");
    std::fs::create_dir_all(env.dest()).unwrap();
    std::fs::write(&blocker, b"x").unwrap();
    let rule = |dir: &Path| FolderRule {
        id: "r".into(),
        name: "books".into(),
        enabled: true,
        conditions: vec![RuleCondition {
            field: RuleField::WorkTitle,
            op: RuleOp::Contains,
            value: "Sample Saga".into(),
        }],
        dest_dir: dir.to_string_lossy().into_owned(),
    };
    let mut s = env.core.get_settings();
    s.folder_rules.push(rule(&blocker.join("inner")));
    env.core.set_settings(s).unwrap();
    add_set(&env, 1).await;
    wait_all(&env, "failed", |i| i.ai_state == AiState::Failed).await;
    assert_eq!(ai.count(), 1);
    // the user points the rule somewhere that works, then retries
    let good = env.dest().join("shelf");
    let mut s = env.core.get_settings();
    s.folder_rules = vec![rule(&good)];
    env.core.set_settings(s).unwrap();
    let id = env.items()[0].id;
    env.core.ai_retry_items(&[id]).unwrap();
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(
        std::fs::read(good.join("Sample Saga 第03巻.zip")).unwrap(),
        content(1)
    );
    assert!(blocker.is_file(), "the old plan was not followed");
    assert_eq!(ai.count(), 1, "the answer was kept");
    assert_eq!(fake.calls().len(), 1);
}

/// With the AI off, Retry is refused with a clear text (it used to release
/// the file un-renamed); entering the details by hand still works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_is_refused_while_the_ai_is_off_and_manual_entry_still_works() {
    let r = rig().await;
    r.fake.set("bad.zip", Cover::Corrupt("broken".into()));
    r.add("9951", "bad.zip").await;
    let it = r.wait_ai("9951", AiState::Failed).await;
    let mut s = r.env.core.get_settings();
    s.ai.enabled = false;
    r.env.core.set_settings(s).unwrap();
    let err = r.env.core.ai_retry_items(&[it.id]).unwrap_err();
    assert!(err.contains("switched off"), "{err}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let after = r.env.item_by_file("9951");
    assert_eq!(after.ai_state, AiState::Failed);
    assert!(r.staging().join("bad.zip").exists());
    assert_eq!(r.ai.count(), 0);
    // the details by hand
    r.env
        .core
        .ai_resolve_item(
            it.id,
            BookInfo {
                title: "Hand Made".into(),
                volume: "2".into(),
                author: String::new(),
                publisher: String::new(),
                confidence: 1.0,
            },
        )
        .await
        .unwrap();
    assert!(r.env.dest().join("Hand Made 第02巻.zip").exists());
    assert_eq!(r.ai.count(), 0);
}

/// Runs that wait for a slot (or are reading the cover) when the AI is
/// switched off send nothing: their files go on as ordinary ones.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_sent_after_the_ai_is_switched_off() {
    let r = rig().await;
    let (tx1, rx1) = std::sync::mpsc::channel::<()>();
    let (tx2, rx2) = std::sync::mpsc::channel::<()>();
    r.fake.gate.lock().unwrap().push(rx1);
    r.fake.gate.lock().unwrap().push(rx2);
    for (id, n) in [("9961", "a.zip"), ("9962", "b.zip"), ("9963", "c.zip")] {
        r.add(id, n).await;
    }
    // two covers are being read (every slot is taken), the third waits
    let t = Instant::now();
    while r.fake.calls().len() < 2 {
        assert!(t.elapsed() < Duration::from_secs(15));
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    r.env.wait_state("9963", ItemState::Completed).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut s = r.env.core.get_settings();
    s.ai.enabled = false;
    r.env.core.set_settings(s).unwrap();
    let _ = tx1.send(());
    let _ = tx2.send(());
    for id in ["9961", "9962", "9963"] {
        r.wait_ai(id, AiState::None).await;
    }
    assert_eq!(r.ai.count(), 0, "a request was sent after the AI was off");
    assert_eq!(r.fake.calls().len(), 2, "the third cover was never read");
    assert_eq!(files_under(&r.env.dest()), vec!["a.zip", "b.zip", "c.zip"]);
}

// ------------------------------------------- Retry must not lose a started move

fn sql(env: &Env) -> rusqlite::Connection {
    let c = rusqlite::Connection::open(env.data_dir().join("mydownloader.sqlite3")).unwrap();
    c.busy_timeout(Duration::from_secs(5)).unwrap();
    c
}

/// One staged archive, "killed" the first time the move reaches `point`.
async fn dead_at(ai: &MockAi, fake: &Arc<CoverFake>, point: &'static str, copy: bool) -> Env {
    let hit = Arc::new(Flag::new(false));
    let h2 = hit.clone();
    let fault = Fault::new(1 << 20, move |p| p == point && !h2.swap(true, Ord::SeqCst));
    let env = journal_env(ai, fake, Some(fault), copy).await;
    add_set(&env, 1).await;
    let t = Instant::now();
    while !hit.load(Ord::SeqCst) {
        assert!(t.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    env
}

fn mark_failed(env: &Env) {
    sql(env)
        .execute(
            "UPDATE items SET ai_state='failed', ai_error='could not finish the move'",
            [],
        )
        .unwrap();
}

/// Case A: the book was moved but the record did not follow (a failed
/// database write). Retry finishes the record; it does not look for the
/// staged file that is no longer there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_adopts_a_book_that_was_moved_but_not_recorded() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let env = dead_at(&ai, &fake, "db", false).await;
    assert_eq!(files_under(&env.dest()), vec!["Sample Saga 第03巻.zip"]);
    mark_failed(&env);
    let id = env.items()[0].id;
    env.core.ai_retry_items(&[id]).unwrap();
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(files_under(&env.dest()), vec!["Sample Saga 第03巻.zip"]);
    assert_eq!(env.items()[0].name, "Sample Saga 第03巻.zip");
    assert_eq!(ai.count(), 1);
}

/// Case B: the copy was published but the original could not be removed.
/// Retry removes the original; it does not make a second copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn retry_finishes_a_published_copy_instead_of_copying_again() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let env = dead_at(&ai, &fake, "tmp_removed", true).await;
    let before = files_under(&env.dest());
    assert!(
        before.contains(&"Sample Saga 第03巻.zip".to_string()),
        "{before:?}"
    );
    assert!(
        before.contains(&"_AI未処理/scan_0017.zip".to_string()),
        "{before:?}"
    );
    mark_failed(&env);
    let id = env.items()[0].id;
    env.core.ai_retry_items(&[id]).unwrap();
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(files_under(&env.dest()), vec!["Sample Saga 第03巻.zip"]);
    assert_eq!(ai.count(), 1);
}

/// Case C: the only copy of a book is a kept temporary file (its planned
/// name is taken by another file). Neither Retry nor any number of restarts
/// may delete it, and entering the details by hand is refused with a text.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kept_temp_copy_survives_retry_and_restarts() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let (mut env, target, staged) = planned_then_dead(&ai, &fake).await;
    let tmp = env.dest().join(".Sample Saga 第03巻.zip.aitmp");
    std::fs::copy(&staged, &tmp).unwrap();
    std::fs::remove_file(&staged).unwrap();
    std::fs::write(&target, b"somebody else's file").unwrap();
    restart_plain(&mut env, &ai, &fake).await;
    wait_all(&env, "failed", |i| i.ai_state == AiState::Failed).await;
    let id = env.items()[0].id;
    // Retry: the plan is kept, the item fails again, the copy stays
    env.core.ai_retry_items(&[id]).unwrap();
    wait_all(&env, "failed again", |i| i.ai_state == AiState::Failed).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(std::fs::read(&tmp).unwrap(), content(1));
    // the details by hand are refused while the move is half done
    let err = env
        .core
        .ai_resolve_item(
            id,
            BookInfo {
                title: "Other".into(),
                volume: "1".into(),
                author: String::new(),
                publisher: String::new(),
                confidence: 1.0,
            },
        )
        .await
        .unwrap_err();
    assert!(
        err.contains("Retry") || err.contains("not the book"),
        "{err}"
    );
    assert_eq!(std::fs::read(&tmp).unwrap(), content(1));
    for _ in 0..2 {
        restart_plain(&mut env, &ai, &fake).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(
            std::fs::read(&tmp).unwrap(),
            content(1),
            "the copy was deleted"
        );
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"somebody else's file",
            "the other file was touched"
        );
    }
    // once the name is free, Retry finishes it from the kept copy
    std::fs::remove_file(&target).unwrap();
    let id = env.items()[0].id;
    env.core.ai_retry_items(&[id]).unwrap();
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(files_under(&env.dest()), vec!["Sample Saga 第03巻.zip"]);
    assert_eq!(std::fs::read(&target).unwrap(), content(1));
    assert_eq!(ai.count(), 1);
}

/// A temporary copy that no plan accounts for is kept (and reported), never
/// deleted: nothing proves that its original still exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_temp_copy_no_plan_accounts_for_is_kept() {
    let ai = start_ai().await;
    let fake = CoverFake::new();
    let (mut env, _target, _staged) = planned_then_dead(&ai, &fake).await;
    let orphan = env.dest().join(".Lost Book 01.zip.aitmp");
    std::fs::write(&orphan, b"the only copy").unwrap();
    sql(&env)
        .execute(
            "INSERT OR IGNORE INTO ai_tmp(path) VALUES(?1)",
            [orphan.to_string_lossy().to_string()],
        )
        .unwrap();
    restart_plain(&mut env, &ai, &fake).await;
    wait_all(&env, "done", |i| i.ai_state == AiState::Done).await;
    assert_eq!(std::fs::read(&orphan).unwrap(), b"the only copy");
}

/// The AI step's final destination follows the same decision as any other
/// file: the package's folder (a work folder that only repeats it is not
/// nested).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_ai_step_ends_in_the_package_folder() {
    let r = rig().await;
    r.fake.set("scan_0001.zip", Cover::Image(png(300, 400)));
    r.env
        .mock
        .state
        .add_file("9970", "scan_0001.zip", payload(3000, 5));
    r.env
        .core
        .add_package(
            "Weekly scans".into(),
            r.env.dest_str(),
            None,
            vec![r.env.link("9970", "scan_0001.zip", Some(3000))],
            true,
            true,
        )
        .await
        .unwrap();
    let it = r.wait_ai("9970", AiState::Done).await;
    assert_eq!(it.name, "Sample Saga 第03巻.zip");
    assert_eq!(
        files_under(&r.env.dest()),
        vec!["Weekly scans/Sample Saga 第03巻.zip"]
    );
    // grouping by work: below the package folder, unless it repeats it
    let mut s = r.env.core.get_settings();
    s.group_by_work_title = true;
    r.env.core.set_settings(s).unwrap();
    r.env
        .mock
        .state
        .add_file("9971", "scan_0002.zip", payload(3000, 6));
    r.env
        .core
        .add_package(
            "Sample Saga".into(),
            r.env.dest_str(),
            None,
            vec![r.env.link("9971", "scan_0002.zip", Some(3000))],
            true,
            true,
        )
        .await
        .unwrap();
    r.wait_ai("9971", AiState::Done).await;
    assert!(
        r.env
            .dest()
            .join("Sample Saga/Sample Saga 第03巻.zip")
            .exists(),
        "{:?}",
        files_under(&r.env.dest())
    );
}

/// At start-up every pending part of a split set has its own task. A task of
/// a later volume that stalls between reading its item and listing the rest
/// must not write "waiting for the first part" onto a part that another task
/// has already moved and finished.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_task_never_marks_a_finished_part_as_waiting() {
    for delay in [0u64, 5, 15, 40, 100] {
        let ai = start_ai().await;
        let fake = CoverFake::new();
        let died = Arc::new(Flag::new(false));
        let d2 = died.clone();
        let fault = Fault::new(1000, move |p| p == "decided" && !d2.swap(true, Ord::SeqCst));
        let mut env = journal_env(&ai, &fake, Some(fault), true).await;
        add_set(&env, 3).await;
        let t = Instant::now();
        while !died.load(Ord::SeqCst) {
            assert!(t.elapsed() < Duration::from_secs(20));
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
        // restart: the three parts are pending again, one task each; the
        // later ones stall by `delay` right after reading their item
        let calls = Arc::new(AtomicUsize::new(0));
        let c2 = calls.clone();
        let slow = Fault::new(1000, move |p| {
            if p == "ai_run_item_read" && c2.fetch_add(1, Ord::SeqCst) > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            false
        });
        let keys = Arc::new(MemoryKeyStore::new());
        keys.set(AiProvider::Anthropic, Some(KEY)).unwrap();
        let o = provider_opts(AiProvider::Anthropic, keys, &ai, fake.clone(), None);
        env.reopen(&Opts {
            tweak: None,
            tuning: Some(Box::new(move |t| {
                t.ai_force_copy = true;
                t.ai_fault = Some(slow.clone());
            })),
            ..o
        })
        .await;
        wait_all(&env, "all done", |i| i.ai_state == AiState::Done).await;
        // and it stays so
        tokio::time::sleep(Duration::from_millis(delay + 300)).await;
        let items = env.items();
        assert!(
            items.iter().all(|i| i.ai_state == AiState::Done),
            "delay {delay} ms: {items:#?}"
        );
        assert_eq!(
            files_under(&env.dest()),
            expected_names(3),
            "delay {delay} ms"
        );
        env.core.shutdown().await;
    }
}

/// The same, when the kept copy is renamed by the AI step.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_held_duplicate_survives_the_ai_step_renaming_the_kept_copy() {
    let r = rig().await;
    let pages = start_pages().await;
    for (id, name) in [
        ("9980", "[ServiceA] Dawn Atlas 第02巻.zip"),
        ("9981", "[ServiceB] Dawn Atlas 第02巻.zip"),
    ] {
        r.env.mock.state.add_file(id, name, payload(3000, 7));
    }
    let html = "<html><head><title>Scans</title></head><body>\
        <a href=\"https://rapidgator.net/file/9980/a.zip.html\">a</a>\
        <a href=\"https://rapidgator.net/file/9981/b.zip.html\">b</a></body></html>";
    pages.set("w", PageSpec::html(html));
    let w = r
        .env
        .core
        .add_watch(&pages.url("w"), &r.env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
    // the kept copy is read and renamed ("Sample Saga 第03巻.zip")
    let it = r.wait_ai("9980", AiState::Done).await;
    assert_eq!(it.name, "Sample Saga 第03巻.zip");
    for _ in 0..2 {
        let w = r.env.core.check_watch_now(w.id).await.unwrap();
        assert_eq!((w.added_links, w.skipped_links), (1, 1), "{w:?}");
        assert_eq!(r.env.items().len(), 1, "{:?}", files_under(&r.env.dest()));
    }
    assert_eq!(r.ai.count(), 1);
    // removed with its file: released
    r.env.core.remove_items(&[it.id], true).await.unwrap();
    let w = r.env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.skipped_links, 0, "{w:?}");
}

/// Three copies: the first removed, the second renamed by the AI step; the
/// third stays held, and is queued only when the second is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stand_in_follows_a_new_keeper_through_the_ai_step() {
    let r = rig().await;
    let pages = start_pages().await;
    for (id, name) in [
        ("9990", "[ServiceA] Dawn Atlas 第02巻.zip"),
        ("9991", "[ServiceB] Dawn Atlas 第02巻.zip"),
        ("9992", "[ServiceC] Dawn Atlas 第02巻.zip"),
    ] {
        r.env.mock.state.add_file(id, name, payload(3000, 8));
    }
    let html = "<html><head><title>Scans</title></head><body>\
        <a href=\"https://rapidgator.net/file/9990/a.zip.html\">a</a>\
        <a href=\"https://rapidgator.net/file/9991/b.zip.html\">b</a>\
        <a href=\"https://rapidgator.net/file/9992/c.zip.html\">c</a></body></html>";
    pages.set("w", PageSpec::html(html));
    let w = r
        .env
        .core
        .add_watch(&pages.url("w"), &r.env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!((w.added_links, w.skipped_links), (1, 2), "{w:?}");
    let first = r.wait_ai("9990", AiState::Done).await;
    r.env.core.remove_items(&[first.id], true).await.unwrap();
    // the second is queued now and goes through the AI step
    let w = r.env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!((w.added_links, w.skipped_links), (2, 1), "{w:?}");
    let second = r.wait_ai("9991", AiState::Done).await;
    assert_eq!(second.name, "Sample Saga 第03巻.zip");
    for _ in 0..2 {
        let w = r.env.core.check_watch_now(w.id).await.unwrap();
        assert_eq!((w.added_links, w.skipped_links), (2, 1), "{w:?}");
        assert_eq!(r.env.items().len(), 1, "{:?}", files_under(&r.env.dest()));
    }
    r.env.core.remove_items(&[second.id], true).await.unwrap();
    let w = r.env.core.check_watch_now(w.id).await.unwrap();
    assert_eq!(w.skipped_links, 0, "{w:?}");
}
