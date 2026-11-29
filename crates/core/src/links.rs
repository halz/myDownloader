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
            r#"(?i)https?://(?:www\.)?(?:rapidgator\.net|rg\.to|rapidgator\.asia)/(file|folder)/([0-9a-z]+)([/.][^\s"'<>\[\]()\u{2190}-\u{21FF}\u{3000}-\u{303F}\u{FF01}-\u{FF0F}\u{FF1A}-\u{FF20}\u{FF3B}-\u{FF40}\u{FF5B}-\u{FF65}]*)?"#,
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

/// Where the file name of a link ends. The name is only a hint (the API
/// returns the real one), so this is deliberately simple:
///
/// * `.html` ends the link when what follows is not part of a name (end of
///   text, or a non-ASCII character such as the `です` in `a.rar.htmlです`);
/// * an archive extension (`.rar`, `.zip`, `.7z`) directly followed by a
///   non-ASCII character ends it too (`a.rar次のリンク`);
/// * otherwise the whole run is the name, which may be Japanese itself.
///
/// Works on `char` boundaries only, never on byte offsets.
fn trim_name(rest: &str) -> &str {
    let lower = rest.to_ascii_lowercase(); // ASCII-only: byte offsets stay valid
    let name_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
    let mut cut = rest.len();
    for (i, _) in lower.match_indices(".html") {
        let after = &rest[i + 5..];
        if after.chars().next().map(|c| !name_char(c)).unwrap_or(true) {
            cut = i;
            break;
        }
    }
    let head = &rest[..cut];
    let head_lower = &lower[..cut];
    for ext in [".rar", ".zip", ".7z"] {
        for (i, _) in head_lower.match_indices(ext) {
            let end = i + ext.len();
            if head[end..]
                .chars()
                .next()
                .map(|c| !c.is_ascii())
                .unwrap_or(false)
            {
                return &head[..end];
            }
        }
    }
    head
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
        let rest = trim_name(rest);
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

    fn first_name(t: &str) -> Option<String> {
        match extract_links(t).into_iter().next() {
            Some(ParsedLink::File { name, .. }) => name,
            _ => panic!("no file link in {t:?}"),
        }
    }

    #[test]
    fn japanese_text_next_to_links_does_not_panic() {
        let h = "0123456789abcdef0123456789abcdef";
        let cases = [
            format!("https://rapidgator.net/file/{h}/photos.zip.html"),
            format!("https://rapidgator.net/file/{h}/写真2024.zip"),
            format!("https://rapidgator.net/file/{h}/バックアップ.rar.html"),
            format!("https://rapidgator.net/file/{h}/バックアップ"),
            "こちら→https://rapidgator.net/file/12345/a.rar.htmlです".to_string(),
            "https://rapidgator.net/file/12345/a.rar。次のリンク".to_string(),
            "https://rapidgator.net/folder/777/旅行".to_string(),
            "https://rapidgator.net/file/12345/日本語".to_string(),
            "（https://rapidgator.net/file/12345.html）".to_string(),
            "「https://rapidgator.net/file/12345/あ.html」と、https://rapidgator.net/folder/9/い。"
                .to_string(),
        ];
        for c in &cases {
            assert!(!extract_links(c).is_empty(), "{c}");
        }
        assert_eq!(ids(&cases[3]), vec![format!("f{h}")]);
        assert_eq!(ids(&cases[6]), vec!["d777"]);
        assert_eq!(ids(&cases[9]), vec!["f12345", "d9"]);
    }

    #[test]
    fn link_ends_before_japanese_prose() {
        assert_eq!(
            first_name("こちら→https://rapidgator.net/file/12345/a.rar.htmlです").as_deref(),
            Some("a.rar")
        );
        assert_eq!(
            first_name("https://rapidgator.net/file/12345/a.rar。次のリンク").as_deref(),
            Some("a.rar")
        );
        assert_eq!(
            first_name("https://rapidgator.net/file/12345/a.rar次のリンク").as_deref(),
            Some("a.rar")
        );
        // A Japanese file name is kept whole.
        assert_eq!(
            first_name("https://rapidgator.net/file/12345/バックアップ.rar.html").as_deref(),
            Some("バックアップ.rar")
        );
        assert_eq!(
            first_name("https://rapidgator.net/file/12345/写真2024.zip").as_deref(),
            Some("写真2024.zip")
        );
        // ".html" inside a longer name is not a terminator.
        assert_eq!(
            first_name("https://rapidgator.net/file/12345/page.html.rar").as_deref(),
            Some("page.html.rar")
        );
    }

    #[test]
    fn percent_encoded_names_and_odd_input() {
        assert_eq!(
            first_name("https://rapidgator.net/file/12345/%E5%86%99%E7%9C%9F.zip.html").as_deref(),
            Some("写真.zip")
        );
        for t in [
            "https://rapidgator.net/file/12345/%",
            "https://rapidgator.net/file/12345/%E5%",
            "https://rapidgator.net/file/1/.html",
            "https://rapidgator.net/file/1/日.h",
        ] {
            let _ = extract_links(t);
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
