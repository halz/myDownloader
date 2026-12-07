mod common;
use common::web::*;
use common::*;
use mydownloader_core::*;

fn rg(id: &str, name: &str) -> String {
    format!("https://rapidgator.net/file/{id}/{name}.html")
}

fn add_files(env: &Env, files: &[(&str, &str)]) {
    for (id, name) in files {
        env.mock.state.add_file(id, name, payload(2000, 1));
    }
}

#[tokio::test]
async fn page_in_shift_jis_with_entities_yields_links_and_titles() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    add_files(
        &env,
        &[
            ("5001", "サンプル物語 第01巻.zip"),
            ("5002", "サンプル物語 第02巻.zip"),
            ("5003", "サンプル物語 第03巻.zip"),
        ],
    );
    let html = format!(
        "<html><head><meta http-equiv=\"Content-Type\" content=\"text/html; charset=Shift_JIS\">\
         <title>サンプル物語 第1-3巻 &amp; おまけ [Raw]</title></head><body>\
         <a href=\"{}?ref=a&amp;b=1\">v1</a>\n<p>{}</p>\
         <a href='https://rapidgator.net/file/5003/x.zip.html&quot;>x'>3</a></body></html>",
        rg("5001", "a.zip"),
        "https://rapidgator.net/file/5002/b.zip.html",
    );
    let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(&html);
    // no charset in the header: the <meta> decides
    pages.set("sjis", PageSpec::bytes("text/html", bytes.into_owned()));
    let url = pages.url("sjis");
    let res = env.core.check_links(&url, None, true).await.unwrap();
    assert_eq!(res.pages.len(), 1);
    let p = &res.pages[0];
    assert_eq!(p.url, url);
    assert_eq!(p.title, "サンプル物語 第1-3巻 & おまけ [Raw]");
    assert_eq!(p.clean_title, "サンプル物語 & おまけ");
    assert_eq!(p.link_count, 3);
    assert!(p.error.is_none());
    assert_eq!(res.links.len(), 3);
    for l in &res.links {
        assert_eq!(l.source_url.as_deref(), Some(url.as_str()));
        assert_eq!(l.status, LinkStatus::Online);
        let k = l.title_key.as_ref().expect("title key");
        assert_eq!(k.title, "サンプル物語");
    }
    assert_eq!(
        res.links
            .iter()
            .map(|l| l.title_key.clone().unwrap().volume)
            .collect::<Vec<_>>(),
        vec!["1", "2", "3"]
    );
    // the request was a plain GET with our user agent and no cookies
    let uas = pages.state.user_agents.lock().unwrap().clone();
    assert_eq!(uas.len(), 1);
    assert!(uas[0].starts_with("myDownloader/"), "{uas:?}");
    assert_eq!(*pages.state.cookies.lock().unwrap(), 0);
}

#[tokio::test]
async fn euc_jp_header_charset_and_numeric_entities() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    add_files(&env, &[("5101", "a.zip")]);
    let html = "<title>日本語のページ</title><a href=\"https://rapidgator.net/&#102;ile/5101/a.zip.html\">x</a>\
                https&#58;//rapidgator.net/file/5101";
    let (bytes, _, _) = encoding_rs::EUC_JP.encode(html);
    pages.set(
        "euc",
        PageSpec::bytes("text/html; charset=EUC-JP", bytes.into_owned()),
    );
    let res = env
        .core
        .check_links(&pages.url("euc"), None, true)
        .await
        .unwrap();
    assert_eq!(res.pages[0].title, "日本語のページ");
    assert_eq!(res.links.len(), 1, "{:?}", res.links);
    assert_eq!(res.pages[0].link_count, 1);
}

