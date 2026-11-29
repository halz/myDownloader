//! The two AI protocols. Keys are only ever put into a request header; they
//! are never stored in a struct that is logged, serialised or put in an error.

use crate::types::{AiProvider, AiSettings, BookInfo};
use base64::Engine as _;
use serde_json::{json, Value};
use std::time::Duration;

pub const ANTHROPIC_VERSION: &str = "2026-10-21";
pub const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";

pub const PROMPT: &str = "This is the front cover of a Japanese book or manga volume. \
Return the title, the volume, the author and the publisher exactly as printed on the cover. \
Do not translate and do not guess: use an empty string for anything the cover does not show. \
Also return your honest confidence (0 to 1) that the title and volume are right. \
Reply with one JSON object and nothing else, with the keys \"title\", \"volume\", \"author\", \"publisher\" (strings) and \"confidence\" (a number).";

/// Two clients: system proxy settings for real hosts, none for loopback
/// (local servers such as Ollama).
#[derive(Clone)]
pub struct AiHttp {
    direct: reqwest::Client,
    proxied: reqwest::Client,
}

impl AiHttp {
    pub fn new() -> AiHttp {
        let build = |no_proxy: bool| {
            let mut b = reqwest::Client::builder()
                .user_agent(concat!("myDownloader/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(15))
                .timeout(Duration::from_secs(180))
                .redirect(reqwest::redirect::Policy::none());
            if no_proxy {
                b = b.no_proxy();
            }
            b.build().unwrap_or_default()
        };
        AiHttp {
            direct: build(true),
            proxied: build(false),
        }
    }
    fn for_url(&self, url: &str) -> &reqwest::Client {
        let local = url::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|h| matches!(h.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1"));
        if local {
            &self.direct
        } else {
            &self.proxied
        }
    }
}

impl Default for AiHttp {
    fn default() -> Self {
        Self::new()
    }
}

/// Where the requests go and how patiently.
#[derive(Clone)]
pub struct Endpoints {
    pub anthropic_base: String,
    /// Replaces the configured OpenAI-compatible base URL (debug builds).
    pub openai_override: Option<String>,
    pub retry_base: Duration,
    pub max_wait: Duration,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints {
            anthropic_base: "https://api.anthropic.com".into(),
            openai_override: None,
            retry_base: Duration::from_secs(2),
            max_wait: Duration::from_secs(60),
        }
    }
}

// ------------------------------------------------------------ model rules

/// Models that accept `output_config.effort`.
pub fn supports_effort(model: &str) -> bool {
    let exact_or_dated = |id: &str| {
        model == id
            || model
                .strip_prefix(id)
                .is_some_and(|r| r.starts_with('-') && r[1..].chars().all(|c| c.is_ascii_digit()))
    };
    model.starts_with("claude-opus-5")
        || model.starts_with("claude-sonnet-5")
        || model.starts_with("claude-fable-")
        || exact_or_dated("claude-haiku-5-5")
        || exact_or_dated("claude-opus-4-6")
        || exact_or_dated("claude-opus-4-7")
        || exact_or_dated("claude-opus-4-8")
        || exact_or_dated("claude-sonnet-4-6")
}

/// Models documented to accept `output_config.format` (structured outputs):
/// Claude Fable / Mythos 5.x, Opus 5.5, Opus 5, Opus 4.8, Sonnet 5.5,
/// Sonnet 5, Haiku 5.5, Haiku 4.5 and the older Opus 4.5 / 4.1. For every
/// other model the instruction in the prompt and a tolerant reader of the
/// reply do the work.
pub fn supports_structured_output(model: &str) -> bool {
    // an id, or the id followed by a release date (`-20251001`)
    let exact_or_dated = |id: &str| {
        model == id
            || model.strip_prefix(id).is_some_and(|r| {
                r.len() == 9 && r.starts_with('-') && r[1..].chars().all(|c| c.is_ascii_digit())
            })
    };
    let family = |p: &str| {
        model == p
            || model
                .strip_prefix(p)
                .is_some_and(|r| r.starts_with('-') && !r[1..].is_empty())
    };
    family("claude-fable-5")
        || family("claude-mythos-5")
        || [
            "claude-opus-5-5",
            "claude-opus-5",
            "claude-opus-4-8",
            "claude-sonnet-5-5",
            "claude-sonnet-5",
            "claude-haiku-5-5",
            "claude-haiku-4-5",
            "claude-opus-4-5",
            "claude-opus-4-1",
        ]
        .iter()
        .any(|id| exact_or_dated(id))
}

/// Models for which server-side fallback is requested.
pub fn uses_fallbacks(model: &str) -> bool {
    matches!(
        model,
        "claude-opus-5-5" | "claude-opus-5" | "claude-sonnet-5-5"
    ) || model.starts_with("claude-fable-")
}

pub fn book_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "title": {"type": "string", "description": "Title as printed, empty if not shown"},
            "volume": {"type": "string", "description": "Volume number or label as printed, empty if none"},
            "author": {"type": "string", "description": "Author as printed, empty if not shown"},
            "publisher": {"type": "string", "description": "Publisher as printed, empty if not shown"},
            "confidence": {"type": "number", "description": "Honest confidence from 0 to 1"}
        },
        "required": ["title", "volume", "author", "publisher", "confidence"],
        "additionalProperties": false
    })
}

