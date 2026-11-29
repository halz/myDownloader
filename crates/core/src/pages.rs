//! Reading link-list web pages: one plain GET, decode, collect the Rapidgator
//! links that literally appear in the HTML. No logins, cookies, scripts or
//! redirect-protector handling.

use crate::links::{extract_links, ParsedLink};
use crate::titlekey::clean_title;
use futures_util::StreamExt;
use regex::Regex;
use std::sync::OnceLock;
use std::time::Duration;

/// Largest page body that is read.
pub const MAX_BODY: usize = 4 * 1024 * 1024;
/// Redirects followed.
pub const MAX_REDIRECTS: usize = 5;
/// Page URLs read per `check_links` call.
pub const MAX_PAGES_PER_CALL: usize = 8;
/// Page URLs picked out of one text (the rest is ignored).
const MAX_PAGE_URLS: usize = 50;
/// Longest page title kept.
pub const MAX_TITLE_CHARS: usize = 300;

const RG_HOSTS: [&str; 3] = ["rapidgator.net", "rg.to", "rapidgator.asia"];

pub struct PageContent {
    pub title: String,
    pub clean_title: String,
    pub links: Vec<ParsedLink>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

pub enum PageOutcome {
    /// 304 answer to a conditional request.
    NotModified,
    Page(PageContent),
}

/// Validators from an earlier read, sent as `If-None-Match` / `If-Modified-Since`.
#[derive(Default, Clone)]
pub struct Validators {
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// Two HTTP clients: system proxy settings for real hosts, none for loopback.
#[derive(Clone)]
pub struct PageClient {
    direct: reqwest::Client,
    proxied: reqwest::Client,
}

fn build(no_proxy: bool, timeout: Duration) -> reqwest::Client {
    let mut b = reqwest::Client::builder()
        .user_agent(concat!("myDownloader/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if !matches!(attempt.url().scheme(), "http" | "https") {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }));
    if no_proxy {
        b = b.no_proxy();
    }
    b.build().unwrap_or_default()
}

impl PageClient {
    pub fn new(timeout: Duration) -> PageClient {
        PageClient {
            direct: build(true, timeout),
            proxied: build(false, timeout),
        }
    }

    fn for_url(&self, u: &url::Url) -> &reqwest::Client {
        match u.host_str() {
            Some("localhost") | Some("127.0.0.1") | Some("[::1]") | Some("::1") => &self.direct,
            _ => &self.proxied,
        }
    }
}

fn is_rapidgator_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    let h = h.strip_prefix("www.").unwrap_or(&h);
    RG_HOSTS.contains(&h)
}

/// The http(s) URLs of `text` that are not Rapidgator links, in order,
/// without duplicates.
pub fn page_urls(text: &str) -> Vec<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(r#"(?i)https?://[^\s<>"'\[\]()\u{3000}-\u{303F}\u{FF08}\u{FF09}]+"#).unwrap()
    });
    let mut out: Vec<String> = vec![];
    let mut seen: std::collections::HashSet<String> = Default::default();
    for m in r.find_iter(text) {
        if out.len() >= MAX_PAGE_URLS {
            break;
        }
        let u = m
            .as_str()
            .trim_end_matches(['.', ',', ';', ':', '!', '?', '、', '。']);
        let Ok(parsed) = url::Url::parse(u) else {
            continue;
        };
        let Some(host) = parsed.host_str() else {
            continue;
        };
        if is_rapidgator_host(host) {
            continue;
        }
        if seen.insert(u.to_string()) {
            out.push(u.to_string());
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(r"&(#[xX][0-9a-fA-F]{1,6}|#[0-9]{1,7}|[a-zA-Z]{2,8});").unwrap()
    });
    r.replace_all(s, |c: &regex::Captures<'_>| {
        let e = &c[1];
        let ch = if let Some(h) = e.strip_prefix("#x").or_else(|| e.strip_prefix("#X")) {
            u32::from_str_radix(h, 16).ok().and_then(char::from_u32)
        } else if let Some(d) = e.strip_prefix('#') {
            d.parse::<u32>().ok().and_then(char::from_u32)
        } else {
            match e {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ => None,
            }
        };
        match ch {
            Some(ch) => ch.to_string(),
            None => c[0].to_string(),
        }
    })
    .into_owned()
}

fn header_charset(content_type: &str) -> Option<&'static encoding_rs::Encoding> {
    let lower = content_type.to_ascii_lowercase();
    let i = lower.find("charset=")?;
    let v = lower[i + 8..]
        .split(';')
        .next()?
        .trim()
        .trim_matches(['"', '\'']);
    encoding_rs::Encoding::for_label(v.as_bytes())
}

fn meta_charset(bytes: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    static R: OnceLock<regex::bytes::Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        regex::bytes::Regex::new(r#"(?i)charset\s*=\s*["']?\s*([a-zA-Z0-9_:.\-]+)"#).unwrap()
    });
    let head = &bytes[..bytes.len().min(4096)];
    r.captures(head)
        .and_then(|c| encoding_rs::Encoding::for_label(&c[1]))
}

/// Header charset, then BOM (handled by the decoder), then `<meta>`, then UTF-8.
pub fn decode_html(bytes: &[u8], content_type: &str) -> String {
    let enc = header_charset(content_type)
        .or_else(|| meta_charset(bytes))
        .unwrap_or(encoding_rs::UTF_8);
    // `decode` honours a byte order mark over `enc`.
    enc.decode(bytes).0.into_owned()
}

