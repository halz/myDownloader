//! Small helpers: tolerant serde deserializers, path sanitising, formatting.

use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ------------------------------------------------------ tolerant serde

fn val_to_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => {
            let t = s.trim();
            t.parse::<i64>()
                .ok()
                .or_else(|| t.parse::<f64>().ok().map(|f| f as i64))
        }
        Value::Bool(b) => Some(*b as i64),
        _ => None,
    }
}

/// Number, numeric string, or null/garbage -> `None`.
pub fn de_opt_i64<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    Ok(val_to_i64(&Value::deserialize(d)?))
}

/// Number, numeric string, or null/garbage -> 0.
pub fn de_i64<'de, D: Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    Ok(val_to_i64(&Value::deserialize(d)?).unwrap_or(0))
}

/// Like [`de_i64`] but never negative.
pub fn de_u64<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    Ok(val_to_i64(&Value::deserialize(d)?).unwrap_or(0).max(0) as u64)
}

fn val_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// String or number (ids) -> String; null -> "".
pub fn de_string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(val_to_string(&Value::deserialize(d)?).unwrap_or_default())
}

/// String or number -> Some; null / empty -> None.
pub fn de_opt_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(val_to_string(&Value::deserialize(d)?).filter(|s| !s.is_empty()))
}

/// bool, 0/1, "1"/"true"/"yes" -> bool.
pub fn de_bool<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::Bool(b) => b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::String(s) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "y" | "on"
        ),
        _ => false,
    })
}

// ------------------------------------------------------ path safety

const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Makes one path component safe on Windows, macOS and Linux.
pub fn sanitize_component(input: &str) -> String {
    let mut s: String = input
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if (c as u32) < 32 || c == '\u{7f}' => '_',
            c => c,
        })
        .collect();
    // Windows silently strips trailing dots and spaces.
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    let s = s.trim_start().to_string();
    if s.is_empty() {
        return "_".into();
    }
    // Reserved device names, with or without extension ("con.txt").
    let stem = s.split('.').next().unwrap_or("").trim_end();
    let mut s = if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        format!("_{s}")
    } else {
        s
    };
    // Keep well below the 255 byte limit of common file systems.
    if s.len() > 200 {
        let (base, ext) = match s.rfind('.') {
            Some(i) if s.len() - i <= 16 => (s[..i].to_string(), s[i..].to_string()),
            _ => (s.clone(), String::new()),
        };
        let mut cut = 200usize.saturating_sub(ext.len()).min(base.len());
        while !base.is_char_boundary(cut) {
            cut -= 1;
        }
        s = format!("{}{}", &base[..cut], ext);
    }
    s
}

/// Splits a remote relative directory into safe components. Empty segments,
/// `.` and `..` are dropped; absolute prefixes cannot survive.
pub fn sanitize_rel_dir(input: &str) -> Vec<String> {
    input
        .split(['/', '\\'])
        .map(str::trim)
        .filter(|c| !c.is_empty() && *c != "." && *c != "..")
        .map(sanitize_component)
        .collect()
}

/// `<dest>/<relativeDir>/<name>`, guaranteed to stay below `dest`.
pub fn safe_join(dest: &Path, relative_dir: &str, name: &str) -> PathBuf {
    let mut p = dest.to_path_buf();
    for c in sanitize_rel_dir(relative_dir) {
        p.push(c);
    }
    p.push(sanitize_component(name));
    debug_assert!(is_within(&p, dest));
    p
}

/// Lexical containment check (no `..`, no re-rooting).
pub fn is_within(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
        && path
            .components()
            .all(|c| !matches!(c, Component::ParentDir | Component::CurDir))
}

/// Replaces every `http(s)://...` in `s` with a placeholder. Network errors
/// quote the request URL; for downloads that URL is a temporary secret that
/// must not end up in the database, the UI or logs.
pub fn redact_urls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    loop {
        let lower = rest.to_ascii_lowercase();
        let pos = match (lower.find("http://"), lower.find("https://")) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        let Some(i) = pos else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')'))
            .unwrap_or(tail.len());
        out.push_str("[link removed]");
        rest = &tail[end..];
    }
}

pub fn fmt_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_components() {
        assert_eq!(sanitize_component("a/b\\c:d"), "a_b_c_d");
        assert_eq!(sanitize_component(".."), "_");
        assert_eq!(sanitize_component("con.txt"), "_con.txt");
        assert_eq!(sanitize_component("name. "), "name");
        assert_eq!(sanitize_component(""), "_");
    }

    #[test]
    fn rel_dir_cannot_escape() {
        let p = safe_join(Path::new("/dl"), "../../etc/./C:\\x//", "../passwd");
        assert!(p.starts_with("/dl"));
        assert!(p.components().all(|c| c != Component::ParentDir));
        assert_eq!(p, Path::new("/dl/etc/C_/x/.._passwd"));
    }

    #[test]
    fn urls_are_redacted() {
        let e = "error sending request for url (https://dl.example.net/abc/SECRET?k=1): connection refused";
        let r = redact_urls(e);
        assert!(!r.contains("SECRET") && !r.contains("example"), "{r}");
        assert!(r.contains("connection refused"));
        assert_eq!(redact_urls("no link, 日本語"), "no link, 日本語");
        assert_eq!(
            redact_urls("a http://x/y b HTTPS://z/w"),
            "a [link removed] b [link removed]"
        );
    }

    #[test]
    fn tolerant_numbers() {
        #[derive(Deserialize)]
        struct T {
            #[serde(default, deserialize_with = "de_opt_i64")]
            a: Option<i64>,
            #[serde(default, deserialize_with = "de_u64")]
            b: u64,
            #[serde(default, deserialize_with = "de_string")]
            c: String,
        }
        let t: T = serde_json::from_str(r#"{"a":"4398046511104","b":null,"c":12}"#).unwrap();
        assert_eq!((t.a, t.b, t.c.as_str()), (Some(4398046511104), 0, "12"));
        let t: T = serde_json::from_str(r#"{"a":null,"b":"7"}"#).unwrap();
        assert_eq!((t.a, t.b, t.c.as_str()), (None, 7, ""));
    }
}