/// The request body of the Anthropic Messages API. `image` is
/// `(mime, base64)`; without it a tiny text-only request (for `test_ai`).
pub fn anthropic_body(model: &str, image: Option<(&str, &str)>) -> Value {
    let mut output_config = serde_json::Map::new();
    let content = match image {
        Some((mime, data)) => {
            if supports_structured_output(model) {
                output_config.insert(
                    "format".into(),
                    json!({"type": "json_schema", "schema": book_schema()}),
                );
            }
            json!([
                {"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}},
                {"type": "text", "text": PROMPT}
            ])
        }
        None => json!([{"type": "text", "text": "Reply with the single word OK."}]),
    };
    if supports_effort(model) {
        output_config.insert("effort".into(), json!("low"));
    }
    let mut body = json!({
        "model": model,
        "max_tokens": 16000,
        "messages": [{"role": "user", "content": content}],
    });
    if !output_config.is_empty() {
        body["output_config"] = Value::Object(output_config);
    }
    if uses_fallbacks(model) {
        body["fallbacks"] = json!("default");
    }
    body
}

// ----------------------------------------------------------------- errors

struct ProvErr {
    status: Option<u16>,
    msg: String,
}

fn net_error(e: &reqwest::Error) -> ProvErr {
    let msg = if e.is_timeout() {
        "The AI service did not answer in time"
    } else if e.is_connect() {
        "Cannot connect to the AI service"
    } else {
        "The request to the AI service failed (network error)"
    };
    ProvErr {
        status: None,
        msg: msg.into(),
    }
}

/// `{"type":"error","error":{...}}` (Anthropic) or `{"error":{"message"}}` /
/// `{"error":"text"}` (OpenAI style).
fn error_message(body: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    match v.get("error")? {
        Value::String(s) => Some(s.clone()),
        e => e.get("message")?.as_str().map(str::to_string),
    }
}

/// `text` with every key in `keys` removed, and anything that looks like an
/// API key or a bearer token, capped in length. Used on everything that is
/// stored or shown from a provider's answer.
pub fn redact(text: &str, keys: &[String]) -> String {
    static R: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let shaped = R.get_or_init(|| {
        regex::Regex::new(r"(?i)(bearer\s+[A-Za-z0-9._\-]{6,}|\bsk-[A-Za-z0-9_\-]{6,}|\b(?:api[_-]?key|x-api-key)\W{1,4}[A-Za-z0-9._\-]{6,})")
            .expect("regex")
    });
    let mut out = text.to_string();
    for k in keys.iter().filter(|k| k.len() >= 4) {
        out = out.replace(k.as_str(), "[key removed]");
    }
    let out = shaped.replace_all(&out, "[key removed]").into_owned();
    if out.chars().count() > 600 {
        let cut: String = out.chars().take(600).collect();
        format!("{cut}…")
    } else {
        out
    }
}

fn api_error(label: &str, status: u16, body: &str) -> ProvErr {
    let msg = match error_message(body).filter(|m| !m.trim().is_empty()) {
        Some(m) => format!("{label} error ({status}): {}", m.trim()),
        None => format!("{label} error (HTTP {status})"),
    };
    ProvErr {
        status: Some(status),
        msg,
    }
}

fn retryable(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504 | 529)
}