#[tokio::test]
async fn no_links_and_error_pages() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    pages.set(
        "empty",
        PageSpec::html("<title>Nothing here</title><p>hi</p>"),
    );
    pages.set("gone", PageSpec::status(404));
    pages.set("forbidden", PageSpec::status(403));
    pages.set("boom", PageSpec::status(500));
    pages.set(
        "pdf",
        PageSpec::bytes(
            "application/pdf",
            b"%PDF-1.4 https://rapidgator.net/file/5201".to_vec(),
        ),
    );
    pages.set(
        "img",
        PageSpec::bytes("image/png", vec![0x89, b'P', b'N', b'G']),
    );
    let text = ["empty", "gone", "forbidden", "boom", "pdf", "img"]
        .iter()
        .map(|n| pages.url(n))
        .collect::<Vec<_>>()
        .join("\n");
    let res = env.core.check_links(&text, None, true).await.unwrap();
    assert!(res.links.is_empty());
    assert_eq!(res.pages.len(), 6);
    assert_eq!(res.pages[0].error, None);
    assert_eq!(res.pages[0].link_count, 0);
    assert_eq!(res.pages[0].title, "Nothing here");
    assert!(res.pages[1].error.as_deref().unwrap().contains("404"));
    assert!(res.pages[2].error.as_deref().unwrap().contains("403"));
    assert!(res.pages[2].error.as_deref().unwrap().contains("login"));
    assert!(res.pages[3].error.as_deref().unwrap().contains("500"));
    assert!(res.pages[4]
        .error
        .as_deref()
        .unwrap()
        .contains("not a web page"));
    assert!(res.pages[5]
        .error
        .as_deref()
        .unwrap()
        .contains("not a web page"));
}

#[tokio::test]
async fn unreachable_page_reports_an_error_and_other_pages_still_work() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    add_files(&env, &[("5301", "a.zip")]);
    pages.set(
        "ok",
        PageSpec::html(&format!("<a href=\"{}\">x</a>", rg("5301", "a.zip"))),
    );
    let text = format!("http://127.0.0.1:1/nothing {}", pages.url("ok"));
    let res = env.core.check_links(&text, None, true).await.unwrap();
    assert!(res.pages[0].error.as_deref().unwrap().contains("connect"));
    assert_eq!(res.pages[1].link_count, 1);
    assert_eq!(res.links.len(), 1);
}

#[tokio::test]
async fn body_size_cap() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    let mut big = b"<title>big</title>".to_vec();
    big.resize(5 * 1024 * 1024, b' ');
    big.extend_from_slice(b"https://rapidgator.net/file/5401");
    pages.set("big", PageSpec::bytes("text/html", big));
    let mut ok = b"<title>just fits</title>".to_vec();
    ok.resize(3 * 1024 * 1024, b' ');
    pages.set("fits", PageSpec::bytes("text/html", ok));
    let res = env
        .core
        .check_links(
            &format!("{} {}", pages.url("big"), pages.url("fits")),
            None,
            true,
        )
        .await
        .unwrap();
    assert!(res.pages[0]
        .error
        .as_deref()
        .unwrap()
        .contains("larger than 4 MiB"));
    assert_eq!(res.pages[1].error, None);
    assert_eq!(res.pages[1].title, "just fits");
}

#[tokio::test]
async fn redirects_are_followed_up_to_a_limit() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    add_files(&env, &[("5501", "a.zip")]);
    pages.set(
        "final",
        PageSpec::html(&format!("<title>T</title>{}", rg("5501", "a.zip"))),
    );
    pages.set("r3", PageSpec::redirect(&pages.url("final")));
    pages.set("r2", PageSpec::redirect(&pages.url("r3")));
    pages.set("r1", PageSpec::redirect(&pages.url("r2")));
    let res = env
        .core
        .check_links(&pages.url("r1"), None, true)
        .await
        .unwrap();
    assert_eq!(res.pages[0].link_count, 1, "{:?}", res.pages[0]);
    // a loop never ends: the limit stops it
    pages.set("loop-a", PageSpec::redirect(&pages.url("loop-b")));
    pages.set("loop-b", PageSpec::redirect(&pages.url("loop-a")));
    let res = env
        .core
        .check_links(&pages.url("loop-a"), None, true)
        .await
        .unwrap();
    assert!(
        res.pages[0].error.as_deref().unwrap().contains("redirect"),
        "{:?}",
        res.pages[0]
    );
    assert!(pages.hits("loop-a") + pages.hits("loop-b") <= 8);
    // a redirect to a non-http scheme is not followed
    pages.set("ftp", PageSpec::redirect("ftp://example.invalid/x"));
    let res = env
        .core
        .check_links(&pages.url("ftp"), None, true)
        .await
        .unwrap();
    assert!(res.pages[0].error.is_some());
}