fn title_of(html: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());
    match r.captures(html) {
        Some(c) => {
            // a title longer than any real one is cut before it is handled
            let raw: String = c[1].chars().take(MAX_TITLE_CHARS * 4).collect();
            decode_entities(&raw)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(MAX_TITLE_CHARS)
                .collect()
        }
        None => String::new(),
    }
}

fn http_error(status: reqwest::StatusCode) -> String {
    let hint = match status.as_u16() {
        401 | 403 => " (the page needs a login or blocks this app, which is not supported)",
        404 | 410 => " (the page does not exist)",
        429 => " (too many requests, try again later)",
        _ => "",
    };
    format!("The page answered with HTTP {}{hint}", status.as_u16())
}

fn net_error(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "The page did not answer in time".into()
    } else if e.is_redirect() {
        format!("Too many redirects (more than {MAX_REDIRECTS})")
    } else if e.is_connect() {
        "Cannot connect to the page".into()
    } else {
        "The page could not be read (network error)".into()
    }
}

/// Reads one page. `Err` is a readable message for `PageInfo.error`.
pub async fn fetch_page(
    client: &PageClient,
    page_url: &str,
    validators: Option<&Validators>,
) -> Result<PageOutcome, String> {
    let u = url::Url::parse(page_url).map_err(|_| "This is not a valid web address".to_string())?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return Err("Only http and https addresses can be read".into());
    }
    let mut req = client.for_url(&u).get(u.clone());
    if let Some(v) = validators {
        if let Some(e) = &v.etag {
            req = req.header(reqwest::header::IF_NONE_MATCH, e);
        }
        if let Some(m) = &v.last_modified {
            req = req.header(reqwest::header::IF_MODIFIED_SINCE, m);
        }
    }
    let resp = req.send().await.map_err(|e| net_error(&e))?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_MODIFIED && validators.is_some() {
        return Ok(PageOutcome::NotModified);
    }
    if !status.is_success() {
        return Err(http_error(status));
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !mime.is_empty() && !(mime.starts_with("text/") || mime == "application/xhtml+xml") {
        return Err(format!("This is not a web page (content type {mime})"));
    }
    if resp.content_length().is_some_and(|n| n as usize > MAX_BODY) {
        return Err(format!(
            "The page is larger than {} MiB and was not read",
            MAX_BODY / 1024 / 1024
        ));
    }
    let hdr = |name| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let etag = hdr(reqwest::header::ETAG);
    let last_modified = hdr(reqwest::header::LAST_MODIFIED);
    let mut body: Vec<u8> = vec![];
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| net_error(&e))?;
        if body.len() + chunk.len() > MAX_BODY {
            return Err(format!(
                "The page is larger than {} MiB and was not read",
                MAX_BODY / 1024 / 1024
            ));
        }
        body.extend_from_slice(&chunk);
    }
    // Up to 4 MiB of text to decode and scan: not on a runtime thread.
    tokio::task::spawn_blocking(move || {
        let html = decode_html(&body, &content_type);
        let title = title_of(&html);
        let links = extract_links(&decode_entities(&html));
        PageContent {
            clean_title: clean_title(&title),
            title,
            links,
            etag,
            last_modified,
        }
    })
    .await
    .map(PageOutcome::Page)
    .map_err(|_| "The page could not be read (internal error)".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_in_text() {
        let t = "see https://scans.example.net/list/1. and (https://a.example/x?y=1&z=2) \
                 https://rapidgator.net/file/0123456789abcdef0123456789abcdef \
                 https://www.rg.to/folder/123 ftp://x.example/a https://scans.example.net/list/1";
        assert_eq!(
            page_urls(t),
            vec![
                "https://scans.example.net/list/1".to_string(),
                "https://a.example/x?y=1&z=2".to_string()
            ]
        );
    }

    #[test]
    fn entities() {
        assert_eq!(
            decode_entities("a&amp;b &#12354; &#x3042; &lt;&nbsp;&bogus;"),
            "a&b あ あ < &bogus;"
        );
    }

    #[test]
    fn charsets() {
        let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode("<title>日本語</title>");
        assert!(decode_html(&sjis, "text/html; charset=Shift_JIS").contains("日本語"));
        let mut meta =
            b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=EUC-JP\">".to_vec();
        let (eu, _, _) = encoding_rs::EUC_JP.encode("日本語");
        meta.extend_from_slice(&eu);
        assert!(decode_html(&meta, "text/html").contains("日本語"));
        let m5 = [b"<meta charset=\"shift_jis\">".as_slice(), &sjis].concat();
        assert!(decode_html(&m5, "").contains("日本語"));
        // header wins over meta
        assert!(decode_html(
            "<meta charset=\"shift_jis\">あ".as_bytes(),
            "text/html; charset=utf-8"
        )
        .contains('あ'));
        // BOM
        let bom = [&[0xEF, 0xBB, 0xBF][..], "あ".as_bytes()].concat();
        assert_eq!(decode_html(&bom, "text/html; charset=shift_jis"), "あ");
    }

    #[test]
    fn title() {
        assert_eq!(
            title_of("<TITLE>\n Sample &amp; Saga \n 第1巻</title>"),
            "Sample & Saga 第1巻"
        );
        assert_eq!(title_of("<p>x"), "");
    }
}
