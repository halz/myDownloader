//! Entry-name handling: decoding, path safety and Windows sanitising.

use crate::ExtractError;
use std::path::PathBuf;

const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

fn decode_cp437(raw: &[u8]) -> String {
    let high: Vec<char> = CP437_HIGH.chars().collect();
    raw.iter()
        .map(|&b| {
            if b < 0x80 {
                b as char
            } else {
                high[(b - 0x80) as usize]
            }
        })
        .collect()
}

/// Decodes a raw zip entry name: UTF-8 if valid, else Shift_JIS (CP932) if it
/// decodes without errors, else CP437.
pub(crate) fn decode_zip_name(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    if let Some(s) = encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(raw)
    {
        return s.into_owned();
    }
    decode_cp437(raw)
}

fn is_reserved_device(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or("");
    let up = stem.trim_end().to_ascii_uppercase();
    matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((up.starts_with("COM") || up.starts_with("LPT"))
            && up.len() == 4
            && matches!(up.as_bytes()[3], b'1'..=b'9'))
}

fn sanitize_component(c: &str) -> String {
    let mut s: String = c
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            ch if (ch as u32) < 0x20 => '_',
            ch => ch,
        })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    if s.is_empty() {
        return "_".to_string();
    }
    if is_reserved_device(&s) {
        s.insert(0, '_');
    }
    // Keep within the common 255-byte file name limit.
    if s.len() > 255 {
        let mut cut = 255;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    s
}

/// Turns an entry name into a safe relative path.
///
/// `Err(UnsafePath)` for absolute paths, drive/UNC prefixes, `..` components
/// and NUL bytes. `Ok(None)` when the name has no components (e.g. `./`).
pub(crate) fn entry_rel_path(raw: &str) -> Result<Option<PathBuf>, ExtractError> {
    let unsafe_path = || ExtractError::UnsafePath(raw.to_string());
    if raw.contains('\0') {
        return Err(unsafe_path());
    }
    let norm = raw.replace('\\', "/");
    if norm.starts_with('/') {
        return Err(unsafe_path());
    }
    let b = norm.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Err(unsafe_path());
    }
    let mut out = PathBuf::new();
    for comp in norm.split('/') {
        match comp {
            "" | "." => {}
            ".." => return Err(unsafe_path()),
            c => out.push(sanitize_component(c)),
        }
    }
    if out.as_os_str().is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cp437_table_complete() {
        assert_eq!(CP437_HIGH.chars().count(), 128);
        assert_eq!(decode_cp437(&[0x80, 0x41, 0xE1]), "ÇAß");
    }

    #[test]
    fn decode_order() {
        assert_eq!(decode_zip_name("日本語.txt".as_bytes()), "日本語.txt");
        // "テスト" in Shift_JIS
        assert_eq!(
            decode_zip_name(&[0x83, 0x65, 0x83, 0x58, 0x83, 0x67]),
            "テスト"
        );
        // Invalid in both UTF-8 and Shift_JIS -> CP437
        assert_eq!(decode_zip_name(&[0x81, 0x20, 0x82]), "ü é");
    }

    #[test]
    fn unsafe_names() {
        for n in [
            "../a",
            "a/../b",
            "/etc/passwd",
            "\\x",
            "C:\\x",
            "c:/x",
            "a\\..\\b",
            "a\0b",
        ] {
            assert!(
                matches!(entry_rel_path(n), Err(ExtractError::UnsafePath(_))),
                "{n}"
            );
        }
    }

    #[test]
    fn safe_and_sanitized() {
        assert_eq!(
            entry_rel_path("a/b.txt").unwrap().unwrap(),
            PathBuf::from("a/b.txt")
        );
        assert_eq!(
            entry_rel_path("a\\b.txt").unwrap().unwrap(),
            PathBuf::from("a/b.txt")
        );
        assert_eq!(
            entry_rel_path("./a//b/").unwrap().unwrap(),
            PathBuf::from("a/b")
        );
        assert_eq!(entry_rel_path("./").unwrap(), None);
        assert_eq!(
            entry_rel_path("a?b*c.txt").unwrap().unwrap(),
            PathBuf::from("a_b_c.txt")
        );
        assert_eq!(
            entry_rel_path("con.txt").unwrap().unwrap(),
            PathBuf::from("_con.txt")
        );
        assert_eq!(
            entry_rel_path("dir/NUL").unwrap().unwrap(),
            PathBuf::from("dir/_NUL")
        );
        assert_eq!(
            entry_rel_path("lpt1").unwrap().unwrap(),
            PathBuf::from("_lpt1")
        );
        assert_eq!(
            entry_rel_path("com10").unwrap().unwrap(),
            PathBuf::from("com10")
        );
        assert_eq!(
            entry_rel_path("name. .").unwrap().unwrap(),
            PathBuf::from("name")
        );
        assert_eq!(entry_rel_path("...").unwrap().unwrap(), PathBuf::from("_"));
    }
}