#[tokio::test]
async fn shorteners_are_not_followed_and_pasted_links_come_first() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    let other = start_pages().await;
    add_files(
        &env,
        &[("5601", "a.zip"), ("5602", "b.zip"), ("5603", "c.zip")],
    );
    other.set("short", PageSpec::html(&rg("5699", "never.zip")));
    pages.set(
        "list",
        PageSpec::html(&format!(
            "<a href=\"{}\">protected</a> {} {}",
            other.url("short"),
            rg("5602", "b.zip"),
            rg("5601", "a.zip"),
        )),
    );
    let text = format!(
        "{}\n{}",
        pages.url("list"),
        "https://rapidgator.net/file/5601"
    );
    let res = env.core.check_links(&text, None, true).await.unwrap();
    assert_eq!(
        other.hits("short"),
        0,
        "the protector link must not be followed"
    );
    assert_eq!(res.pages[0].link_count, 2);
    let ids: Vec<&str> = res.links.iter().map(|l| l.file_id.as_str()).collect();
    assert_eq!(ids, vec!["5601", "5602"]);
    // pasted first, so it has no source; the page's other link has
    assert_eq!(res.links[0].source_url, None);
    assert_eq!(
        res.links[1].source_url.as_deref(),
        Some(pages.url("list").as_str())
    );
}

#[tokio::test]
async fn only_a_few_pages_are_read_per_call() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    for i in 0..10 {
        pages.set(&format!("n{i}"), PageSpec::html("<title>x</title>"));
    }
    let text = (0..10)
        .map(|i| pages.url(&format!("n{i}")))
        .collect::<Vec<_>>()
        .join(" ");
    let res = env.core.check_links(&text, None, true).await.unwrap();
    assert_eq!(res.pages.len(), 10);
    assert!((0..8).all(|i| res.pages[i].error.is_none()));
    assert!(res.pages[8].error.as_deref().unwrap().contains("first 8"));
    assert_eq!(pages.hits("n9"), 0);
}

#[tokio::test]
async fn exists_locally_and_find_existing() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    add_files(
        &env,
        &[
            ("5701", "Sample Saga 第01巻.zip"),
            ("5702", "Sample Saga 第02巻.zip"),
            ("5703", "Sample Saga Gaiden 第02巻.zip"),
            ("5704", "Other Tale v10.cbz"),
        ],
    );
    pages.set(
        "l",
        PageSpec::html(&format!(
            "{} {} {} {}",
            rg("5701", "x.zip"),
            rg("5702", "x.zip"),
            rg("5703", "x.zip"),
            rg("5704", "x.zip")
        )),
    );
    // the destination already holds volume 1 (renamed) and a folder for volume 10
    let dest = env.dest();
    std::fs::create_dir_all(dest.join("Manga/Other Tale 第10巻")).unwrap();
    std::fs::write(dest.join("Manga/[Author] Sample Saga v01 [Raw].rar"), b"x").unwrap();
    let res = env
        .core
        .check_links(&pages.url("l"), Some(&env.dest_str()), true)
        .await
        .unwrap();
    let got: Vec<(String, bool)> = res
        .links
        .iter()
        .map(|l| (l.file_id.clone(), l.exists_locally))
        .collect();
    assert_eq!(
        got,
        vec![
            ("5701".into(), true),
            ("5702".into(), false),
            ("5703".into(), false),
            ("5704".into(), true)
        ]
    );
    // without a destination nothing is known to exist
    let res = env
        .core
        .check_links(&pages.url("l"), None, true)
        .await
        .unwrap();
    assert!(res.links.iter().all(|l| !l.exists_locally));
    // find_existing is the same local check
    let keys = vec![
        TitleKey {
            title: "sample saga".into(),
            volume: "1".into(),
            part: String::new(),
            ..Default::default()
        },
        TitleKey {
            title: "Sample Saga".into(),
            volume: "2".into(),
            part: String::new(),
            ..Default::default()
        },
        TitleKey {
            title: "Other Tale".into(),
            volume: "10".into(),
            part: String::new(),
            ..Default::default()
        },
    ];
    assert_eq!(
        env.core.find_existing(&env.dest_str(), keys).await.unwrap(),
        vec![true, false, true]
    );
    // another destination: nothing there
    let other = env.dir.path().join("elsewhere");
    assert_eq!(
        env.core
            .find_existing(
                &other.to_string_lossy(),
                vec![TitleKey {
                    title: "Sample Saga".into(),
                    volume: "1".into(),
                    part: String::new(),
                    ..Default::default()
                }]
            )
            .await
            .unwrap(),
        vec![false]
    );
}