/// Sends the request up to three times in total; 429 / 5xx / 529 are retried
/// after `retry-after` (or a doubling delay).
async fn send_retry(
    ep: &Endpoints,
    label: &str,
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<String, ProvErr> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let resp = build().send().await.map_err(|e| net_error(&e))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|s| s.is_finite() && *s >= 0.0)
            .map(Duration::from_secs_f64);
        let body = resp.text().await.map_err(|e| net_error(&e))?;
        if (200..300).contains(&status) {
            return Ok(body);
        }
        if retryable(status) && attempt < 3 {
            let wait = retry_after
                .unwrap_or_else(|| ep.retry_base * 2u32.pow(attempt - 1))
                .min(ep.max_wait);
            tokio::time::sleep(wait).await;
            continue;
        }
        return Err(api_error(label, status, &body));
    }
}

// ----------------------------------------------------------- JSON replies

/// The first JSON object in `text` (replies may be wrapped in prose or code
/// fences).
pub fn extract_json_object(text: &str) -> Option<Value> {
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' {
            let (mut depth, mut in_str, mut esc) = (0i32, false, false);
            for (j, &c) in b.iter().enumerate().skip(i) {
                if in_str {
                    if esc {
                        esc = false;
                    } else if c == b'\\' {
                        esc = true;
                    } else if c == b'"' {
                        in_str = false;
                    }
                    continue;
                }
                match c {
                    b'"' => in_str = true,
                    b'{' => depth += 1,
                    b'}' => {
                        depth -= 1;
                        if depth == 0 {
                            if let Ok(v @ Value::Object(_)) = serde_json::from_str(&text[i..=j]) {
                                return Some(v);
                            }
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        i += 1;
    }
    None
}

fn str_of(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub fn book_from_value(v: &Value) -> Result<BookInfo, String> {
    if !v.is_object() || v.get("title").is_none() {
        return Err("The AI's reply did not contain book details".into());
    }
    let confidence = match v.get("confidence") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
        // A server that ignores the schema may leave it out.
        _ => 0.5,
    };
    Ok(BookInfo {
        title: str_of(v, "title"),
        volume: str_of(v, "volume"),
        author: str_of(v, "author"),
        publisher: str_of(v, "publisher"),
        confidence: if confidence.is_finite() {
            confidence.clamp(0.0, 1.0)
        } else {
            0.0
        },
    })
}

// -------------------------------------------------------------- Anthropic

fn key_header(key: &str) -> Result<reqwest::header::HeaderValue, String> {
    let mut kv = reqwest::header::HeaderValue::from_str(key)
        .map_err(|_| "The Anthropic API key contains characters that cannot be sent".to_string())?;
    kv.set_sensitive(true);
    Ok(kv)
}

fn anthropic_request(
    http: &AiHttp,
    ep: &Endpoints,
    model: &str,
    key: &reqwest::header::HeaderValue,
    body: &Value,
) -> reqwest::RequestBuilder {
    let url = format!("{}/v1/messages", ep.anthropic_base.trim_end_matches('/'));
    let mut r = http
        .for_url(&url)
        .post(&url)
        .header("x-api-key", key.clone())
        .header("anthropic-version", ANTHROPIC_VERSION)
        .header("content-type", "application/json");
    if uses_fallbacks(model) {
        r = r.header("anthropic-beta", FALLBACK_BETA);
    }
    r.body(body.to_string())
}

fn anthropic_text(body: &str, need_text: bool) -> Result<String, String> {
    let v: Value = serde_json::from_str(body)
        .map_err(|_| "The AI service sent a reply that is not JSON".to_string())?;
    match v.get("stop_reason").and_then(Value::as_str) {
        Some("refusal") => {
            let cat = v
                .pointer("/stop_details/category")
                .and_then(Value::as_str)
                .unwrap_or("not given");
            return Err(format!(
                "The model declined to process this cover (category: {cat})"
            ));
        }
        Some("max_tokens") if need_text => {
            return Err("The model ran out of output space before it finished".into())
        }
        _ => {}
    }
    let text: String = v
        .get("content")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    Ok(text)
}

async fn anthropic_book(
    http: &AiHttp,
    ep: &Endpoints,
    model: &str,
    key: Option<&str>,
    mime: &str,
    data: &[u8],
) -> Result<BookInfo, String> {
    let key = key
        .filter(|k| !k.is_empty())
        .ok_or("No Anthropic API key is set. Add one in Settings.")?;
    let kv = key_header(key)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    let body = anthropic_body(model, Some((mime, &b64)));
    let text = {
        let reply = send_retry(ep, "Anthropic", || {
            anthropic_request(http, ep, model, &kv, &body)
        })
        .await
        .map_err(|e| e.msg)?;
        anthropic_text(&reply, true)?
    };
    let v: Value = serde_json::from_str(text.trim())
        .ok()
        .or_else(|| extract_json_object(&text))
        .ok_or("The AI's reply was not valid JSON")?;
    book_from_value(&v)
}

// ------------------------------------------------------ OpenAI-compatible

fn openai_base(ep: &Endpoints, s: &AiSettings) -> String {
    ep.openai_override
        .as_deref()
        .unwrap_or(&s.openai_base_url)
        .trim()
        .trim_end_matches('/')
        .to_string()
}

fn openai_url(ep: &Endpoints, s: &AiSettings) -> String {
    format!("{}/chat/completions", openai_base(ep, s))
}

/// The host the OpenAI-compatible requests go to.
pub fn openai_host(ep: &Endpoints, s: &AiSettings) -> String {
    url::Url::parse(&openai_base(ep, s))
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
        .unwrap_or_default()
}

/// Plain `http://` only for this computer and the user's own network: a key
/// and a cover image must not cross the internet in clear text.
pub fn check_transport(base: &str) -> Result<(), String> {
    let u = url::Url::parse(base)
        .map_err(|_| "AI: the service address must start with http:// or https://".to_string())?;
    match u.scheme() {
        "https" => Ok(()),
        "http" if u.host_str().is_some_and(crate::util::is_private_host) => Ok(()),
        "http" => Err("AI: a plain http:// address is only allowed for this computer or a device on your own network (for example http://localhost:11434 or http://192.168.1.20). Use https:// for any other service, otherwise the API key and the cover would travel unencrypted.".into()),
        _ => Err("AI: the service address must start with http:// or https://".into()),
    }
}

fn openai_request(
    http: &AiHttp,
    url: &str,
    key: Option<&str>,
    body: &Value,
) -> reqwest::RequestBuilder {
    let mut r = http
        .for_url(url)
        .post(url)
        .header("content-type", "application/json");
    if let Some(k) = key.filter(|k| !k.is_empty()) {
        if let Ok(mut v) = reqwest::header::HeaderValue::from_str(&format!("Bearer {k}")) {
            v.set_sensitive(true);
            r = r.header(reqwest::header::AUTHORIZATION, v);
        }
    }
    r.body(body.to_string())
}

fn openai_body(model: &str, content: Value, with_format: bool) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [{"role": "user", "content": content}],
    });
    if with_format {
        body["response_format"] = json!({
            "type": "json_schema",
            "json_schema": {"name": "book_info", "strict": true, "schema": book_schema()}
        });
    }
    body
}

