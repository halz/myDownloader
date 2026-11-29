//! Work title and volume parsed from a file name or page title.
//!
//! `title_key("[Author] Sample Saga 第03巻 [Raw].zip")` gives title
//! `Sample Saga`, volume `3`. Two names denote the same thing when their keys
//! are equal under [`keys_equal`] (titles compared after case, width,
//! whitespace and punctuation folding; volumes compared as normalised text).

use crate::types::TitleKey;
use regex::Regex;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

const TAGS: [&str; 10] = [
    "raw", "zip", "rar", "7z", "cbz", "cbr", "pdf", "epub", "dl", "scan",
];

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("valid regex"))
}

fn split_ext_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        r"(?i)(\.part\d+)?\.(zip|cbz|rar|cbr|7z|cb7|pdf|epub|tar|gz|tgz|bz2|xz|lzh)(\.\d{2,4})?$|\.[rz]\d{2}$|\.\d{3}$",
    )
}

/// Characters of a "digit run" in a volume expression, after NFKC.
const RANGE_SEP: &str = r"[-~〜–—]";

fn vol_kanji_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        &format!(r"第\s*(\d+)(?:\s*{RANGE_SEP}\s*(\d+))?\s*(?:巻|話|集|冊)?"),
    )
}
fn vol_kan_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        &format!(r"(\d+)(?:\s*{RANGE_SEP}\s*(\d+))?\s*(?:巻|冊)"),
    )
}
fn vol_latin_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        &format!(
            r"(?i)(?:^|[^a-z0-9])((?:vol(?:ume)?\.?|v)\s*(\d+)(?:\s*{RANGE_SEP}\s*(?:vol(?:ume)?\.?|v)?\s*(\d+))?)"
        ),
    )
}
fn vol_hash_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"#\s*(\d+)(?:\s*-\s*(\d+))?")
}
fn vol_trailing_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        &format!(r"(?:^|[^0-9])(\d{{1,3}})(?:\s*{RANGE_SEP}\s*(\d{{1,3}}))?\s*$"),
    )
}

fn norm_num(s: &str) -> String {
    let t = s.trim_start_matches('0');
    if t.is_empty() {
        "0".to_string()
    } else {
        t.to_string()
    }
}

fn vol_string(a: &str, b: Option<&str>) -> String {
    match b {
        Some(b) => {
            let (a, b) = (norm_num(a), norm_num(b));
            if a == b {
                a
            } else {
                format!("{a}-{b}")
            }
        }
        None => norm_num(a),
    }
}

const BRACKETS: [(char, char); 9] = [
    ('[', ']'),
    ('(', ')'),
    ('{', '}'),
    ('【', '】'),
    ('「', '」'),
    ('『', '』'),
    ('〈', '〉'),
    ('《', '》'),
    ('〔', '〕'),
];

/// Splits `s` into the text outside brackets (brackets replaced by a space)
/// and the contents of the bracket groups.
fn strip_brackets(s: &str) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut groups = vec![];
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some((_, close)) = BRACKETS.iter().find(|(o, _)| *o == c) {
            // find the matching close (nesting of the same kind counted)
            let mut depth = 0;
            let mut j = i;
            let mut end = None;
            while j < chars.len() {
                if chars[j] == c {
                    depth += 1;
                } else if chars[j] == *close {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(j);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(e) = end {
                groups.push(chars[i + 1..e].iter().collect());
                out.push(' ');
                i = e + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    (out, groups)
}

fn strip_tags(s: &str) -> String {
    // 'DL版' and friends first (CJK next to the ASCII letters).
    let s = s
        .replace("DL版", " ")
        .replace("dl版", " ")
        .replace("Dl版", " ");
    let mut out = String::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut String| {
        if run.is_empty() {
            return;
        }
        if TAGS.contains(&run.to_ascii_lowercase().as_str()) {
            out.push(' ');
        } else {
            out.push_str(run);
        }
        run.clear();
    };
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            run.push(c);
        } else {
            flush(&mut run, &mut out);
            out.push(c);
        }
    }
    flush(&mut run, &mut out);
    out
}

/// Finds the volume expression; returns (volume, string with it removed).
fn take_volume(s: &str) -> (String, String) {
    let cut = |start: usize, end: usize| format!("{} {}", &s[..start], &s[end..]);
    // 1. 第N巻
    if let Some(c) = vol_kanji_re().captures_iter(s).last() {
        let m = c.get(0).expect("match");
        return (
            vol_string(&c[1], c.get(2).map(|x| x.as_str())),
            cut(m.start(), m.end()),
        );
    }
    // 2. N巻
    if let Some(c) = vol_kan_re().captures_iter(s).last() {
        let m = c.get(0).expect("match");
        return (
            vol_string(&c[1], c.get(2).map(|x| x.as_str())),
            cut(m.start(), m.end()),
        );
    }
    // 3. v03 / vol.3
    if let Some(c) = vol_latin_re().captures_iter(s).last() {
        let m = c.get(1).expect("group");
        return (
            vol_string(&c[2], c.get(3).map(|x| x.as_str())),
            cut(m.start(), m.end()),
        );
    }
    // 4. #3
    if let Some(c) = vol_hash_re().captures_iter(s).last() {
        let m = c.get(0).expect("match");
        return (
            vol_string(&c[1], c.get(2).map(|x| x.as_str())),
            cut(m.start(), m.end()),
        );
    }
    // 5. a trailing number, only when something else is left
    if let Some(c) = vol_trailing_re().captures(s.trim_end()) {
        let g = c.get(1).expect("group");
        let t = s.trim_end();
        let head = &t[..g.start()];
        let has_text = head.chars().any(|ch| ch.is_alphabetic());
        if has_text {
            return (
                vol_string(&c[1], c.get(2).map(|x| x.as_str())),
                head.to_string(),
            );
        }
    }
    (String::new(), s.to_string())
}

fn tidy(s: &str) -> String {
    let collapsed: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '-' | '_' | '.' | ',' | '~' | '〜' | '・' | '/' | ':' | ';' | '|' | '+' | '='
                )
        })
        .to_string()
}