#[tokio::test]
async fn skip_existing_also_looks_at_the_download_list_and_staging() {
    let env = setup(Opts {
        tweak: Some(Box::new(|s| {
            s.ai.staging_dir = "/nonexistent-root-for-test/staging".into();
        })),
        ..Default::default()
    })
    .await;
    add_files(
        &env,
        &[
            ("5801", "Listed Book 第05巻.zip"),
            ("5802", "Unlisted Book 第01巻.zip"),
        ],
    );
    // an item with that key is in the list but paused, never downloaded: the
    // book is not "existing" (it would never arrive if a re-upload were
    // skipped for it)
    env.add(
        vec![env.link("5801", "[x] Listed Book v5 [Raw].zip", Some(2000))],
        false,
    )
    .await;
    let text = "https://rapidgator.net/file/5801 https://rapidgator.net/file/5802";
    let res = env
        .core
        .check_links(text, Some(&env.dest_str()), true)
        .await
        .unwrap();
    assert!(!res.links[0].exists_locally, "{:?}", res.links[0]);
    assert!(!res.links[1].exists_locally);
    // once it is downloaded, it is
    let id = env.item_by_file("5801").id;
    env.core.start_items(&[id]).unwrap();
    env.wait_state("5801", ItemState::Completed).await;
    let res = env
        .core
        .check_links(text, Some(&env.dest_str()), true)
        .await
        .unwrap();
    assert!(res.links[0].exists_locally, "{:?}", res.links[0]);
    assert!(!res.links[1].exists_locally);
    // the list counts without a destination, too (the file is where it is) ...
    let res = env.core.check_links(text, None, true).await.unwrap();
    assert!(res.links[0].exists_locally, "{:?}", res.links[0]);
    // ... and not when switched off
    let mut s = env.core.get_settings();
    s.skip_existing = false;
    env.core.set_settings(s).unwrap();
    let res = env.core.check_links(text, None, true).await.unwrap();
    assert!(!res.links[0].exists_locally);
    // staging folder counts when AI renaming is on
    let staging = env.dir.path().join("staging");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(staging.join("Unlisted Book 第01巻.zip"), b"x").unwrap();
    let mut s = env.core.get_settings();
    s.skip_existing = true;
    s.ai.enabled = true;
    s.ai.provider = AiProvider::OpenaiCompatible;
    s.ai.openai_model = "m".into();
    s.ai.staging_dir = staging.to_string_lossy().into_owned();
    env.core.set_settings(s).unwrap();
    let res = env
        .core
        .check_links(text, Some(&env.dest_str()), true)
        .await
        .unwrap();
    assert!(res.links[1].exists_locally);
}

/// The clipboard path must not make the app fetch addresses it was only
/// handed in text: with `read_pages` off nothing is read from the web.
#[tokio::test]
async fn read_pages_off_fetches_nothing() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    add_files(&env, &[("5901", "Sample Saga 第01巻.zip")]);
    pages.set(
        "l",
        PageSpec::html(&format!("<html>{}</html>", rg("5901", "x.zip"))),
    );
    pages.set("other", PageSpec::html("<html>nothing</html>"));
    let text = format!(
        "{} {} https://rapidgator.net/file/5901",
        pages.url("l"),
        pages.url("other")
    );
    let res = env.core.check_links(&text, None, false).await.unwrap();
    assert_eq!(pages.hits("l"), 0);
    assert_eq!(pages.hits("other"), 0);
    assert!(res.pages.is_empty());
    assert_eq!(res.links.len(), 1);
    assert_eq!(res.links[0].file_id, "5901");
    // the same text, asked for by the user
    let res = env.core.check_links(&text, None, true).await.unwrap();
    assert_eq!(pages.hits("l"), 1);
    assert_eq!(pages.hits("other"), 1);
    assert_eq!(res.pages.len(), 2);
    assert_eq!(res.links.len(), 1, "the same link, once");
}

