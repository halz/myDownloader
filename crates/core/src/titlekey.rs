//! Work title, volume and split-part number parsed from a file name or page
//! title.
//!
//! `title_key("[Author] Sample Saga 第03巻 [Raw].zip")` gives title
//! `Sample Saga`, volume `3`, part `` (a whole file). Two names denote the
//! same thing when their keys are equal under [`keys_equal`].
//!
//! The governing principle is that a wrong "same" costs far more than a wrong
//! "different": a duplicate download costs a little traffic, a book that is
//! silently never downloaded is lost. So the parser only ever drops text it
//! positively recognises (format and source tags, the author / category
//! brackets in front of a name, the extension) and keeps everything else as
//! part of the title; when a number or marker cannot be placed it stays in
//! the title, which makes the keys differ.

use crate::types::TitleKey;
use regex::{Captures, Regex};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

/// Longest name (in characters) that is looked at; the rest is ignored. Real
/// file names are at most 255 bytes, page titles can be anything.
pub const MAX_NAME_CHARS: usize = 400;

/// Words removed from the end of a title (and recognised inside brackets).
const TAGS: &[&str] = &[
    "raw", "zip", "rar", "7z", "cbz", "cbr", "cb7", "pdf", "epub", "dl", "dl版", "scan",
];

/// Further words that make a whole bracket a format / source / category tag.
/// Edition and side-story markers (外伝, 特装版, 完全版 ...) are deliberately
/// not here.
const GROUP_TAGS: &[&str] = &[
    "hd",
    "hq",
    "jpg",
    "jpeg",
    "png",
    "webp",
    "digital",
    "scans",
    "高画質",
    "高画質版",
    "画質",
    "一般コミック",
    "成年コミック",
    "一般書籍",
    "一般",
    "成年",
    "同人誌",
    "商業誌",
    "雑誌",
    "電子書籍",
    "電子版",
    "完",
    "完結",
    "圧縮",
];

/// A bracket in front of the title that holds one of these is not the
/// author / circle / category prefix but part of what the book is.
const EDITION_MARKERS: &[&str] = &[
    "外伝",
    "番外",
    "特装",
    "限定",
    "完全版",
    "新装",
    "愛蔵",
    "総集",
    "増補",
    "改訂",
    "新版",
    "文庫",
    "豪華",
    "特別",
    "通常版",
    "初回",
    "前編",
    "後編",
    "前篇",
    "後篇",
    "上巻",
    "中巻",
    "下巻",
    "完結編",
    "最終",
    "続編",
    "続巻",
    "アンソロジー",
    "anthology",
    "sequel",
    "gaiden",
    "side story",
    "sidestory",
    "special",
    "deluxe",
    "omnibus",
    "extra",
    "edition",
];

/// Words that say nothing about which book a file is.
const GENERIC_WORDS: &[&str] = &[
    "img",
    "image",
    "images",
    "page",
    "pages",
    "pic",
    "pics",
    "picture",
    "pictures",
    "photo",
    "photos",
    "scan",
    "scans",
    "file",
    "files",
    "doc",
    "docs",
    "document",
    "documents",
    "download",
    "downloads",
    "untitled",
    "new",
    "archive",
    "新しいフォルダー",
    "無題",
    "名称未設定",
    "画像",
    "スキャン",
    "book",
    "books",
    "comic",
    "comics",
    "manga",
    "mangas",
    "vol",
    "volume",
    "order",
    "新刊",
    "コミック",
    "コミックス",
    "漫画",
    "マンガ",
    "本",
    "書籍",
    "雑誌",
    "作品",
    "電子書籍",
    "temp",
    "tmp",
    "data",
];

/// Words in a bracket in front that name a format, category, language or
/// colour edition (with the form they count as): two names that differ in
/// these are two books, not two services' names for one.
const CATEGORY_WORDS: &[(&str, &str)] = &[
    ("小説", "小説"),
    ("漫画", "漫画"),
    ("マンガ", "漫画"),
    ("まんが", "漫画"),
    ("コミック", "コミック"),
    ("ライトノベル", "ライトノベル"),
    ("ラノベ", "ライトノベル"),
    ("成年", "成年"),
    ("カラー", "カラー"),
    ("モノクロ", "モノクロ"),
    ("白黒", "モノクロ"),
    ("英語", "英語"),
    ("日本語", "日本語"),
    ("中国語", "中国語"),
    ("韓国語", "韓国語"),
    ("english", "english"),
    ("japanese", "japanese"),
    ("chinese", "chinese"),
    ("korean", "korean"),
    ("french", "french"),
    ("german", "german"),
    ("spanish", "spanish"),
    ("novel", "小説"),
    ("manga", "漫画"),
    ("comic", "コミック"),
];

/// Titles that name a collection rather than one work: a different author in
/// front is a different book.
const COLLECTION_WORDS: &[&str] = &[
    "短編集",
    "作品集",
    "全集",
    "選集",
    "傑作選",
    "画集",
    "作品選",
    "短編選",
    "写真集",
    "設定集",
];
const COLLECTION_TOKENS: &[&str] = &[
    "anthology",
    "collection",
    "collections",
    "works",
    "omnibus",
    "selection",
    "selected",
    "treasury",
];

/// The category words of a folded bracket text, in one canonical form.
fn categories(prefix: &str) -> String {
    let mut found: Vec<&str> = CATEGORY_WORDS
        .iter()
        .filter(|(w, _)| prefix.contains(w))
        .map(|(_, c)| *c)
        .collect();
    found.sort_unstable();
    found.dedup();
    found.join(",")
}

fn is_collection_title(k: &TitleKey) -> bool {
    let f = fold(&k.title);
    COLLECTION_WORDS.iter().any(|w| f.contains(w))
        || tokens_of(&k.title)
            .iter()
            .any(|t| COLLECTION_TOKENS.contains(&t.as_str()))
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).expect("valid regex"))
}

fn split_ext_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        r"(?i)(?:\.part(\d+))?\.(?:zip|cbz|rar|cbr|7z|cb7|pdf|epub|tar|gz|tgz|bz2|xz|lzh)(?:\.(\d{2,4}))?$|\.([rz]\d{2})$|\.(\d{3})$",
    )
}

/// Characters of a "digit run" in a volume expression, after NFKC.
const RANGE_SEP: &str = r"[-~〜–—]";
const NUM: &str = r"\d+(?:\.\d+)?";
const UNITS: &str = "巻|冊|集|話|章|回|号|幕|期|節|部";

fn vol_kanji_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        &format!(r"第\s*({NUM})(?:\s*{RANGE_SEP}\s*({NUM}))?\s*({UNITS})?"),
    )
}
fn vol_kan_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        &format!(r"({NUM})(?:\s*{RANGE_SEP}\s*({NUM}))?\s*({UNITS})"),
    )
}
fn vol_latin_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        &format!(
            r"(?i)(?:^|[^a-z0-9])((?:vol(?:ume)?\.?\s*|v)({NUM})(?:\s*{RANGE_SEP}\s*(?:vol(?:ume)?\.?\s*|v)?({NUM}))?)"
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
        &format!(r"(?:^|[^0-9])(\d{{1,3}}(?:\.\d{{1,2}})?)(?:\s*{RANGE_SEP}\s*(\d{{1,3}}))?\s*$"),
    )
}
fn vol_only_number_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(
        &R,
        &format!(r"^\s*({NUM})(?:\s*{RANGE_SEP}\s*({NUM}))?\s*$"),
    )
}
fn number_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"\d+(?:\.\d+)?")
}