fn strip_extension(name: &str) -> String {
    let mut s = name.trim().to_string();
    // A couple of passes: `x.part01.rar`, `x.7z.001`.
    for _ in 0..3 {
        let next = split_ext_re().replace(&s, "").into_owned();
        if next == s || next.is_empty() {
            break;
        }
        s = next;
    }
    s
}

struct Parsed {
    title: String,
    volume: String,
}

fn parse(name: &str) -> Parsed {
    let nfkc: String = name.nfkc().collect();
    let s = strip_extension(&nfkc);
    let (outside, groups) = strip_brackets(&s);
    let base = if outside.trim().is_empty() {
        // The whole name is bracketed: use the contents.
        groups.join(" ")
    } else {
        outside
    };
    let base = strip_tags(&base);
    let (mut volume, rest) = take_volume(&base);
    if volume.is_empty() {
        // A volume given in a bracket, e.g. `Title [v03]` or `Title (3巻)`.
        for g in &groups {
            let g = strip_tags(g);
            let t = g.trim();
            let (v, left) = take_volume(t);
            if !v.is_empty() && tidy(&left).is_empty() && !t.chars().all(|c| c.is_ascii_digit()) {
                volume = v;
                break;
            }
        }
    }
    Parsed {
        title: tidy(&rest),
        volume,
    }
}

/// A volume as printed (`第３巻`, `vol.03`, `1-10`) in the normal form
/// (`3`, `3`, `1-10`); text without a number is returned trimmed.
pub fn normalize_volume(s: &str) -> String {
    let n: String = s.nfkc().collect();
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(&format!(r"(\d+)(?:\s*{RANGE_SEP}\s*(\d+))?")).expect("valid regex")
    });
    match r.captures(&n) {
        Some(c) => vol_string(&c[1], c.get(2).map(|x| x.as_str())),
        None => n.trim().to_string(),
    }
}

/// `3` -> `03`, `1-10` -> `01-10`; anything else unchanged.
pub fn pad_volume(v: &str) -> String {
    let pad = |p: &str| {
        if p.len() == 1 && p.bytes().all(|b| b.is_ascii_digit()) {
            format!("0{p}")
        } else {
            p.to_string()
        }
    };
    v.split('-').map(pad).collect::<Vec<_>>().join("-")
}