/// A 4 MiB title of unmatched brackets took 20 s to parse (quadratic) inside
/// the watch lock; now the title is cut and the scan is linear.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_huge_hostile_page_title_is_cheap_and_bounded() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    add_files(&env, &[("5951", "Sample Saga 第01巻.zip")]);
    let title = "[(".repeat(1_900_000);
    pages.set(
        "t",
        PageSpec::html(&format!(
            "<html><head><title>{title}</title></head><body>{}</body></html>",
            rg("5951", "x.zip")
        )),
    );
    let t = std::time::Instant::now();
    let res = env
        .core
        .check_links(&pages.url("t"), None, true)
        .await
        .unwrap();
    assert!(res.pages[0].error.is_none(), "{:?}", res.pages[0]);
    assert!(res.pages[0].title.chars().count() <= 300);
    assert_eq!(res.links.len(), 1);
    let w = env
        .core
        .add_watch(&pages.url("t"), &env.dest_str(), 15, true)
        .await
        .unwrap();
    assert_eq!(w.added_links, 1);
    // The page is about 4 MiB and is fetched and decoded twice here, which is
    // linear work that takes a few seconds in a debug build (5.3 s on a CI
    // runner). The quadratic scan this guards against needed 20 s for 80,000
    // characters, i.e. hours for this input, so a generous bound still
    // catches it without depending on the speed of the machine.
    assert!(
        t.elapsed() < std::time::Duration::from_secs(30),
        "took {:?}",
        t.elapsed()
    );
}

/// Names the word list does not know, and short ones: a different file under
/// such a name must not be taken for the one that is already there.
#[tokio::test]
async fn generic_and_short_names_are_judged_by_size_and_kept_apart() {
    let env = setup(Opts::default()).await;
    let pages = start_pages().await;
    // on the server: different sizes than the files at the destination
    env.mock
        .state
        .add_file("5801", "book_01.zip", payload(3000, 1));
    env.mock
        .state
        .add_file("5802", "Ab 3.zip", payload(3000, 2));
    env.mock
        .state
        .add_file("5803", "Ab 4.zip", payload(2500, 3));
    env.mock
        .state
        .add_file("5804", "[作者B] 短編集.zip", payload(2000, 4));
    env.mock
        .state
        .add_file("5805", "Sample Saga 3 [続編].zip", payload(2000, 5));
    env.mock
        .state
        .add_file("5806", "Sample Saga 第3巻 V 4.zip", payload(2000, 6));
    env.mock
        .state
        .add_file("5807", "Sample Saga (2).zip", payload(2000, 7));
    env.mock
        .state
        .add_file("5808", "Sample Saga 第1巻.zip", payload(2000, 8));
    pages.set(
        "l",
        PageSpec::html(
            &[
                "5801", "5802", "5803", "5804", "5805", "5806", "5807", "5808",
            ]
            .iter()
            .map(|i| rg(i, "x.zip"))
            .collect::<Vec<_>>()
            .join(" "),
        ),
    );
    let dest = env.dest();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("book_01.zip"), payload(1000, 9)).unwrap();
    std::fs::write(dest.join("Ab 3.zip"), payload(1500, 9)).unwrap();
    std::fs::write(dest.join("Ab 4.zip"), payload(2500, 3)).unwrap();
    std::fs::write(dest.join("[作者A] 短編集.zip"), payload(2000, 9)).unwrap();
    std::fs::write(dest.join("Sample Saga 3.zip"), payload(2000, 9)).unwrap();
    std::fs::write(dest.join("Sample Saga 第3巻 4.zip"), payload(2000, 9)).unwrap();
    // the app's own duplicate of a volume-less book
    std::fs::write(dest.join("Sample Saga.zip"), payload(2000, 9)).unwrap();
    std::fs::write(dest.join("Sample Saga (1).zip"), payload(2000, 9)).unwrap();
    let res = env
        .core
        .check_links(&pages.url("l"), Some(&env.dest_str()), true)
        .await
        .unwrap();
    let got: Vec<(String, bool)> = res
        .links
        .iter()
        .map(|l| (l.file_id.clone(), l.exists_locally))
        .collect();
    assert_eq!(
        got,
        vec![
            // generic name: never existing, whatever the sizes
            ("5801".into(), false),
            // short name, other size
            ("5802".into(), false),
            // short name, the same size: it is there
            ("5803".into(), true),
            // another author's book of the same title
            ("5804".into(), false),
            // a sequel marker: not the plain volume
            ("5805".into(), false),
            // a lone V is part of the title
            ("5806".into(), false),
            // `Sample Saga (1).zip` is the duplicate of Sample Saga.zip,
            // so volume 2 is not there
            ("5807".into(), false),
            // and neither is volume 1
            ("5808".into(), false),
        ]
    );
    // find_existing has no sizes: a short title is never "existing" there
    let keys: Vec<TitleKey> = ["Ab 4.zip", "Sample Saga 3.zip"]
        .iter()
        .map(|n| mydownloader_core::titlekey::title_key(n).unwrap())
        .collect();
    assert_eq!(
        env.core.find_existing(&env.dest_str(), keys).await.unwrap(),
        vec![false, true]
    );
}