/// `007` -> `7`, `10.50` -> `10.50`, `000` -> `0`.
fn norm_num(s: &str) -> String {
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (s, None),
    };
    let t = int.trim_start_matches('0');
    let int = if t.is_empty() { "0" } else { t };
    match frac {
        Some(f) => format!("{int}.{f}"),
        None => int.to_string(),
    }
}

fn vol_string(a: &str, b: Option<&str>, unit: &str) -> String {
    let body = match b {
        Some(b) => {
            let (a, b) = (norm_num(a), norm_num(b));
            if a == b {
                a
            } else {
                format!("{a}-{b}")
            }
        }
        None => norm_num(a),
    };
    format!("{body}{unit}")
}

/// 巻 / 冊 / 集 are the plain volume number; 話, 章, 回 ... are different
/// things and keep their unit, so `第3話` and `第3巻` never match.
fn unit_suffix(u: Option<&str>) -> &str {
    match u {
        None | Some("巻") | Some("冊") | Some("集") => "",
        Some(u) => u,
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

/// Brackets whose content is part of the title (a quoted work title, `「前編」`).
fn is_title_bracket(open: char) -> bool {
    matches!(open, '「' | '『')
}

enum Seg {
    Text(String),
    Group {
        open: char,
        inner: String,
        /// Nothing but whitespace and other metadata brackets in front.
        leading: bool,
    },
}

/// Splits `s` into text and top-level bracket groups. One pass: a stack per
/// bracket kind pairs openers with closers, so the cost is linear however
/// many unmatched brackets there are.
fn split_groups(s: &str) -> Vec<Seg> {
    let chars: Vec<char> = s.chars().collect();
    let mut stacks: Vec<Vec<usize>> = vec![Vec::new(); BRACKETS.len()];
    let mut pair_end: Vec<Option<usize>> = vec![None; chars.len()];
    for (i, &c) in chars.iter().enumerate() {
        if let Some(k) = BRACKETS.iter().position(|(_, close)| *close == c) {
            if let Some(o) = stacks[k].pop() {
                pair_end[o] = Some(i);
            }
        }
        if let Some(k) = BRACKETS.iter().position(|(open, _)| *open == c) {
            stacks[k].push(i);
        }
    }
    let mut segs: Vec<Seg> = vec![];
    let mut text = String::new();
    let mut only_meta_before = true;
    let mut i = 0;
    while i < chars.len() {
        if let Some(e) = pair_end[i] {
            if !text.is_empty() {
                if !text.trim().is_empty() {
                    only_meta_before = false;
                }
                segs.push(Seg::Text(std::mem::take(&mut text)));
            }
            let open = chars[i];
            segs.push(Seg::Group {
                open,
                inner: chars[i + 1..e].iter().collect(),
                leading: only_meta_before && !is_title_bracket(open),
            });
            if is_title_bracket(open) {
                only_meta_before = false;
            }
            i = e + 1;
            continue;
        }
        text.push(chars[i]);
        i += 1;
    }
    if !text.is_empty() {
        segs.push(Seg::Text(text));
    }
    segs
}

fn is_sep(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '_' | '-' | '.' | ',' | '、' | '・' | '/' | '+' | '~' | '〜' | ':' | ';' | '|' | '='
        )
}

fn tokens_of(s: &str) -> Vec<String> {
    s.split(is_sep)
        .filter(|t| !t.is_empty())
        .map(|t| t.to_lowercase())
        .collect()
}

fn is_tag_token(t: &str) -> bool {
    TAGS.contains(&t) || GROUP_TAGS.contains(&t)
}

/// A bracket that only holds format / source / category words.
fn is_tag_group(inner: &str) -> bool {
    let toks = tokens_of(inner);
    !toks.is_empty() && toks.iter().all(|t| is_tag_token(t))
}

fn has_edition_marker(inner: &str) -> bool {
    let l = inner.to_lowercase();
    let t = l.trim();
    matches!(t, "上" | "中" | "下" | "続") || EDITION_MARKERS.iter().any(|m| l.contains(m))
}

/// Removes tag words (`Raw`, `DL版` ...) from the end, repeatedly. Only
/// trailing tokens: a tag word inside a title (`Scan Saga`) is part of it.
fn strip_trailing_tags(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut end = chars.len();
    loop {
        while end > 0 && is_sep(chars[end - 1]) {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && !is_sep(chars[start - 1]) {
            start -= 1;
        }
        if start == end {
            break;
        }
        let tok: String = chars[start..end].iter().collect::<String>().to_lowercase();
        if !TAGS.contains(&tok.as_str()) {
            break;
        }
        end = start;
    }
    chars[..end].iter().collect()
}

fn grp<'a>(c: &Captures<'a>, i: usize) -> Option<&'a str> {
    c.get(i).map(|x| x.as_str())
}