fn openai_text(reply: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(reply)
        .map_err(|_| "The AI service sent a reply that is not JSON".to_string())?;
    let msg = v
        .pointer("/choices/0/message")
        .ok_or("The AI service's reply had no answer in it")?;
    if let Some(r) = msg.get("refusal").and_then(Value::as_str) {
        if !r.trim().is_empty() {
            return Err(format!(
                "The model declined to process this cover: {}",
                r.trim()
            ));
        }
    }
    match msg.get("content") {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(Value::Array(a)) => Ok(a
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("")),
        _ => Ok(String::new()),
    }
}

async fn openai_call(
    http: &AiHttp,
    ep: &Endpoints,
    s: &AiSettings,
    key: Option<&str>,
    content: Value,
) -> Result<String, String> {
    if s.openai_model.trim().is_empty() {
        return Err("Set a model name for the OpenAI-compatible service in Settings.".into());
    }
    check_transport(&openai_base(ep, s))?;
    let url = openai_url(ep, s);
    let model = s.openai_model.trim();
    let first = openai_body(model, content.clone(), true);
    let res = send_retry(ep, "AI service", || openai_request(http, &url, key, &first)).await;
    let reply = match res {
        Ok(r) => r,
        // Servers differ: one that does not know `response_format` says 400/415/422.
        Err(e) if matches!(e.status, Some(400 | 415 | 422)) => {
            let plain = openai_body(model, content, false);
            send_retry(ep, "AI service", || openai_request(http, &url, key, &plain))
                .await
                .map_err(|e| e.msg)?
        }
        Err(e) => return Err(e.msg),
    };
    openai_text(&reply)
}