/// A bracket in front on one side only (of a short title) and a `(n)` at the
/// end beside a volume: "existing" only when the sizes are known and equal.
#[tokio::test]
async fn one_sided_brackets_and_counters_are_judged_by_size() {
    // (the links 6003 and 6004 share a name: judged one by one here)
    let env = setup(Opts {
        tweak: Some(Box::new(|s| s.skip_duplicate_volumes = false)),
        ..Default::default()
    })
    .await;
    let pages = start_pages().await;
    env.mock
        .state
        .add_file("6001", "短編集.zip", payload(2000, 1));
    env.mock
        .state
        .add_file("6002", "短編集.zip", payload(3000, 2));
    env.mock
        .state
        .add_file("6003", "Sample Saga 第3巻 (1).zip", payload(2000, 3));
    env.mock
        .state
        .add_file("6004", "Sample Saga 第3巻 (1).zip", payload(2500, 4));
    env.mock
        .state
        .add_file("6005", "Sample Saga 第3巻 (2).zip", payload(2000, 5));
    env.mock
        .state
        .add_file("6006", "Sample Saga 第4巻.zip", payload(2000, 6));
    pages.set(
        "l",
        PageSpec::html(
            &["6001", "6002", "6003", "6004", "6005", "6006"]
                .iter()
                .map(|i| rg(i, "x.zip"))
                .collect::<Vec<_>>()
                .join(" "),
        ),
    );
    let dest = env.dest();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("[作者A] 短編集.zip"), payload(2000, 9)).unwrap();
    std::fs::write(dest.join("Sample Saga 第3巻.zip"), payload(2000, 9)).unwrap();
    // an uploader's second half of volume 4, with nothing numbered before it
    std::fs::write(dest.join("Sample Saga 第4巻 (1).zip"), payload(2000, 9)).unwrap();
    let res = env
        .core
        .check_links(&pages.url("l"), Some(&env.dest_str()), true)
        .await
        .unwrap();
    let got: Vec<(String, bool)> = res
        .links
        .iter()
        .map(|l| (l.file_id.clone(), l.exists_locally))
        .collect();
    assert_eq!(
        got,
        vec![
            // the same size: it is the book listed with an author bracket
            ("6001".into(), true),
            ("6002".into(), false),
            // `(1)` beside a volume that is there: only with the same size
            ("6003".into(), true),
            ("6004".into(), false),
            // a counter of its own is no different: same size as the file
            // that is there
            ("6005".into(), true),
            // `第4巻 (1)` alone on disk does not make 第4巻 existing unless
            // the size agrees (it does here)
            ("6006".into(), true),
        ]
    );
}

fn dups(res: &LinkCheckResult) -> Vec<(String, Option<String>)> {
    res.links
        .iter()
        .map(|l| (l.file_id.clone(), l.duplicate_of.clone()))
        .collect()
}

