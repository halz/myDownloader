//! Recognising Rapidgator links in pasted free text.

use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedLink {
    File {
        id: String,
        url: String,
        name: Option<String>,
    },
    Folder {
        id: String,
        url: String,
    },
}

fn re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?i)https?://(?:www\.)?(?:rapidgator\.net|rg\.to|rapidgator\.asia)/(file|folder)/([0-9a-z]+)([/.][^\s"'<>\[\]()]*)?"#,
        )
        .unwrap()
    })
}

fn is_file_id(id: &str) -> bool {
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        || (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Extracts file and folder links, de-duplicated by id, in first-seen order.
pub fn extract_links(text: &str) -> Vec<ParsedLink> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for c in re().captures_iter(text) {
        let kind = c[1].to_ascii_lowercase();
        let id = &c[2];
        let rest = c.get(3).map(|m| m.as_str()).unwrap_or("");
        // Drop query/fragment and trailing sentence punctuation.
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let rest = rest.trim_end_matches(['.', ',', ';', ':', '!', '"', '\'']);
        let rest = if rest.len() >= 5 && rest[rest.len() - 5..].eq_ignore_ascii_case(".html") {
            &rest[..rest.len() - 5]
        } else {
            rest
        };
        if kind == "file" {
            if !is_file_id(id) {
                continue;
            }
            let id = id.to_ascii_lowercase();
            if !seen.insert(format!("f:{id}")) {
                continue;
            }
            let name = rest
                .strip_prefix('/')
                .map(|n| percent_decode(n.trim_matches('/')))
                .filter(|n| !n.is_empty() && !n.contains('/'));
            out.push(ParsedLink::File {
                url: format!("https://rapidgator.net/file/{id}"),
                id,
                name,
            });
        } else {
            let id = id.to_ascii_lowercase();
            if !seen.insert(format!("d:{id}")) {
                continue;
            }
            out.push(ParsedLink::Folder {
                url: format!("https://rapidgator.net/folder/{id}"),
                id,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(t: &str) -> Vec<String> {
        extract_links(t)
            .into_iter()
            .map(|l| match l {
                ParsedLink::File { id, .. } => format!("f{id}"),
                ParsedLink::Folder { id, .. } => format!("d{id}"),
            })
            .collect()
    }

    #[test]
    fn formats() {
        let h = "0123456789abcdef0123456789ABCDEF";
        let t = format!(
            "a https://rapidgator.net/file/{h}/My.File.part1.rar.html, b http://www.rg.to/file/12345 \
             c https://rapidgator.asia/file/99/x.rar [url]https://rapidgator.net/folder/777/dir.html[/url] \
             dup https://rapidgator.net/file/{}/other.html",
            h.to_lowercase()
        );
        assert_eq!(
            ids(&t),
            vec![
                format!("f{}", h.to_lowercase()),
                "f12345".into(),
                "f99".into(),
                "d777".into()
            ]
        );
        match &extract_links(&t)[0] {
            ParsedLink::File { name, .. } => assert_eq!(name.as_deref(), Some("My.File.part1.rar")),
            _ => panic!(),
        }
    }

    #[test]
    fn rejects_bad() {
        assert!(ids("https://rapidgator.net/file/abc123").is_empty());
        assert!(
            ids("https://evil.com/file/12345 https://rapidgator.net.evil.com/file/1").is_empty()
        );
        assert!(ids("ftp://rapidgator.net/file/12345").is_empty());
        assert_eq!(
            ids("(https://rapidgator.net/file/12345.html)"),
            vec!["f12345"]
        );
    }
}