/// Folds a title for comparison: NFKC, lower case, only letters and digits.
pub fn fold(s: &str) -> String {
    s.nfkc()
        .collect::<String>()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

/// The key of a file or folder name; `None` when nothing is left of the
/// title (e.g. the name was only a number or a tag).
pub fn title_key(name: &str) -> Option<TitleKey> {
    let p = parse(name);
    if fold(&p.title).is_empty() {
        return None;
    }
    Some(TitleKey {
        title: p.title,
        volume: p.volume,
    })
}

/// A page title with volume numbers, format tags and bracketed remarks
/// removed. Falls back to the tidied original when nothing is left.
pub fn clean_title(page_title: &str) -> String {
    let p = parse(page_title);
    if fold(&p.title).is_empty() {
        tidy(&page_title.nfkc().collect::<String>())
    } else {
        p.title
    }
}

pub fn keys_equal(a: &TitleKey, b: &TitleKey) -> bool {
    a.volume == b.volume && fold(&a.title) == fold(&b.title)
}

/// Hashable form of a key for set lookups.
pub fn key_id(k: &TitleKey) -> (String, String) {
    (fold(&k.title), k.volume.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(name: &str) -> (String, String) {
        let t = title_key(name).unwrap_or_else(|| panic!("no key for {name}"));
        (t.title, t.volume)
    }
    fn same(a: &str, b: &str) -> bool {
        match (title_key(a), title_key(b)) {
            (Some(x), Some(y)) => keys_equal(&x, &y),
            _ => false,
        }
    }

    #[test]
    fn parses_volume_forms() {
        assert_eq!(
            k("Sample Saga 第3巻.zip"),
            ("Sample Saga".into(), "3".into())
        );
        assert_eq!(k("Sample Saga 3巻.rar"), ("Sample Saga".into(), "3".into()));
        assert_eq!(k("Sample Saga v03.cbz"), ("Sample Saga".into(), "3".into()));
        assert_eq!(
            k("Sample Saga Vol.12.zip"),
            ("Sample Saga".into(), "12".into())
        );
        assert_eq!(k("Sample Saga vol 7"), ("Sample Saga".into(), "7".into()));
        assert_eq!(k("Sample Saga #5.zip"), ("Sample Saga".into(), "5".into()));
        assert_eq!(
            k("Sample Saga 第01-10巻.zip"),
            ("Sample Saga".into(), "1-10".into())
        );
        assert_eq!(
            k("Sample Saga 1〜10巻"),
            ("Sample Saga".into(), "1-10".into())
        );
        assert_eq!(k("Sample Saga 08.zip"), ("Sample Saga".into(), "8".into()));
        assert_eq!(
            k("Sample Saga 第３巻.zip"),
            ("Sample Saga".into(), "3".into())
        );
        assert_eq!(
            k("サンプル物語 第１０巻"),
            ("サンプル物語".into(), "10".into())
        );
        assert_eq!(k("サンプル物語3"), ("サンプル物語".into(), "3".into()));
        assert_eq!(k("Sample Saga"), ("Sample Saga".into(), "".into()));
    }

    #[test]
    fn strips_brackets_and_tags() {
        assert_eq!(
            k("[Some Author] Sample Saga 第03巻 [Raw].zip"),
            ("Sample Saga".into(), "3".into())
        );
        assert_eq!(
            k("【DL版】Sample Saga 第2巻 (一般コミック) [zip].zip"),
            ("Sample Saga".into(), "2".into())
        );
        assert_eq!(
            k("［Author］Sample Saga　第2巻［rar］.rar"),
            ("Sample Saga".into(), "2".into())
        );
        assert_eq!(
            k("Sample Saga 4 DL版.zip"),
            ("Sample Saga".into(), "4".into())
        );
        assert_eq!(
            k("Sample Saga Raw 5.rar"),
            ("Sample Saga".into(), "5".into())
        );
        assert_eq!(
            k("Sample Saga 第6巻.part01.rar"),
            ("Sample Saga".into(), "6".into())
        );
        assert_eq!(
            k("Sample Saga 第6巻.7z.001"),
            ("Sample Saga".into(), "6".into())
        );
        assert_eq!(k("Sample Saga [v03]"), ("Sample Saga".into(), "3".into()));
    }

    #[test]
    fn equal_keys() {
        assert!(same("Sample Saga 第03巻 [Raw].zip", "Sample Saga v3.cbz"));
        assert!(same("sample saga 3", "SAMPLE　SAGA 第3巻"));
        assert!(same("Sample-Saga 第3巻.zip", "Sample Saga 第3巻"));
        assert!(same("Ｓａｍｐｌｅ Ｓａｇａ 第３巻", "Sample Saga 3"));
        assert!(same("[A] Sample Saga 1-10", "Sample Saga 第01-10巻.zip"));
    }

    #[test]
    fn different_keys() {
        assert!(!same("Sample Saga 3", "Sample Saga 30"));
        assert!(!same("Sample Saga 第3巻", "Sample Saga 第4巻"));
        assert!(!same("Sample Saga Gaiden 3", "Sample Saga 3"));
        assert!(!same("Sample Saga 第3巻", "Sample Saga"));
        assert!(!same("Sample Saga 1-10", "Sample Saga 3"));
        assert!(!same("Sample 3", "Sample Saga 3"));
        assert!(!same("Sample Saga 2024", "Sample Saga 2023"));
    }

    #[test]
    fn no_key_for_only_numbers_or_tags() {
        assert_eq!(k("1984.zip"), ("1984".into(), "".into()));
        assert!(title_key("[Raw].zip").is_none());
        assert!(title_key("(DL版).rar").is_none());
        assert!(title_key("").is_none());
        assert!(title_key("   ").is_none());
    }

    #[test]
    fn clean_title_of_pages() {
        assert_eq!(
            clean_title("Sample Saga 第1-10巻 [Raw] [zip]"),
            "Sample Saga"
        );
        assert_eq!(clean_title("【DL版】Sample Saga"), "Sample Saga");
        assert_eq!(clean_title(""), "");
    }
}