fn link_url(res: &LinkCheckResult, id: &str) -> String {
    res.links
        .iter()
        .find(|l| l.file_id == id)
        .unwrap()
        .url
        .clone()
}

/// The same volume under another service's tag: the first link that is online
/// is kept, the others point at it.
#[tokio::test]
async fn duplicate_volumes_of_one_result_point_at_the_first_online_link() {
    let env = setup(Opts::default()).await;
    // 6101 is not on the server at all: offline, so it cannot be the keeper
    for (id, name, seed) in [
        ("6102", "[ServiceA] Sample Saga 第03巻.zip", 1u8),
        ("6103", "[ServiceB] Sample Saga 第03巻 [Raw].zip", 2),
        ("6104", "Sample Saga v03.zip", 3),
        ("6105", "[ServiceA] Sample Saga 第04巻.zip", 4),
        // not duplicates: edition marker, other part, another counter
        ("6106", "[ServiceB] Sample Saga 第03巻 特装版.zip", 5),
        ("6107", "[ServiceA] Sample Saga 第05巻.part1.rar", 6),
        ("6108", "[ServiceB] Sample Saga 第05巻.part2.rar", 7),
        ("6109", "[ServiceB] Sample Saga 第05巻.part1.rar", 8),
        ("6110", "Sample Saga 第03巻 (1).zip", 9),
        // weak and generic titles are never grouped
        ("6111", "[ServiceA] Ab 3.zip", 10),
        ("6112", "[ServiceB] Ab 3.zip", 11),
        ("6113", "[ServiceA] book_01.zip", 12),
        ("6114", "[ServiceB] book_01.zip", 13),
        // no volume: not a "clear volume"
        ("6115", "[ServiceA] Sample Tale.zip", 14),
        ("6116", "[ServiceB] Sample Tale.zip", 15),
    ] {
        env.mock.state.add_file(id, name, payload(2000, seed));
    }
    let ids = [
        "6101", "6102", "6103", "6104", "6105", "6106", "6107", "6108", "6109", "6110", "6111",
        "6112", "6113", "6114", "6115", "6116",
    ];
    let text = ids
        .iter()
        .map(|i| rg(i, "x.zip"))
        .collect::<Vec<_>>()
        .join(" ");
    let res = env.core.check_links(&text, None, true).await.unwrap();
    let keeper = link_url(&res, "6102");
    let got = dups(&res);
    let d = |id: &str| got.iter().find(|(i, _)| i == id).unwrap().1.clone();
    assert_eq!(res.links[0].status, LinkStatus::Offline);
    assert_eq!(d("6101"), None);
    assert_eq!(d("6102"), None);
    assert_eq!(d("6103"), Some(keeper.clone()));
    assert_eq!(d("6104"), Some(keeper.clone()));
    assert_eq!(d("6105"), None);
    for id in [
        "6106", "6107", "6108", "6110", "6111", "6112", "6113", "6114", "6115", "6116",
    ] {
        assert_eq!(d(id), None, "{id}");
    }
    // the same part of a split archive from two services is a duplicate
    assert_eq!(d("6109"), Some(link_url(&res, "6107")));
    // with the setting off nothing is marked
    let mut s = env.core.get_settings();
    s.skip_duplicate_volumes = false;
    env.core.set_settings(s).unwrap();
    let res = env.core.check_links(&text, None, true).await.unwrap();
    assert!(res.links.iter().all(|l| l.duplicate_of.is_none()));
}