/// Finds the volume expression; returns (volume, string with it removed).
fn take_volume(s: &str) -> (String, String) {
    let cut = |start: usize, end: usize| format!("{} {}", &s[..start], &s[end..]);
    // 1. 第N巻 / 第N話
    if let Some(c) = vol_kanji_re().captures_iter(s).last() {
        let m = c.get(0).expect("match");
        return (
            vol_string(&c[1], grp(&c, 2), unit_suffix(grp(&c, 3))),
            cut(m.start(), m.end()),
        );
    }
    // 2. N巻 / N話
    if let Some(c) = vol_kan_re().captures_iter(s).last() {
        let m = c.get(0).expect("match");
        return (
            vol_string(&c[1], grp(&c, 2), unit_suffix(grp(&c, 3))),
            cut(m.start(), m.end()),
        );
    }
    // 3. v03 / vol.3
    if let Some(c) = vol_latin_re().captures_iter(s).last() {
        let m = c.get(1).expect("group");
        return (vol_string(&c[2], grp(&c, 3), ""), cut(m.start(), m.end()));
    }
    // 4. #3
    if let Some(c) = vol_hash_re().captures_iter(s).last() {
        let m = c.get(0).expect("match");
        return (vol_string(&c[1], grp(&c, 2), ""), cut(m.start(), m.end()));
    }
    // 5. a trailing number, only when something else is left
    let t = s.trim_end();
    if let Some(c) = vol_trailing_re().captures(t) {
        let g = c.get(1).expect("group");
        let head = &t[..g.start()];
        if head.chars().any(|ch| ch.is_alphabetic()) {
            return (vol_string(&c[1], grp(&c, 2), ""), head.to_string());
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

/// Strips archive / split-volume suffixes; returns the rest and the part
/// number of a split volume (`` for a whole file).
fn strip_extension(name: &str) -> (String, String) {
    let mut s = name.trim().to_string();
    let mut part = String::new();
    // A couple of passes: `x.part01.rar`, `x.7z.001`, `x.tar.gz`.
    for _ in 0..3 {
        let Some(c) = split_ext_re().captures(&s) else {
            break;
        };
        let m = c.get(0).expect("match");
        if m.start() == 0 {
            break;
        }
        if part.is_empty() {
            if let Some(p) = c.get(1).or_else(|| c.get(2)).or_else(|| c.get(4)) {
                part = norm_num(p.as_str());
            } else if let Some(p) = c.get(3) {
                let p = p.as_str().to_lowercase();
                part = format!("{}{}", &p[..1], norm_num(&p[1..]));
            }
        }
        s.truncate(m.start());
    }
    (s, part)
}

struct Parsed {
    title: String,
    volume: String,
    part: String,
    /// Folded author / circle / category bracket in front (may be empty).
    prefix: String,
    /// The `(n)` at the end of a name that has a real volume (may be empty).
    counter: String,
}

/// Normalises and bounds the input: NFKC, at most [`MAX_NAME_CHARS`] chars.
fn prepare(name: &str) -> String {
    name.chars()
        .take(MAX_NAME_CHARS)
        .collect::<String>()
        .nfkc()
        .take(MAX_NAME_CHARS * 2)
        .collect()
}

fn parse(name: &str) -> Parsed {
    let nfkc = prepare(name);
    let (s, part) = strip_extension(&nfkc);
    let segs = split_groups(&s);
    // `keep_leading`: second try for names that are nothing but brackets.
    let build = |keep_leading: bool| -> Built {
        let mut out = Built::default();
        let last_text_end = segs
            .iter()
            .rposition(|g| matches!(g, Seg::Text(t) if !t.trim().is_empty()));
        for (si, seg) in segs.iter().enumerate() {
            match seg {
                Seg::Text(t) => out.base.push_str(t),
                Seg::Group {
                    open,
                    inner,
                    leading,
                } => {
                    let inner_t = inner.trim();
                    if inner_t.is_empty() {
                        out.base.push(' ');
                    } else if is_title_bracket(*open) {
                        out.base.push(' ');
                        out.base.push_str(inner_t);
                        out.base.push(' ');
                    } else if is_tag_group(inner_t) {
                        out.base.push(' ');
                    } else if let Some(v) = group_volume(inner_t) {
                        // Only a bare number right at the end (nothing but
                        // brackets after it) can be a collision counter.
                        let at_end = last_text_end.is_none_or(|t| t < si)
                            && segs[si + 1..].iter().all(|g| match g {
                                Seg::Text(t) => t.trim().is_empty(),
                                Seg::Group { inner, .. } => {
                                    inner.trim().is_empty() || is_tag_group(inner.trim())
                                }
                            });
                        let counter = at_end
                            && *open == '('
                            && !inner_t.is_empty()
                            && inner_t.bytes().all(|b| b.is_ascii_digit());
                        out.vol_groups.push(VolGroup {
                            leading: *leading,
                            volume: v,
                            text: inner_t.to_string(),
                            counter,
                        });
                        out.base.push(' ');
                    } else if has_edition_marker(inner_t) || !*leading || keep_leading {
                        out.base.push(' ');
                        out.base.push_str(inner_t);
                        out.base.push(' ');
                    } else {
                        // author / circle / category in front of the title
                        out.prefix.push(inner_t.to_string());
                        out.base.push(' ');
                    }
                }
            }
        }
        out
    };
    let mut built = build(false);
    if tidy(&strip_trailing_tags(&built.base)).is_empty() {
        // Nothing but brackets (`[Sample Saga 第3巻].zip`): use their content.
        built = build(true);
    }
    let Built {
        base,
        vol_groups,
        prefix,
    } = built;
    let base = strip_trailing_tags(&base);
    let (mut volume, rest) = take_volume(&base);
    let mut back: Vec<&VolGroup> = vec![];
    // A bare `(n)` at the end beside a real volume: a collision counter, or
    // one half of two uploads of the volume. Kept as a qualifier of the key.
    let mut counter = String::new();
    if volume.is_empty() {
        // `Title (3)`, `Title [v03]`: only when no other volume was found.
        let pick = vol_groups
            .iter()
            .position(|g| !g.leading)
            .or(if vol_groups.is_empty() { None } else { Some(0) });
        for (i, g) in vol_groups.iter().enumerate() {
            if Some(i) == pick {
                volume = g.volume.clone();
            } else {
                back.push(g);
            }
        }
    } else {
        // A real volume is there: a bare `(n)` at the end is the collision
        // counter and goes; any other bracketed number or marker (`(第2部)`,
        // `[2期]`, `(v2)`) says something about which book it is and stays.
        back.extend(vol_groups.iter().filter(|g| !g.counter));
        if let Some(g) = vol_groups.iter().rev().find(|g| g.counter) {
            counter = norm_num(&g.text);
        }
    }
    let mut title_src = rest;
    for g in back {
        title_src.push(' ');
        title_src.push_str(&g.text);
    }
    let title = tidy(&strip_trailing_tags(&tidy(&title_src)));
    Parsed {
        title,
        volume,
        part,
        prefix: fold(&prefix.join(" ")),
        counter,
    }
}

#[derive(Default)]
struct Built {
    base: String,
    vol_groups: Vec<VolGroup>,
    /// Author / circle / category brackets in front of the title.
    prefix: Vec<String>,
}

struct VolGroup {
    leading: bool,
    volume: String,
    text: String,
    /// A bare `(n)` at the very end of the name.
    counter: bool,
}

/// The volume a bracket's content denotes, if it is nothing but a volume
/// expression or a number.
fn group_volume(inner: &str) -> Option<String> {
    if let Some(c) = vol_only_number_re().captures(inner) {
        return Some(vol_string(&c[1], c.get(2).map(|x| x.as_str()), ""));
    }
    let (v, left) = take_volume(inner);
    if !v.is_empty() && tidy(&left).is_empty() {
        return Some(v);
    }
    None
}

/// A volume as printed (`第３巻`, `vol.03`, `1-10`) in the normal form
/// (`3`, `3`, `1-10`); text without a number is returned trimmed.
pub fn normalize_volume(s: &str) -> String {
    let n: String = prepare(s);
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(&format!(r"({NUM})(?:\s*{RANGE_SEP}\s*({NUM}))?")).expect("valid regex")
    });
    match r.captures(&n) {
        Some(c) => vol_string(&c[1], c.get(2).map(|x| x.as_str()), ""),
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

/// Punctuation that only separates words and is ignored when comparing.
fn is_ignored(c: char) -> bool {
    is_sep(c)
        || matches!(
            c,
            '\'' | '"'
                | '`'
                | '´'
                | '‘'
                | '’'
                | '“'
                | '”'
                | '·'
                | '\\'
                | '<'
                | '>'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '【'
                | '】'
                | '「'
                | '」'
                | '『'
                | '』'
                | '〈'
                | '〉'
                | '《'
                | '》'
                | '〔'
                | '〕'
        )
}

/// Folds a title for comparison: NFKC, lower case, letters, digits and
/// meaningful symbols (`!`, `?`, `♥` ...) only. Word separators and brackets
/// vanish, but a symbol is never dropped, so `ほしぞら!` and `ほしぞら!!`
/// stay different.
pub fn fold(s: &str) -> String {
    prepare(s)
        .to_lowercase()
        .chars()
        .filter(|c| !is_ignored(*c))
        .collect()
}

/// The canonical text of a volume for comparison.
fn canon_volume(v: &str) -> String {
    let n = prepare(v).trim().to_lowercase();
    number_re()
        .replace_all(&n, |c: &Captures<'_>| norm_num(&c[0]))
        .into_owned()
}

fn canon_part(p: &str) -> String {
    number_re()
        .replace_all(
            prepare(p).trim().to_lowercase().as_str(),
            |c: &Captures<'_>| norm_num(&c[0]),
        )
        .into_owned()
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
        part: p.part,
        variant: make_variant(&p.prefix, &p.counter),
    })
}

/// Like [`title_key`] but also for names that are only a volume (`第3巻`,
/// `v02`): `(title, volume)` with an empty title in that case.
pub(crate) fn loose_parts(name: &str) -> (String, String, String) {
    let p = parse(name);
    (p.title, p.volume, p.part)
}

/// A page title with volume numbers, format tags and bracketed remarks
/// removed. Falls back to the tidied original when nothing is left.
pub fn clean_title(page_title: &str) -> String {
    let p = parse(page_title);
    if fold(&p.title).is_empty() {
        tidy(&prepare(page_title))
    } else {
        p.title
    }
}

fn is_generic_token(t: &str) -> bool {
    let letters: String = t.chars().filter(|c| !c.is_ascii_digit()).collect();
    t.chars().all(|c| c.is_ascii_digit()) || GENERIC_WORDS.contains(&letters.as_str())
}

/// Can this key say which book a file is? Empty, digit-only and generic
/// titles (`001`, `scan_0017`, `IMG 12`, `book_01`, `コミック 1`) cannot:
/// they never count as "existing", whatever else carries the same name.
pub fn is_meaningful(k: &TitleKey) -> bool {
    let f = fold(&k.title);
    if !f.chars().any(|c| c.is_alphabetic()) {
        return false;
    }
    if f.is_ascii() && f.chars().count() < 2 {
        return false;
    }
    !tokens_of(&k.title).iter().all(|t| is_generic_token(t))
}

/// A title that is short or mostly made of generic words: it names a book only
/// together with the file size. Such a key counts as "existing" only when
/// the size of the file and of the link are both known and equal.
pub fn is_weak(k: &TitleKey) -> bool {
    let f = fold(&k.title);
    let n = f.chars().count();
    let short = if f.is_ascii() { n < 4 } else { n < 2 };
    let toks = tokens_of(&k.title);
    let generic = toks.iter().filter(|t| is_generic_token(t)).count();
    // mostly generic words (`New Book Xyz`); one in two (`Scan Saga`) is
    // still a title
    short || generic * 2 > toks.len()
}

/// `prefix` and `counter` as stored in `TitleKey.variant` (`|` cannot occur
/// in a folded prefix; a value without it is a prefix alone).
fn make_variant(prefix: &str, counter: &str) -> String {
    if counter.is_empty() {
        prefix.to_string()
    } else {
        format!("{prefix}|{counter}")
    }
}

fn split_variant(v: &str) -> (&str, &str) {
    v.split_once('|').unwrap_or((v, ""))
}

/// One short word (`短編集`, `画集`): it says little about which book it is.
fn is_short_word(k: &TitleKey) -> bool {
    tokens_of(&k.title).len() == 1 && fold(&k.title).chars().count() <= 4
}

/// Do both keys denote the same book (volume, split part) of the same work,
/// judged by the names alone? Never true for keys that are not
/// [`is_meaningful`], nor where only the file size could tell (see
/// [`contains_key`]): a weak title, a bracket in front on one side only of a
/// short title, a `(n)` at the end on one side only. A bracket in front on
/// one side only is otherwise noise; two different ones are two books; so
/// are two different counters.
pub fn keys_equal(a: &TitleKey, b: &TitleKey) -> bool {
    if !(is_meaningful(a)
        && is_meaningful(b)
        && fold(&a.title) == fold(&b.title)
        && canon_volume(&a.volume) == canon_volume(&b.volume)
        && canon_part(&a.part) == canon_part(&b.part))
    {
        return false;
    }
    let ((pa, ca), (pb, cb)) = (split_variant(&a.variant), split_variant(&b.variant));
    if !pa.is_empty() && !pb.is_empty() && pa != pb {
        return false;
    }
    if (pa.is_empty() != pb.is_empty()) && (is_short_word(a) || is_weak(a)) {
        return false;
    }
    ca == cb
}

/// Hashable form of a key for set lookups: folded title with the bracket in
/// front and the counter, volume, part (with the file size where the size
/// has to agree).
pub type KeyId = (String, String, String);

fn id_of(k: &TitleKey, pslot: &str, cslot: &str, size: Option<u64>) -> KeyId {
    (
        format!("{}\u{1}{pslot}\u{1}{cslot}", fold(&k.title)),
        canon_volume(&k.volume),
        match size {
            Some(n) => format!("{}\u{2}{n}", canon_part(&k.part)),
            None => canon_part(&k.part),
        },
    )
}

/// Records a key found on disk (`size`: the file's size, `None` for a
/// folder). Entries are made for every way a link may be compared with it:
/// by name alone and, where the size must agree, with the size. The bracket
/// in front and the counter are each stored as themselves and as "some".
pub fn insert_key(set: &mut std::collections::HashSet<KeyId>, k: &TitleKey, size: Option<u64>) {
    if !is_meaningful(k) {
        return;
    }
    let weak = is_weak(k);
    if weak && size.is_none() {
        return;
    }
    let (p, c) = split_variant(&k.variant);
    let slots = |v: &str| -> Vec<String> {
        if v.is_empty() {
            vec![String::new()]
        } else {
            vec![v.to_string(), "*".to_string()]
        }
    };
    let mut pslots = slots(p);
    if !p.is_empty() {
        // "some bracket of this kind" for the loose rule
        pslots.push(format!("~{}", categories(p)));
    }
    for ps in pslots {
        for cs in slots(c) {
            if !weak {
                set.insert(id_of(k, &ps, &cs, None));
            }
            if let Some(n) = size {
                set.insert(id_of(k, &ps, &cs, Some(n)));
            }
        }
    }
}

/// Is the key (of a link of `size` bytes, if known) among those recorded?
/// A weak title, a bracket in front on one side only (of a short title) and
/// a counter on one side only each need both sizes known and equal.
pub fn contains_key(
    set: &std::collections::HashSet<KeyId>,
    k: &TitleKey,
    size: Option<u64>,
) -> bool {
    contains_key_with(set, k, size, false)
}

/// A key with a clear volume number and a title that says what the book is:
/// the only kind of name for which two different brackets in front are taken
/// as two services' names for one book (see [`contains_key_with`]).
pub fn is_clear_volume(k: &TitleKey) -> bool {
    is_meaningful(k)
        && !is_weak(k)
        && !is_short_word(k)
        && !is_collection_title(k)
        && k.volume.bytes().any(|b| b.is_ascii_digit())
}

/// What makes two links the same volume of the same work whatever bracket
/// (`[Service]`) is in front: the folded title, the volume, the split part
/// and the `(n)` counter. `None` unless the name has a clear volume and a
/// title that is neither generic nor weak.
pub fn duplicate_signature(k: &TitleKey) -> Option<String> {
    if !is_clear_volume(k) {
        return None;
    }
    let (p, c) = split_variant(&k.variant);
    Some(format!(
        "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}",
        fold(&k.title),
        canon_volume(&k.volume),
        canon_part(&k.part),
        c,
        categories(p)
    ))
}

/// [`contains_key`]; with `loose` a different bracket in front on both sides
/// no longer keeps two names apart, but only for a [`is_clear_volume`] key.
pub fn contains_key_with(
    set: &std::collections::HashSet<KeyId>,
    k: &TitleKey,
    size: Option<u64>,
    loose: bool,
) -> bool {
    if !is_meaningful(k) {
        return false;
    }
    let weak = is_weak(k);
    let needs_for_prefix = weak || is_short_word(k);
    let (p, c) = split_variant(&k.variant);
    // (slot to look in, does the size have to agree because of it)
    let cands = |v: &str, needs: bool| -> Vec<(String, bool)> {
        if v.is_empty() {
            vec![(String::new(), false), ("*".to_string(), needs)]
        } else {
            let mut out = vec![(v.to_string(), false), (String::new(), needs)];
            if loose && is_clear_volume(k) {
                // a file with some other bracket in front, of the same kind
                // (a category, language or colour is part of what it is)
                out.push((format!("~{}", categories(v)), false));
            }
            out
        }
    };
    for (ps, pn) in cands(p, needs_for_prefix) {
        for (cs, cn) in cands(c, true) {
            let sized = weak || pn || cn;
            let want = if sized {
                match size {
                    Some(n) => Some(n),
                    None => continue,
                }
            } else {
                None
            };
            if set.contains(&id_of(k, &ps, &cs, want)) {
                return true;
            }
        }
    }
    false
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
        // decimals and other units keep what they are
        assert_eq!(
            k("Sample Saga 第10.5巻.zip"),
            ("Sample Saga".into(), "10.5".into())
        );
        assert_eq!(
            k("Sample Saga 第3話.zip"),
            ("Sample Saga".into(), "3話".into())
        );
    }

    #[test]
    fn brackets_numbers_and_parts() {
        // a bracketed number is the volume when nothing else says so ...
        assert_eq!(k("Sample Saga (3).zip"), ("Sample Saga".into(), "3".into()));
        assert_eq!(
            k("Sample Saga（２）.zip"),
            ("Sample Saga".into(), "2".into())
        );
        assert_eq!(k("Sample Saga [07]"), ("Sample Saga".into(), "7".into()));
        // ... and only a collision counter when it does
        assert_eq!(
            k("Sample Saga 第3巻 (2).zip"),
            ("Sample Saga".into(), "3".into())
        );
        assert_eq!(
            k("[作者] Sample Saga (4).rar"),
            ("Sample Saga".into(), "4".into())
        );
        let part = |n: &str| title_key(n).unwrap().part;
        assert_eq!(part("Sample Saga 第3巻.part1.rar"), "1");
        assert_eq!(part("Sample Saga 第3巻.part02.rar"), "2");
        assert_eq!(part("Sample Saga 第3巻.7z.003"), "3");
        assert_eq!(part("Sample Saga 第3巻.r05"), "r5");
        assert_eq!(part("Sample Saga 第3巻.zip"), "");
        assert_eq!(part("Sample Saga 第3巻"), "");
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
        // a name that is only a bracket is read from its content
        assert_eq!(
            k("[Sample Saga 第3巻].zip"),
            ("Sample Saga".into(), "3".into())
        );
        // edition and side-story markers stay
        assert_eq!(
            k("Sample Saga 第3巻 (Gaiden).zip"),
            ("Sample Saga Gaiden".into(), "3".into())
        );
        assert_eq!(
            k("【特装版】Sample Saga 3"),
            ("特装版 Sample Saga".into(), "3".into())
        );
        // tag words are removed at the end only
        assert_eq!(k("Scan Saga 3").0, "Scan Saga");
    }

    #[test]
    fn equal_keys() {
        assert!(same("Sample Saga 第03巻 [Raw].zip", "Sample Saga v3.cbz"));
        assert!(same("sample saga 3", "SAMPLE　SAGA 第3巻"));
        assert!(same("Sample-Saga 第3巻.zip", "Sample Saga 第3巻"));
        assert!(same("Ｓａｍｐｌｅ Ｓａｇａ 第３巻", "Sample Saga 3"));
        assert!(same("[A] Sample Saga 1-10", "Sample Saga 第01-10巻.zip"));
        assert!(same("Sample Saga.zip", "Sample Saga"));
        // a `(n)` at the end needs the sizes (see `a_counter_...` below)
        assert!(!same("Sample Saga 03 (2).zip", "Sample Saga 03.zip"));
        assert!(same(
            "(一般コミック) [作者] Sample Saga 第03巻.zip",
            "Sample Saga v03.rar"
        ));
        assert!(same(
            "Sample Saga volume 3.zip",
            "Sample Saga Vol.03 (完).zip"
        ));
        assert!(same("ＡＢＣ　第３巻.zip", "abc 3.zip"));
        assert!(same("Sample Saga 003.zip", "Sample Saga 3.zip"));
        assert!(same("Sample Saga (3).zip", "Sample Saga 3.zip"));
        assert!(same(
            "Sample Saga 第3巻.part1.rar",
            "Sample Saga 第3巻.part01.rar"
        ));
        assert!(same("Sample Saga Raw.zip", "Sample Saga Scan.zip"));
        assert!(same("Sample Saga ３ [DL版].zip", "Sample Saga 3.rar"));
    }

    /// Pairs that must never get the same key: a false match makes a watch
    /// drop a book without anyone noticing.
    #[test]
    fn different_keys() {
        let pairs = [
            ("Sample Saga 3", "Sample Saga 30"),
            ("Sample Saga 第3巻", "Sample Saga 第4巻"),
            ("Sample Saga Gaiden 3", "Sample Saga 3"),
            ("Sample Saga 第3巻", "Sample Saga"),
            ("Sample Saga 1-10", "Sample Saga 3"),
            ("Sample 3", "Sample Saga 3"),
            ("Sample Saga 2024", "Sample Saga 2023"),
            // bracketed volumes
            ("Sample Saga（１）.zip", "Sample Saga（２）.zip"),
            ("タイトル（１）.zip", "タイトル（２）.zip"),
            ("Sample Saga (1).zip", "Sample Saga (2).zip"),
            ("Sample Saga (01).zip", "Sample Saga (12).zip"),
            ("[作者] タイトル (3).rar", "[作者] タイトル (4).rar"),
            ("Sample Saga [1].zip", "Sample Saga [2].zip"),
            // the quoted work title is part of the title
            ("著者名『作品A』第3巻.zip", "著者名『作品B』第3巻.zip"),
            // first / second half
            ("Sample Saga 「前編」.zip", "Sample Saga 「後編」.zip"),
            ("Sample Saga (上).zip", "Sample Saga (下).zip"),
            ("Sample Saga 上.zip", "Sample Saga 下.zip"),
            // 話 is not 巻
            ("Sample Saga 第3話.zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga 第12話.zip", "Sample Saga 12.zip"),
            ("Sample Saga 12話.zip", "Sample Saga 13話.zip"),
            // side stories and editions
            ("Sample Saga 第3巻 (Gaiden).zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga 第3巻 [外伝].zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga [外伝] 第3巻.zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga 3 特装版.zip", "Sample Saga 3.zip"),
            ("Sample Saga 第3巻 特装版.zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga 完全版 1.zip", "Sample Saga 1.zip"),
            // split parts
            ("Sample Saga 第3巻.part1.rar", "Sample Saga 第3巻.part2.rar"),
            ("Sample Saga 第3巻.7z.001", "Sample Saga 第3巻.7z.002"),
            ("Sample Saga 第3巻.rar", "Sample Saga 第3巻.r00"),
            // a tag word inside a title is part of it
            ("Scan Saga 3.zip", "Saga 3.zip"),
            // punctuation counts
            ("ほしぞら!.zip", "ほしぞら!!.zip"),
            ("けいおん!.zip", "けいおん!!.zip"),
            ("ほしぞら！.zip", "ほしぞら.zip"),
            // numbers that look alike
            ("Sample Saga 第10.5巻.zip", "Sample Saga 第10巻.zip"),
            ("Sample Saga 10.5.zip", "Sample Saga 5.zip"),
            ("Sample Saga 3.5.zip", "Sample Saga 5.zip"),
            ("Sample Saga 第三巻.zip", "Sample Saga 第四巻.zip"),
            ("Sample Saga Ⅱ 第1巻.zip", "Sample Saga 第1巻.zip"),
            ("Sample Saga 2 第1巻.zip", "Sample Saga 第1巻.zip"),
            ("Sample Saga v2 第1巻.zip", "Sample Saga 第1巻.zip"),
            ("Sample Saga 第1巻 v2.zip", "Sample Saga 第2巻.zip"),
            ("Sample Saga 第1-3巻.zip", "Sample Saga 第2巻.zip"),
            ("Sample Saga 2024-05.zip", "Sample Saga 2024-06.zip"),
            ("Sample Saga 2024年5月号.zip", "Sample Saga 2024年6月号.zip"),
            ("Sample Saga 1000.zip", "Sample Saga 1001.zip"),
            ("Sample Saga c001.zip", "Sample Saga c002.zip"),
            ("Sample Saga ch.12.zip", "Sample Saga 12.zip"),
            ("Sample Saga 3 a.zip", "Sample Saga 3 b.zip"),
            ("Sample Saga 3a.zip", "Sample Saga 3b.zip"),
            ("Sample Saga 第3巻a.zip", "Sample Saga 第3巻b.zip"),
            ("Sample Saga_03.zip", "Sample Saga_04.zip"),
            ("sample.saga.03.zip", "sample.saga.04.zip"),
            ("Sample Saga season2 03.zip", "Sample Saga season3 03.zip"),
            ("Sample Saga S2 03.zip", "Sample Saga S3 03.zip"),
            ("Sample Saga 1st 03.zip", "Sample Saga 2nd 03.zip"),
            ("Sample Saga 3 [DL版].zip", "Sample Saga 3 (紙).zip"),
            // several volumes in one name
            ("Sample Saga 1.zip", "Sample Saga 1 2.zip"),
            ("Sample Saga 1,2.zip", "Sample Saga 2.zip"),
            ("Sample Saga 1+2.zip", "Sample Saga 2.zip"),
            ("Sample Saga 1・2.zip", "Sample Saga 2.zip"),
            ("Sample Saga 1&2.zip", "Sample Saga 2.zip"),
            ("Sample Saga 第1巻〜第3巻.zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga 3巻セット.zip", "Sample Saga 3巻.zip"),
            ("Sample Saga 全3巻.zip", "Sample Saga 3巻.zip"),
            ("Sample Saga 全3巻.zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga 第3巻 2.zip", "Sample Saga 第3巻.zip"),
            // unfinished downloads are not the book
            ("Sample Saga 第3巻.zip.part", "Sample Saga 第3巻.zip"),
        ];
        for (a, b) in pairs {
            assert!(!same(a, b), "{a:?} and {b:?} must not match");
            assert!(!same(b, a), "{b:?} and {a:?} must not match");
        }
    }

    /// Names that told the previous parser nothing: two different brackets in
    /// front, markers and part / season numbers next to a real volume, and a
    /// lone `V` in front of the number.
    #[test]
    fn brackets_in_front_and_markers_beside_a_volume_keep_books_apart() {
        let pairs = [
            ("[作者A] 短編集.zip", "[作者B] 短編集.zip"),
            ("(作者A) 画集.zip", "(作者B) 画集.zip"),
            ("(カラー) Sample Saga 3.zip", "(モノクロ) Sample Saga 3.zip"),
            ("[英語版] Sample Saga 3.zip", "[日本語版] Sample Saga 3.zip"),
            ("[小説] Sample Saga 3.zip", "[漫画] Sample Saga 3.zip"),
            ("[A] Title 3.zip", "[B] Title 3.zip"),
            ("[続編] Sample Saga 3.zip", "Sample Saga 3.zip"),
            ("【続】Sample Saga 3.zip", "Sample Saga 3.zip"),
            ("[アンソロジー] Sample Saga 3.zip", "Sample Saga 3.zip"),
            ("[2024] Sample Saga 3.zip", "[2025] Sample Saga 3.zip"),
            // two halves of one volume are two files
            ("Sample Saga 第3巻 (1).zip", "Sample Saga 第3巻 (2).zip"),
            ("Sample Saga 第3巻 (1).zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga (第2部) 第3巻.zip", "Sample Saga 第3巻.zip"),
            ("[第2部] Sample Saga 03.zip", "Sample Saga 03.zip"),
            ("Sample Saga [2期] 03.zip", "Sample Saga 03.zip"),
            ("Sample Saga (2) 第3巻.zip", "Sample Saga 第3巻.zip"),
            ("Sample Saga (v2) 03.zip", "Sample Saga 03.zip"),
            ("Sample Saga (2) 第3巻.zip", "Sample Saga (3) 第3巻.zip"),
            ("Sample Saga V 3.zip", "Sample Saga 3.zip"),
            ("Sample Saga Ⅴ 3.zip", "Sample Saga 3.zip"),
        ];
        for (a, b) in pairs {
            assert!(!same(a, b), "{a:?} and {b:?} must not match");
            assert!(!same(b, a), "{b:?} and {a:?} must not match");
        }
        // a bracket in front on one side only is what it always was: noise
        for (a, b) in [
            ("(カラー) Sample Saga 3.zip", "Sample Saga 3.zip"),
            ("[Author] Sample Saga 03.zip", "Sample Saga 03.zip"),
            ("Sample Saga v3.zip", "Sample Saga vol.3.zip"),
            (
                "Sample Saga 第3巻 (2) [Raw].zip",
                "Sample Saga 第3巻 (2).zip",
            ),
        ] {
            assert!(same(a, b), "{a:?} and {b:?} must match");
        }
        // the author bracket is carried by the key, and survives a trip
        // through JSON (the UI hands the key back unchanged)
        let key = title_key("[作者A] 短編集.zip").unwrap();
        assert!(!key.variant.is_empty());
        let long = title_key("[作者A] Sample Saga 3.zip").unwrap();
        assert!(!key.variant.is_empty());
        let back: TitleKey = serde_json::from_str(&serde_json::to_string(&key).unwrap()).unwrap();
        assert_eq!(back, key);
        // a key from a UI build that does not know the field still works
        let old: TitleKey =
            serde_json::from_str(r#"{"title":"Sample Saga","volume":"3","part":""}"#).unwrap();
        assert!(keys_equal(&old, &long));
        assert!(title_key("Sample Saga 3").unwrap().variant.is_empty());
    }

    #[test]
    fn unlisted_generic_names_are_not_meaningful_and_short_ones_are_weak() {
        for n in [
            "book_01.zip",
            "Book 1.zip",
            "comic01.zip",
            "本1.zip",
            "コミック 1.zip",
            "コミック1.zip",
            "新刊 3.zip",
            "order_1234_01.zip",
            "manga 12.zip",
        ] {
            let key = title_key(n).unwrap();
            assert!(!is_meaningful(&key), "{n} must be generic");
        }
        let weak = |n: &str| is_weak(&title_key(n).unwrap());
        assert!(weak("Ab 3.zip"));
        assert!(weak("あ 3.zip"));
        assert!(weak("New Book Xyz 3.zip"));
        assert!(!weak("Scan Saga 3.zip"));
        assert!(!weak("Unlisted Book 第01巻.zip"));
        assert!(!weak("Sample Saga 3.zip"));
        assert!(!weak("サンプル物語 3.zip"));
        // a weak title is "there" only with equal, known sizes
        let k = title_key("Ab 3.zip").unwrap();
        let mut set = std::collections::HashSet::new();
        insert_key(&mut set, &k, Some(100));
        assert!(contains_key(&set, &k, Some(100)));
        assert!(!contains_key(&set, &k, Some(101)));
        assert!(!contains_key(&set, &k, None));
        let mut set = std::collections::HashSet::new();
        insert_key(&mut set, &k, None);
        assert!(!contains_key(&set, &k, None));
        // a strong one does not care
        let k = title_key("Sample Saga 3.zip").unwrap();
        let mut set = std::collections::HashSet::new();
        insert_key(&mut set, &k, Some(100));
        assert!(contains_key(&set, &k, Some(1)));
        assert!(contains_key(&set, &k, None));
    }

    /// One side with a bracket in front, the other without: the same book
    /// listed twice, but for a short title only when the sizes agree. A `(n)`
    /// at the end beside a volume likewise.
    #[test]
    fn one_sided_brackets_and_counters_need_equal_sizes() {
        let has = |disk: &str, dsize: Option<u64>, link: &str, lsize: Option<u64>| {
            let mut set = std::collections::HashSet::new();
            insert_key(&mut set, &title_key(disk).unwrap(), dsize);
            contains_key(&set, &title_key(link).unwrap(), lsize)
        };
        // a short title: the bracket on one side only
        assert!(!has("[作者A] 短編集.zip", Some(9), "短編集.zip", Some(8)));
        assert!(!has("[作者A] 短編集.zip", Some(9), "短編集.zip", None));
        assert!(!has("[作者A] 短編集.zip", None, "短編集.zip", Some(9)));
        assert!(has("[作者A] 短編集.zip", Some(9), "短編集.zip", Some(9)));
        assert!(!has("画集.zip", Some(9), "[作者B] 画集.zip", Some(8)));
        assert!(has("画集.zip", Some(9), "[作者B] 画集.zip", Some(9)));
        // the same bracket on both sides needs nothing
        assert!(has(
            "[作者A] 短編集.zip",
            Some(9),
            "[作者A] 短編集.zip",
            Some(8)
        ));
        // a longer title keeps the plain rule
        assert!(has(
            "[作者A] Sample Saga 3.zip",
            Some(9),
            "Sample Saga 3.zip",
            Some(8)
        ));
        assert!(has(
            "Sample Saga 3.zip",
            None,
            "[作者A] Sample Saga 3.zip",
            None
        ));
        // a counter on one side only
        assert!(!has(
            "Sample Saga 第3巻.zip",
            Some(9),
            "Sample Saga 第3巻 (1).zip",
            Some(8)
        ));
        assert!(!has(
            "Sample Saga 第3巻.zip",
            Some(9),
            "Sample Saga 第3巻 (1).zip",
            None
        ));
        assert!(has(
            "Sample Saga 第3巻.zip",
            Some(9),
            "Sample Saga 第3巻 (1).zip",
            Some(9)
        ));
        assert!(!has(
            "Sample Saga 第3巻 (1).zip",
            Some(9),
            "Sample Saga 第3巻.zip",
            Some(8)
        ));
        assert!(has(
            "Sample Saga 第3巻 (1).zip",
            Some(9),
            "Sample Saga 第3巻.zip",
            Some(9)
        ));
        // two different counters are two files, whatever the sizes
        assert!(!has(
            "Sample Saga 第3巻 (1).zip",
            Some(9),
            "Sample Saga 第3巻 (2).zip",
            Some(9)
        ));
        assert!(has(
            "Sample Saga 第3巻 (2).zip",
            Some(9),
            "Sample Saga 第3巻 (2).zip",
            Some(8)
        ));
        // the key of a counter name still carries the volume
        assert_eq!(
            k("Sample Saga 第3巻 (2).zip"),
            ("Sample Saga".into(), "3".into())
        );
    }

    #[test]
    fn duplicate_signatures_ignore_the_bracket_in_front_only() {
        let sig = |n: &str| title_key(n).and_then(|k| duplicate_signature(&k));
        let a = sig("[ServiceA] Sample Saga 第03巻.zip");
        assert!(a.is_some());
        assert_eq!(a, sig("[ServiceB] Sample Saga v3 [Raw].rar"));
        assert_eq!(a, sig("Sample Saga 3.cbz"));
        for other in [
            "Sample Saga 第04巻.zip",
            "Sample Saga 第03巻 特装版.zip",
            "Sample Saga 第03巻.part1.rar",
            "Sample Saga 第03巻 (1).zip",
            "Sample Saga 第3話.zip",
            "Sample Saga Gaiden 第03巻.zip",
        ] {
            assert_ne!(a, sig(other), "{other}");
        }
        // no clear volume, generic or weak title: never grouped
        for n in [
            "Sample Saga.zip",
            "book_01.zip",
            "Ab 3.zip",
            "第3巻.zip",
            "[A] 短編集.zip",
        ] {
            assert_eq!(sig(n), None, "{n}");
        }
        // loose lookups: two different brackets on a clear volume
        let mut set = std::collections::HashSet::new();
        insert_key(
            &mut set,
            &title_key("[ServiceA] Sample Saga 第05巻.zip").unwrap(),
            Some(1),
        );
        let has =
            |n: &str, loose: bool| contains_key_with(&set, &title_key(n).unwrap(), Some(9), loose);
        assert!(has("[ServiceB] Sample Saga 第05巻.zip", true));
        assert!(!has("[ServiceB] Sample Saga 第05巻.zip", false));
        assert!(!has("[ServiceB] Sample Saga 第06巻.zip", true));
        assert!(!has("[ServiceB] Sample Saga 第05巻 特装版.zip", true));
        let mut set = std::collections::HashSet::new();
        insert_key(
            &mut set,
            &title_key("[ServiceA] 短編集 第05巻.zip").unwrap(),
            Some(1),
        );
        // a short single word is not weak by itself, but a volume-less
        // name never gets the loose rule
        assert!(!contains_key_with(
            &set,
            &title_key("[ServiceB] 短編集.zip").unwrap(),
            Some(1),
            true
        ));
    }

    /// Different brackets in front that name a category, format, language or
    /// colour edition are two books; a collection title is never merged by
    /// its bracket; the owner's real case still merges.
    #[test]
    fn duplicate_rule_keeps_categories_and_collections_apart() {
        let sig = |n: &str| title_key(n).and_then(|k| duplicate_signature(&k));
        for (a, b) in [
            ("[作者A] 短編集 2.zip", "[作者B] 短編集 2.zip"),
            ("[作者A] 作品集 第1巻.zip", "[作者B] 作品集 第1巻.zip"),
            ("[作者A] 傑作選 第1巻.zip", "[作者B] 傑作選 第1巻.zip"),
            ("[Author A] Collection 3.zip", "[Author B] Collection 3.zip"),
            (
                "(一般小説) [作者] 夜明けの測量士 第03巻.zip",
                "(一般コミック) [作者] 夜明けの測量士 第03巻.zip",
            ),
            ("[小説] 夜明けの測量士 3.zip", "[漫画] 夜明けの測量士 3.zip"),
            (
                "[ライトノベル] 夜明けの測量士 3.zip",
                "[コミック] 夜明けの測量士 3.zip",
            ),
            (
                "[カラー版] 夜明けの測量士 3.zip",
                "[モノクロ版] 夜明けの測量士 3.zip",
            ),
            (
                "[英語版] 夜明けの測量士 3.zip",
                "[日本語版] 夜明けの測量士 3.zip",
            ),
            (
                "(English) Dawn Surveyor 3.zip",
                "(Japanese) Dawn Surveyor 3.zip",
            ),
            ("[小説] 夜明けの測量士 3.zip", "夜明けの測量士 3.zip"),
            (
                "夜明けの測量士 [白黒版] 3.zip",
                "夜明けの測量士 [カラー版] 3.zip",
            ),
        ] {
            assert!(
                sig(a).is_none() || sig(a) != sig(b),
                "{a:?} and {b:?} must not be duplicates"
            );
        }
        // the owner's real case: two scan services, a clear title
        assert!(sig("[スキャンA] 夜明けの測量士 第01巻.zip").is_some());
        assert_eq!(
            sig("[スキャンA] 夜明けの測量士 第01巻.zip"),
            sig("[スキャンB] 夜明けの測量士 第01巻.zip")
        );
        assert_eq!(
            sig("[ServiceA] Dawn Surveyor 3.zip"),
            sig("[ServiceB] Dawn Surveyor 3.zip")
        );
        // the same category on both sides still merges
        assert_eq!(
            sig("[小説][スキャンA] 夜明けの測量士 3.zip"),
            sig("[小説][スキャンB] 夜明けの測量士 3.zip")
        );
        // and the existing-file lookup follows the same rule
        let mut set = std::collections::HashSet::new();
        insert_key(
            &mut set,
            &title_key("[小説] 夜明けの測量士 3.zip").unwrap(),
            Some(1),
        );
        let has = |n: &str| contains_key_with(&set, &title_key(n).unwrap(), Some(9), true);
        assert!(!has("[漫画] 夜明けの測量士 3.zip"));
        assert!(has("[小説] 夜明けの測量士 3.zip"));
        let mut set = std::collections::HashSet::new();
        insert_key(
            &mut set,
            &title_key("[作者A] 短編集 2.zip").unwrap(),
            Some(1),
        );
        assert!(!contains_key_with(
            &set,
            &title_key("[作者B] 短編集 2.zip").unwrap(),
            Some(9),
            true
        ));
        let mut set = std::collections::HashSet::new();
        insert_key(
            &mut set,
            &title_key("[スキャンA] 夜明けの測量士 3.zip").unwrap(),
            Some(1),
        );
        assert!(contains_key_with(
            &set,
            &title_key("[スキャンB] 夜明けの測量士 3.zip").unwrap(),
            Some(9),
            true
        ));
    }

    #[test]
    fn the_bracket_in_front_is_a_wildcard_for_set_lookups_too() {
        let mut set = std::collections::HashSet::new();
        insert_key(&mut set, &title_key("[作者A] 短編集.zip").unwrap(), Some(5));
        let has = |n: &str| contains_key(&set, &title_key(n).unwrap(), Some(5));
        assert!(has("短編集.zip"));
        assert!(has("[作者A] 短編集.zip"));
        assert!(!has("[作者B] 短編集.zip"));
        let mut set = std::collections::HashSet::new();
        insert_key(&mut set, &title_key("短編集.zip").unwrap(), Some(5));
        let has = |n: &str| contains_key(&set, &title_key(n).unwrap(), Some(5));
        assert!(has("[作者A] 短編集.zip"));
        assert!(has("[作者B] 短編集.zip"));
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
    fn keys_of_empty_digit_or_generic_titles_never_match() {
        for n in [
            "001.zip",
            "1984.zip",
            "scan_0017.part1.rar",
            "Scan_0017.zip",
            "IMG_1234.zip",
            "image 3.zip",
            "page12.zip",
            "新しいフォルダー.zip",
            "a.zip",
            "第3巻.zip",
            "v02.zip",
        ] {
            if let Some(key) = title_key(n) {
                assert!(!is_meaningful(&key), "{n} must be generic");
                assert!(!keys_equal(&key, &key), "{n} must never equal itself");
            }
        }
        for n in ["Sample Saga.zip", "Scan Saga 3.zip", "サンプル物語 3.zip"] {
            assert!(is_meaningful(&title_key(n).unwrap()), "{n}");
        }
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

    #[test]
    fn hostile_input_is_cheap() {
        use std::time::Instant;
        // Unmatched openers used to cost a scan to the end each: quadratic.
        let t = Instant::now();
        for s in [
            "[".repeat(300_000),
            "(".repeat(300_000),
            "[(".repeat(150_000),
            format!("{}{}", "[".repeat(150_000), "]".repeat(150_000)),
            "「".repeat(300_000),
            "第".repeat(300_000),
            "1".repeat(300_000),
            "a ".repeat(300_000),
            format!("{}x", ".part1".repeat(60_000)),
        ] {
            let _ = clean_title(&s);
            let _ = title_key(&s);
            let _ = fold(&s);
            let _ = normalize_volume(&s);
        }
        assert!(
            t.elapsed() < std::time::Duration::from_secs(3),
            "too slow: {:?}",
            t.elapsed()
        );
        // and the same inside the split scan itself, below the length cap
        let t = Instant::now();
        let s = "[".repeat(MAX_NAME_CHARS);
        for _ in 0..2000 {
            let _ = split_groups(&s);
        }
        assert!(t.elapsed() < std::time::Duration::from_secs(3));
        // a multi-byte character at the cut is not split
        let s = "あ".repeat(MAX_NAME_CHARS + 5) + " 第3巻";
        assert!(title_key(&s).is_some());
    }

    #[test]
    fn linear_bracket_split_pairs_like_before() {
        let segs = split_groups("a [b (c) d] e (f");
        let mut text = String::new();
        let mut groups = vec![];
        for s in segs {
            match s {
                Seg::Text(t) => text.push_str(&t),
                Seg::Group { inner, .. } => groups.push(inner),
            }
        }
        assert_eq!(groups, vec!["b (c) d".to_string()]);
        assert_eq!(text, "a  e (f");
    }
}
