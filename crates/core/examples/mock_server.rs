//! Standalone mock of the Rapidgator API for driving the desktop app by hand
//! or from an end-to-end script. Never talks to the real service.
//!
//!   cargo run -p mydownloader-core --example mock_server -- <manifest-dir> [chunk-delay-ms]
//!
//! Control endpoints (GET/POST on the same servers): `/ctl/addfile/<id>/<name>`
//! (body = file bytes, on the API server), `/ctl/pageset/<name>?enc=&etag=`
//! (body = HTML, on the pages server; the page is then at `/p/<name>`),
//! `/ctl/ai/book` (body = book JSON), `/ctl/ai/log`, `/ctl/ai/count`.
//!
//! Prints `MOCK_API=<base url>`, `MOCK_PAGES=<base url>` (a link-list web page
//! server) and `MOCK_AI=<base url>` (mock Anthropic and OpenAI-compatible
//! endpoints) on stdout, then serves until killed. Login is
//! `test@example.com` / `secret`. A `manifest.json` with the id, name, size
//! and md5 of every served file is written to `<manifest-dir>`.

#[path = "../tests/common/mod.rs"]
mod common;

use common::{md5_hex, payload, start_mock, MockFolder};
use serde_json::json;
use std::sync::atomic::Ordering;

#[tokio::main]
async fn main() {
    let mut args = std::env::args().skip(1);
    let dir = args
        .next()
        .expect("usage: mock_server <manifest-dir> [chunk-delay-ms]");
    let delay: u64 = args.next().and_then(|v| v.parse().ok()).unwrap_or(0);

    let mock = start_mock().await;
    let st = &mock.state;
    st.add_user("test@example.com", "secret", None);
    st.chunk_delay_ms.store(delay, Ordering::SeqCst);

    // (id, name, size, seed)
    let files: [(&str, &str, usize, u8); 4] = [
        (
            "11111111111111111111111111111111",
            "backup-small.bin",
            300_000,
            1,
        ),
        (
            "22222222222222222222222222222222",
            "photos-2024.zip",
            2_000_000,
            2,
        ),
        (
            "33333333333333333333333333333333",
            "big-archive.bin",
            24_000_000,
            3,
        ),
        ("44444444444444444444444444444444", "notes.txt", 4_321, 4),
    ];
    let mut manifest = vec![];
    for (id, name, size, seed) in files {
        let data = payload(size, seed);
        manifest.push(json!({"id": id, "name": name, "size": size, "md5": md5_hex(&data)}));
        st.add_file(id, name, data);
    }
    {
        let mut f = st.folders.lock().unwrap();
        f.insert(
            "0".into(),
            MockFolder {
                name: "Root".into(),
                files: vec![files[0].0.into(), files[3].0.into()],
                folders: vec!["100".into()],
            },
        );
        f.insert(
            "100".into(),
            MockFolder {
                name: "Backups".into(),
                files: vec![files[1].0.into(), files[2].0.into()],
                folders: vec![],
            },
        );
    }
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        std::path::Path::new(&dir).join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let pages = common::web::start_pages().await;
    let ai = common::web::start_ai().await;
    println!("MOCK_API={}", mock.api);
    println!("MOCK_PAGES={}", pages.root);
    println!("MOCK_AI={}", ai.root);
    use std::io::Write;
    std::io::stdout().flush().unwrap();
    std::future::pending::<()>().await;
}