async fn openai_book(
    http: &AiHttp,
    ep: &Endpoints,
    s: &AiSettings,
    key: Option<&str>,
    mime: &str,
    data: &[u8],
) -> Result<BookInfo, String> {
    let b64 = base64::engine::general_purpose::STANDARD.encode(data);
    let content = json!([
        {"type": "text", "text": PROMPT},
        {"type": "image_url", "image_url": {"url": format!("data:{mime};base64,{b64}")}}
    ]);
    let text = openai_call(http, ep, s, key, content).await?;
    let v = serde_json::from_str::<Value>(text.trim())
        .ok()
        .filter(Value::is_object)
        .or_else(|| extract_json_object(&text))
        .ok_or("The AI's reply was not valid JSON")?;
    book_from_value(&v)
}

// ------------------------------------------------------------ entry points

/// Reads a cover image with the configured provider.
pub async fn read_cover_info(
    http: &AiHttp,
    ep: &Endpoints,
    s: &AiSettings,
    key: Option<&str>,
    mime: &str,
    data: &[u8],
) -> Result<BookInfo, String> {
    match s.provider {
        AiProvider::Anthropic => {
            anthropic_book(http, ep, s.anthropic_model.trim(), key, mime, data).await
        }
        AiProvider::OpenaiCompatible => openai_book(http, ep, s, key, mime, data).await,
    }
}

