//! Reading link-list web pages: one plain GET, decode, collect the Rapidgator
//! links that literally appear in the HTML. No logins, cookies, scripts or
//! redirect-protector handling.

use crate::links::{extract_links, ParsedLink};
use crate::titlekey::clean_title;
use futures_util::StreamExt;
use regex::Regex;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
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

/// The one error for a page that is refused because of where it is: it says
/// nothing about whether anything listens there.
pub const BLOCKED_PAGE: &str = "This page cannot be read (internal address)";

/// Marks a refusal inside reqwest's error chain.
#[derive(Debug)]
struct Blocked;

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("internal address")
    }
}

impl std::error::Error for Blocked {}

fn is_blocked(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur: Option<&(dyn std::error::Error + 'static)> = Some(e);
    while let Some(x) = cur {
        if x.is::<Blocked>() {
            return true;
        }
        cur = x.source();
    }
    false
}

/// Is `ip` a public address? Loopback, private (RFC 1918), link-local, CGNAT
/// (100.64/10, also the tailnet), unique-local and link-local IPv6,
/// unspecified, multicast, broadcast, documentation and other reserved
/// ranges are not. IPv4 inside IPv6 (mapped, NAT64, 6to4) is judged by the
/// IPv4 address.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => public_v4(v),
        IpAddr::V6(v) => public_v6(v),
    }
}

fn public_v4(v: Ipv4Addr) -> bool {
    let o = v.octets();
    !(v.is_unspecified()
        || v.is_loopback()
        || v.is_private()
        || v.is_link_local()
        || v.is_broadcast()
        || v.is_multicast()
        || v.is_documentation()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xC0) == 64) // 100.64.0.0/10
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24
        || (o[0] == 198 && (o[1] & 0xFE) == 18) // 198.18.0.0/15
        || o[0] >= 240) // reserved
}

fn public_v6(v: Ipv6Addr) -> bool {
    let s = v.segments();
    if let Some(m) = v.to_ipv4_mapped() {
        return public_v4(m);
    }
    // 64:ff9b::/96 (NAT64) and 2002::/16 (6to4) carry an IPv4 address.
    if s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0, 0, 0, 0] {
        return public_v4(Ipv4Addr::new(
            (s[6] >> 8) as u8,
            s[6] as u8,
            (s[7] >> 8) as u8,
            s[7] as u8,
        ));
    }
    // 64:ff9b:1::/48 (local-use NAT64) and 2001::/32 (Teredo) hide an IPv4
    // address that cannot be told from the address itself: not public.
    if (s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1) || (s[0] == 0x2001 && s[1] == 0) {
        return false;
    }
    if s[0] == 0x2002 {
        return public_v4(Ipv4Addr::new(
            (s[1] >> 8) as u8,
            s[1] as u8,
            (s[2] >> 8) as u8,
            s[2] as u8,
        ));
    }
    !(v.is_unspecified()
        || v.is_loopback()
        || v.is_multicast()
        || (s[0] & 0xFE00) == 0xFC00 // fc00::/7 unique local
        || (s[0] & 0xFFC0) == 0xFE80 // fe80::/10 link-local
        || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
        || s[0] == 0
        || (s[0] == 0x100 && s[1..4] == [0, 0, 0])) // discard prefix
}

/// Resolves names for the restricted client and keeps only public addresses:
/// what a name really points to is checked when the connection is made, so
/// a name that points inward (or flips between answers) is refused too.
struct PublicOnly {
    allow_loopback: bool,
}

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let allow = self.allow_loopback;
        let host = name.as_str().to_string();
        Box::pin(async move {
            let found = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;
            let ok: Vec<SocketAddr> = found.filter(|a| addr_allowed(a.ip(), allow)).collect();
            if ok.is_empty() {
                return Err(Box::new(Blocked) as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(ok.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

fn addr_allowed(ip: IpAddr, allow_loopback: bool) -> bool {
    is_public_ip(ip) || (allow_loopback && ip.is_loopback())
}

/// A URL whose host is an address (or `localhost`) that is not public.
fn literal_blocked(u: &url::Url, allow_loopback: bool) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(a)) => !addr_allowed(IpAddr::V4(a), allow_loopback),
        Some(url::Host::Ipv6(a)) => !addr_allowed(IpAddr::V6(a), allow_loopback),
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.').to_ascii_lowercase();
            !allow_loopback && (d == "localhost" || d.ends_with(".localhost"))
        }
        None => true,
    }
}

/// Three HTTP clients: system proxy settings for real hosts, none for
/// loopback, and one for pages read on behalf of someone else (a remote
/// controller, the browser extension): public addresses only, no proxy.
#[derive(Clone)]
pub struct PageClient {
    direct: reqwest::Client,
    proxied: reqwest::Client,
    restricted: reqwest::Client,
    /// Test switch: the restricted client may reach loopback.
    allow_loopback: bool,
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

fn build_restricted(timeout: Duration, allow_loopback: bool) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(concat!("myDownloader/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        // A proxy would resolve the name where this PC cannot check it.
        .no_proxy()
        .dns_resolver(Arc::new(PublicOnly { allow_loopback }))
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else if !matches!(attempt.url().scheme(), "http" | "https") {
                attempt.stop()
            } else if literal_blocked(attempt.url(), allow_loopback) {
                attempt.error(Blocked)
            } else {
                attempt.follow()
            }
        }))
        .build()
        .unwrap_or_default()
}