/// A copy of a link that exists locally exists locally too, and a different
/// bracket in front no longer keeps a clear volume apart from the file that
/// is there; short titles and other cases keep the old rules.
#[tokio::test]
async fn another_services_name_of_a_volume_that_is_there_exists_locally() {
    let env = setup(Opts::default()).await;
    for (id, name, seed) in [
        ("6201", "[ServiceB] Sample Saga 第05巻.zip", 1u8),
        ("6202", "[ServiceC] Sample Saga 第05巻.zip", 2),
        ("6203", "[ServiceB] Sample Saga 第06巻.zip", 3),
        ("6204", "[ServiceB] 短編集.zip", 4),
        ("6205", "[ServiceB] Sample Saga 第05巻 特装版.zip", 5),
    ] {
        env.mock.state.add_file(id, name, payload(2000, seed));
    }
    let dest = env.dest();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(
        dest.join("[ServiceA] Sample Saga 第05巻.zip"),
        payload(2000, 9),
    )
    .unwrap();
    std::fs::write(dest.join("[ServiceA] 短編集.zip"), payload(2000, 9)).unwrap();
    let text = ["6201", "6202", "6203", "6204", "6205"]
        .iter()
        .map(|i| rg(i, "x.zip"))
        .collect::<Vec<_>>()
        .join(" ");
    let got = |res: &LinkCheckResult| {
        res.links
            .iter()
            .map(|l| (l.file_id.clone(), l.exists_locally))
            .collect::<Vec<_>>()
    };
    let res = env
        .core
        .check_links(&text, Some(&env.dest_str()), true)
        .await
        .unwrap();
    assert_eq!(
        got(&res),
        vec![
            ("6201".into(), true),
            // a copy of a link that exists
            ("6202".into(), true),
            ("6203".into(), false),
            // a short title: a different bracket keeps it apart (same size
            // would not help: the brackets differ)
            ("6204".into(), false),
            // an edition marker stays distinguishing
            ("6205".into(), false),
        ]
    );
    // find_existing is the same local check
    let keys: Vec<TitleKey> = ["[ServiceB] Sample Saga 第05巻.zip", "[ServiceB] 短編集.zip"]
        .iter()
        .map(|n| mydownloader_core::titlekey::title_key(n).unwrap())
        .collect();
    assert_eq!(
        env.core
            .find_existing(&env.dest_str(), keys.clone())
            .await
            .unwrap(),
        vec![true, false]
    );
    // with the setting off: as before
    let mut s = env.core.get_settings();
    s.skip_duplicate_volumes = false;
    env.core.set_settings(s).unwrap();
    let res = env
        .core
        .check_links(&text, Some(&env.dest_str()), true)
        .await
        .unwrap();
    assert_eq!(
        got(&res),
        vec![
            ("6201".into(), false),
            ("6202".into(), false),
            ("6203".into(), false),
            ("6204".into(), false),
            ("6205".into(), false),
        ]
    );
    assert_eq!(
        env.core.find_existing(&env.dest_str(), keys).await.unwrap(),
        vec![false, false]
    );
}

/// The existing-file check keeps a strong category on one side apart (as the
/// duplicate rule does) while duplicates are skipped; with the setting off it
/// is as it was.
#[tokio::test]
async fn a_category_on_one_side_keeps_a_link_from_existing_while_duplicates_are_skipped() {
    let env = setup(Opts::default()).await;
    env.mock
        .state
        .add_file("6301", "Dawn Surveyor 第03巻.zip", payload(2000, 1));
    env.mock.state.add_file(
        "6302",
        "[ServiceB] Dawn Surveyor 第04巻.zip",
        payload(2000, 2),
    );
    let dest = env.dest();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(
        dest.join("[小説] Dawn Surveyor 第03巻.zip"),
        payload(2000, 9),
    )
    .unwrap();
    std::fs::write(
        dest.join("[ServiceA] Dawn Surveyor 第04巻.zip"),
        payload(2000, 9),
    )
    .unwrap();
    let text = format!("{} {}", rg("6301", "x.zip"), rg("6302", "x.zip"));
    let got = |res: &LinkCheckResult| {
        res.links
            .iter()
            .map(|l| l.exists_locally)
            .collect::<Vec<_>>()
    };
    let res = env
        .core
        .check_links(&text, Some(&env.dest_str()), true)
        .await
        .unwrap();
    // the novel is not the plain book; the other service's volume is
    assert_eq!(got(&res), vec![false, true]);
    let mut s = env.core.get_settings();
    s.skip_duplicate_volumes = false;
    env.core.set_settings(s).unwrap();
    let res = env
        .core
        .check_links(&text, Some(&env.dest_str()), true)
        .await
        .unwrap();
    // as in 0.2.0: a bracket on one side only is noise, different brackets are
    // different names
    assert_eq!(got(&res), vec![true, false]);
}