/// One tiny text-only request proving endpoint, key and model.
pub async fn test_request(
    http: &AiHttp,
    ep: &Endpoints,
    s: &AiSettings,
    key: Option<&str>,
) -> Result<(), String> {
    match s.provider {
        AiProvider::Anthropic => {
            let model = s.anthropic_model.trim();
            if model.is_empty() {
                return Err("Set a Claude model name in Settings.".into());
            }
            let key = key
                .filter(|k| !k.is_empty())
                .ok_or("No Anthropic API key is set. Add one in Settings.")?;
            let kv = key_header(key)?;
            let mut body = anthropic_body(model, None);
            body["max_tokens"] = json!(1024);
            let reply = send_retry(ep, "Anthropic", || {
                anthropic_request(http, ep, model, &kv, &body)
            })
            .await
            .map_err(|e| e.msg)?;
            anthropic_text(&reply, false).map(|_| ())
        }
        AiProvider::OpenaiCompatible => {
            let content = json!("Reply with the single word OK.");
            check_transport(&openai_base(ep, s))?;
            let url = openai_url(ep, s);
            if s.openai_model.trim().is_empty() {
                return Err(
                    "Set a model name for the OpenAI-compatible service in Settings.".into(),
                );
            }
            let body = openai_body(s.openai_model.trim(), content, false);
            let reply = send_retry(ep, "AI service", || openai_request(http, &url, key, &body))
                .await
                .map_err(|e| e.msg)?;
            openai_text(&reply).map(|_| ())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_and_fallback_models() {
        for m in [
            "claude-opus-5",
            "claude-opus-5-5",
            "claude-sonnet-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-2",
            "claude-opus-4-6",
            "claude-opus-4-7",
            "claude-opus-4-8",
            "claude-sonnet-4-6",
        ] {
            assert!(supports_effort(m), "{m}");
        }
        for m in [
            "claude-sonnet-4-5",
            "claude-haiku-4-5",
            "claude-opus-4-5",
            "claude-haiku-5",
            "gpt-4o",
        ] {
            assert!(!supports_effort(m), "{m}");
        }
        for m in [
            "claude-opus-5-5",
            "claude-opus-5",
            "claude-sonnet-5-5",
            "claude-fable-5-2",
            "claude-fable-6",
        ] {
            assert!(uses_fallbacks(m), "{m}");
        }
        for m in [
            "claude-sonnet-5",
            "claude-haiku-5-5",
            "claude-opus-4-8",
            "claude-sonnet-4-6",
        ] {
            assert!(!uses_fallbacks(m), "{m}");
        }
    }

    #[test]
    fn structured_output_only_for_the_documented_models() {
        for m in [
            "claude-fable-5",
            "claude-fable-5-2",
            "claude-mythos-5-1",
            "claude-opus-5-5",
            "claude-opus-5",
            "claude-opus-4-8",
            "claude-sonnet-5-5",
            "claude-sonnet-5",
            "claude-haiku-5-5",
            "claude-haiku-4-5",
            "claude-haiku-4-5-20251001",
            "claude-opus-4-5",
            "claude-opus-4-1",
            "claude-opus-4-1-20250805",
        ] {
            assert!(supports_structured_output(m), "{m}");
        }
        for m in [
            "claude-sonnet-4-5",
            "claude-sonnet-4-6",
            "claude-opus-4-6",
            "claude-opus-4-7",
            "claude-opus-4",
            "claude-sonnet-4",
            "claude-3-5-haiku-latest",
            "claude-haiku-5",
            "claude-fable-6",
            "claude-opus-5-6",
            "gpt-4o",
            "",
        ] {
            assert!(!supports_structured_output(m), "{m}");
        }
        let b = anthropic_body("claude-sonnet-4-6", Some(("image/jpeg", "QUJD")));
        assert!(b["output_config"].get("format").is_none());
        assert!(b["messages"][0]["content"][1]["text"]
            .as_str()
            .unwrap()
            .contains("JSON"));
    }

    #[test]
    fn keys_are_removed_from_what_is_stored() {
        let keys = vec!["sk-ant-SECRET-123456".to_string()];
        let m = redact(
            "invalid x-api-key sk-ant-SECRET-123456 (Bearer abcdef123456 and sk-other-9999999)",
            &keys,
        );
        assert!(
            !m.contains("SECRET") && !m.contains("abcdef123456") && !m.contains("9999999"),
            "{m}"
        );
        assert!(m.contains("invalid x-api-key"));
        assert_eq!(redact("plain text", &keys), "plain text");
        assert!(redact(&"x".repeat(5000), &keys).chars().count() <= 601);
        // a short key is not a license to blank the message
        assert_eq!(redact("ab cd", &["ab".to_string()]), "ab cd");
    }

    #[test]
    fn plain_http_only_for_this_computer_and_the_local_network() {
        for u in [
            "https://api.openai.com/v1",
            "http://localhost:11434/v1",
            "http://127.0.0.1:1234/v1",
            "http://192.168.1.20:8080/v1",
            "http://10.0.0.5/v1",
            "http://[::1]:8000/v1",
            "http://ollama-box:11434/v1",
            "http://box.local/v1",
        ] {
            assert!(check_transport(u).is_ok(), "{u}");
        }
        for u in [
            "http://api.openai.com/v1",
            "http://8.8.8.8/v1",
            "http://example.com:11434/v1",
            "http://172.32.0.1/v1",
            "ftp://localhost/v1",
        ] {
            assert!(check_transport(u).is_err(), "{u}");
        }
        assert!(check_transport("http://example.com/v1")
            .unwrap_err()
            .contains("https://"));
    }

    #[test]
    fn body_shape() {
        let b = anthropic_body("claude-opus-5-5", Some(("image/jpeg", "QUJD")));
        assert_eq!(b["max_tokens"], 16000);
        assert_eq!(b["output_config"]["effort"], "low");
        assert_eq!(b["output_config"]["format"]["type"], "json_schema");
        assert_eq!(b["fallbacks"], "default");
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
        assert_eq!(b["messages"][0]["content"][0]["type"], "image");
        assert_eq!(
            b["messages"][0]["content"][0]["source"]["media_type"],
            "image/jpeg"
        );
        assert_eq!(b["messages"][0]["content"][1]["type"], "text");
        let b = anthropic_body("claude-sonnet-4-5", Some(("image/jpeg", "QUJD")));
        assert!(b["output_config"].get("effort").is_none());
        assert!(b.get("fallbacks").is_none());
        for k in ["temperature", "top_p", "top_k", "thinking", "tool_choice"] {
            assert!(b.get(k).is_none(), "{k}");
        }
    }

    #[test]
    fn json_in_prose() {
        let v =
            extract_json_object("Sure!\n```json\n{\"title\": \"A {x}\", \"n\": {\"a\": 1}}\n```")
                .unwrap();
        assert_eq!(v["title"], "A {x}");
        assert!(extract_json_object("no json").is_none());
        assert!(extract_json_object("{broken").is_none());
    }
}