impl PageClient {
    /// `allow_loopback`: for tests and debug builds only, see
    /// `CoreConfig::pages_allow_loopback`.
    pub fn new(timeout: Duration, allow_loopback: bool) -> PageClient {
        PageClient {
            direct: build(true, timeout),
            proxied: build(false, timeout),
            restricted: build_restricted(timeout, allow_loopback),
            allow_loopback,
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

/// Reads one page. `restricted`: on behalf of a remote controller or the
/// browser extension, so only public addresses are read (every redirect and
/// every address the name resolves to is checked). `Err` is a readable
/// message for `PageInfo.error`.
pub async fn fetch_page_as(
    client: &PageClient,
    page_url: &str,
    validators: Option<&Validators>,
    restricted: bool,
) -> Result<PageOutcome, String> {
    let u = url::Url::parse(page_url).map_err(|_| "This is not a valid web address".to_string())?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
        return Err("Only http and https addresses can be read".into());
    }
    if restricted && literal_blocked(&u, client.allow_loopback) {
        return Err(BLOCKED_PAGE.into());
    }
    let http = if restricted {
        &client.restricted
    } else {
        client.for_url(&u)
    };
    let mut req = http.get(u.clone());
    if let Some(v) = validators {
        if let Some(e) = &v.etag {
            req = req.header(reqwest::header::IF_NONE_MATCH, e);
        }
        if let Some(m) = &v.last_modified {
            req = req.header(reqwest::header::IF_MODIFIED_SINCE, m);
        }
    }
    let resp = req.send().await.map_err(|e| {
        if restricted && is_blocked(&e) {
            BLOCKED_PAGE.to_string()
        } else {
            net_error(&e)
        }
    })?;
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
    fn only_public_addresses_pass() {
        for ok in [
            "8.8.8.8",
            "93.184.216.34",
            "1.1.1.1",
            "2606:4700:4700::1111",
            "::ffff:8.8.8.8",
            "2001:4860:4860::8888",
        ] {
            assert!(is_public_ip(ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "127.0.0.1",
            "127.1.2.3",
            "10.0.0.1",
            "172.16.5.5",
            "172.31.255.255",
            "192.168.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "239.255.255.250",
            "192.0.2.1",
            "198.51.100.7",
            "203.0.113.9",
            "198.18.0.1",
            "240.0.0.1",
            "::",
            "::1",
            "fc00::1",
            "fd7a:115c:a1e0::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.1.1.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "64:ff9b::a00:1",
            "64:ff9b:1::1",
            "2001::1",
            "2001:0:4136:e378:8000:63bf:3fff:fdd2",
            "2002:7f00:1::1",
            "2002:c0a8:101::1",
            "2001:db8::1",
        ] {
            assert!(!is_public_ip(bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn literal_hosts_are_judged_by_address() {
        let u = |s: &str| url::Url::parse(s).unwrap();
        for bad in [
            "http://127.0.0.1/",
            "http://localhost/",
            "http://LOCALHOST./x",
            "http://a.localhost/",
            "http://[::1]/",
            "http://10.1.1.1:8080/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://127.1/",
            "http://[::ffff:7f00:1]/",
        ] {
            assert!(literal_blocked(&u(bad), false), "{bad}");
        }
        assert!(!literal_blocked(&u("http://example.com/"), false));
        assert!(!literal_blocked(&u("https://8.8.8.8/"), false));
        assert!(
            !literal_blocked(&u("http://127.0.0.1/"), true),
            "the test switch"
        );
    }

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
