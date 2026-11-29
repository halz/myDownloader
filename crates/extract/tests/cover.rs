//! Tests for `read_cover`. Fixtures are generated in-process (zip, 7z) or are
//! the small rar files in `tests/fixtures/` (none of which holds an image).

use mydownloader_extract::*;
use sevenz_rust2::{
    encoder_options::AesEncoderOptions, ArchiveEntry, ArchiveWriter, EncoderMethod, Password,
    SourceReader,
};
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipWriter};

// ---------------------------------------------------------------- helpers

fn p(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

fn make_zip(
    entries: &[(&str, Vec<u8>)],
    method: CompressionMethod,
    aes: Option<&str>,
    empty_dirs: &[&str],
) -> Vec<u8> {
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    for d in empty_dirs {
        w.add_directory(*d, SimpleFileOptions::default()).unwrap();
    }
    for (name, data) in entries {
        let mut o = SimpleFileOptions::default().compression_method(method);
        if let Some(pw) = aes {
            o = o.with_aes_encryption(AesMode::Aes256, pw);
        }
        w.start_file(*name, o).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    for (i, slot) in t.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *slot = c;
    }
    t
}

/// Hand-built zip with classic ZipCrypto (the zip crate cannot write it).
fn make_zipcrypto(entries: &[(&str, Vec<u8>)], password: &str) -> Vec<u8> {
    let t = crc_table();
    let crc = |c: u32, b: u8| t[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    let file_crc = |d: &[u8]| !d.iter().fold(!0u32, |c, &b| crc(c, b));
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let mut k = [0x1234_5678u32, 0x2345_6789, 0x3456_7890];
        let update = |k: &mut [u32; 3], b: u8| {
            k[0] = crc(k[0], b);
            k[1] = k[1]
                .wrapping_add(k[0] & 0xff)
                .wrapping_mul(134_775_813)
                .wrapping_add(1);
            k[2] = crc(k[2], (k[1] >> 24) as u8);
        };
        for &b in password.as_bytes() {
            update(&mut k, b);
        }
        let c = file_crc(data);
        let mut plain = vec![7u8; 11];
        plain.push((c >> 24) as u8);
        plain.extend_from_slice(data);
        let enc: Vec<u8> = plain
            .iter()
            .map(|&b| {
                let tmp = (k[2] | 2) as u16;
                let ks = ((tmp.wrapping_mul(tmp ^ 1)) >> 8) as u8;
                update(&mut k, b);
                b ^ ks
            })
            .collect();
        let offset = out.len() as u32;
        let mut common = Vec::new();
        common.extend_from_slice(&1u16.to_le_bytes()); // flags: encrypted
        common.extend_from_slice(&0u16.to_le_bytes()); // stored
        common.extend_from_slice(&0u16.to_le_bytes()); // time
        common.extend_from_slice(&0x21u16.to_le_bytes()); // date
        common.extend_from_slice(&c.to_le_bytes());
        common.extend_from_slice(&(enc.len() as u32).to_le_bytes());
        common.extend_from_slice(&(data.len() as u32).to_le_bytes());
        common.extend_from_slice(&(name.len() as u16).to_le_bytes());
        common.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&common);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&enc);
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&common);
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // int attr
        central.extend_from_slice(&0u32.to_le_bytes()); // ext attr
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_off = out.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(central.len() as u32).to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn write_split(dir: &Path, base: &str, bytes: &[u8], parts: usize) -> Vec<PathBuf> {
    let chunk = bytes.len().div_ceil(parts);
    bytes
        .chunks(chunk)
        .enumerate()
        .map(|(i, c)| {
            let path = p(dir, &format!("{base}.{:03}", i + 1));
            fs::write(&path, c).unwrap();
            path
        })
        .collect()
}

/// `encrypt_header` only matters with a password.
fn make_7z(
    entries: &[(&str, Vec<u8>)],
    password: Option<&str>,
    encrypt_header: bool,
    solid: bool,
) -> Vec<u8> {
    let mut w = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    if let Some(pw) = password {
        w.set_content_methods(vec![
            AesEncoderOptions::new(Password::new(pw)).into(),
            EncoderMethod::LZMA2.into(),
        ]);
        w.set_encrypt_header(encrypt_header);
    }
    if solid {
        let metas: Vec<ArchiveEntry> = entries
            .iter()
            .map(|(n, _)| ArchiveEntry::new_file(n))
            .collect();
        let readers: Vec<SourceReader<&[u8]>> = entries
            .iter()
            .map(|(_, d)| SourceReader::new(&d[..]))
            .collect();
        w.push_archive_entries(metas, readers).unwrap();
    } else {
        for (name, data) in entries {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(&data[..]))
                .unwrap();
        }
    }
    w.finish().unwrap().into_inner()
}

/// Deterministic, hard to compress "image" bytes that start like a JPEG.
fn img(name: &str, len: usize) -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0];
    v.extend_from_slice(name.as_bytes());
    let mut x = name
        .bytes()
        .fold(12345u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    while v.len() < len {
        x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        v.push((x >> 24) as u8);
    }
    v
}

fn entries_of(names: &[&str]) -> Vec<(String, Vec<u8>)> {
    names.iter().map(|n| (n.to_string(), img(n, 400))).collect()
}

fn borrowed(e: &[(String, Vec<u8>)]) -> Vec<(&str, Vec<u8>)> {
    e.iter().map(|(n, d)| (n.as_str(), d.clone())).collect()
}

fn pws(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn set_of(path: &Path) -> ArchiveSet {
    let sets = find_archive_sets(&[path.to_path_buf()]);
    assert_eq!(sets.len(), 1, "{path:?}");
    sets.into_iter().next().unwrap()
}

fn fixture(name: &str, dir: &Path) -> PathBuf {
    let dst = dir.join(name);
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
        &dst,
    )
    .unwrap();
    dst
}

fn dir_listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[derive(Clone, Copy, Debug)]
enum Fmt {
    ZipStored,
    ZipDeflated,
    SevenZ,
    SevenZSolid,
}

const FORMATS: [Fmt; 4] = [
    Fmt::ZipStored,
    Fmt::ZipDeflated,
    Fmt::SevenZ,
    Fmt::SevenZSolid,
];

fn build(fmt: Fmt, entries: &[(&str, Vec<u8>)]) -> (Vec<u8>, &'static str) {
    match fmt {
        Fmt::ZipStored => (
            make_zip(entries, CompressionMethod::Stored, None, &[]),
            "a.zip",
        ),
        Fmt::ZipDeflated => (
            make_zip(entries, CompressionMethod::Deflated, None, &[]),
            "a.zip",
        ),
        Fmt::SevenZ => (make_7z(entries, None, true, false), "a.7z"),
        Fmt::SevenZSolid => (make_7z(entries, None, true, true), "a.7z"),
    }
}

/// Writes the archive to a fresh directory and reads its cover.
fn cover(fmt: Fmt, entries: &[(&str, Vec<u8>)], max: u64) -> Option<CoverImage> {
    let tmp = tempfile::tempdir().unwrap();
    let (bytes, name) = build(fmt, entries);
    let f = p(tmp.path(), name);
    fs::write(&f, bytes).unwrap();
    let before = dir_listing(tmp.path());
    let r = read_cover(&set_of(&f), &[], max).unwrap_or_else(|e| panic!("{fmt:?}: {e:?}"));
    assert_eq!(dir_listing(tmp.path()), before, "nothing may be written");
    r
}

fn cover_name(fmt: Fmt, names: &[&str]) -> Option<String> {
    let e = entries_of(names);
    cover(fmt, &borrowed(&e), u64::MAX).map(|c| c.entry_name)
}

// ---------------------------------------------------------------- ordering

#[test]
fn natural_ordering_cases() {
    let cases: &[(&[&str], &str)] = &[
        (&["10.jpg", "2.jpg"], "2.jpg"),
        (&["10.jpg", "9.jpg", "1.jpg", "100.jpg"], "1.jpg"),
        (&["002.jpg", "001.jpg", "010.jpg"], "001.jpg"),
        (&["p10.png", "p9.png", "p100.png"], "p9.png"),
        // files before sub-directories at every level
        (&["a/001.jpg", "cover.jpg"], "cover.jpg"),
        (&["a/001.jpg", "zzz.jpg"], "zzz.jpg"),
        (&["a/10.jpg", "a/2.jpg", "a/b/1.jpg"], "a/2.jpg"),
        (&["a/b/1.jpg", "a/10.jpg"], "a/10.jpg"),
        (&["a/b/c/1.jpg", "a/b/2.jpg", "a/3.jpg"], "a/3.jpg"),
        // sub-directories compared by natural order
        (&["ch10/1.jpg", "ch2/1.jpg", "ch1/9.jpg"], "ch1/9.jpg"),
        (&["ch10/1.jpg", "ch2/1.jpg"], "ch2/1.jpg"),
        // case-insensitive
        (&["B/1.jpg", "a/2.jpg"], "a/2.jpg"),
        (&["b.JPG", "A.png"], "A.png"),
        (&["B.jpg", "a.jpg"], "a.jpg"),
        (&["Ch2/p1.jpg", "ch10/p1.jpg", "CH1/p5.jpg"], "CH1/p5.jpg"),
        (&["dir/x.jpg", "DIR/a.jpg"], "DIR/a.jpg"),
        // extensions
        (&["9.txt", "8.jpeg", "7.JPEG"], "7.JPEG"),
        (&["1.webp"], "1.webp"),
        (&["1.gif"], "1.gif"),
        (&["1.bmp"], "1.bmp"),
        (&["1.AVIF"], "1.AVIF"),
        (&["1.png"], "1.png"),
    ];
    for fmt in FORMATS {
        for (names, want) in cases {
            assert_eq!(
                cover_name(fmt, names).as_deref(),
                Some(*want),
                "{fmt:?} {names:?}"
            );
        }
    }
}

#[test]
fn junk_and_non_images_are_ignored() {
    let names = [
        "__MACOSX/1.jpg",
        "__macosx/a/0.jpg",
        "._0.jpg",
        "dir/._1.jpg",
        ".DS_Store",
        "Thumbs.db",
        "thumbs.db",
        "0.txt",
        "1.jpg.txt",
        "0.jpg.zip",
        "readme",
        "5.jpg",
        "7.png",
    ];
    for fmt in FORMATS {
        assert_eq!(cover_name(fmt, &names).as_deref(), Some("5.jpg"), "{fmt:?}");
        assert_eq!(cover_name(fmt, &names[..11]), None, "{fmt:?}");
    }
}

#[test]
fn no_image_gives_none() {
    for fmt in FORMATS {
        assert!(cover(fmt, &[], u64::MAX).is_none(), "{fmt:?} empty");
        assert!(
            cover(
                fmt,
                &[("a.txt", b"x".to_vec()), ("d/b.pdf", b"y".to_vec())],
                u64::MAX
            )
            .is_none(),
            "{fmt:?}"
        );
    }
}

#[test]
fn bytes_are_identical_to_the_original() {
    let original = img("1.jpg", 70_000);
    let entries = vec![
        ("2.jpg", img("2.jpg", 3_000)),
        ("1.jpg", original.clone()),
        ("notes.txt", b"text".to_vec()),
    ];
    for fmt in FORMATS {
        let c = cover(fmt, &entries, u64::MAX).unwrap();
        assert_eq!(c.entry_name, "1.jpg", "{fmt:?}");
        assert!(c.bytes == original, "{fmt:?}");
    }
}

#[test]
fn solid_7z_cover_after_other_entries() {
    // The cover is the last entry of one solid block, behind large data.
    let entries = vec![
        ("a.txt", img("a", 200_000)),
        ("b.txt", img("b", 200_000)),
        ("z/9.jpg", img("9", 5_000)),
        ("z/1.jpg", img("1", 5_000)),
    ];
    let c = cover(Fmt::SevenZSolid, &entries, u64::MAX).unwrap();
    assert_eq!(c.entry_name, "z/1.jpg");
    assert!(c.bytes == img("1", 5_000));
}

// -------------------------------------------------------------- max_bytes

#[test]
fn max_bytes_skips_large_entries() {
    let entries = vec![
        ("1.jpg", img("1", 5_000)),
        ("2.jpg", img("2", 1_000)),
        ("3.jpg", img("3", 100)),
    ];
    for fmt in FORMATS {
        let c = cover(fmt, &entries, 1_000).unwrap();
        assert_eq!(c.entry_name, "2.jpg", "{fmt:?} boundary is inclusive");
        assert!(c.bytes == img("2", 1_000));
        let c = cover(fmt, &entries, 999).unwrap();
        assert_eq!(c.entry_name, "3.jpg", "{fmt:?}");
        assert!(cover(fmt, &entries, 99).is_none(), "{fmt:?} all too large");
        assert!(cover(fmt, &entries, 0).is_none(), "{fmt:?} zero");
    }
}

// -------------------------------------------------------------- passwords

#[test]
fn zip_aes_passwords() {
    let tmp = tempfile::tempdir().unwrap();
    let f = p(tmp.path(), "e.zip");
    let e = entries_of(&["2.jpg", "1.jpg"]);
    fs::write(
        &f,
        make_zip(
            &borrowed(&e),
            CompressionMethod::Deflated,
            Some("s3cret"),
            &[],
        ),
    )
    .unwrap();
    let set = set_of(&f);
    for given in [pws(&[]), pws(&["bad", "worse"])] {
        let r = read_cover(&set, &given, u64::MAX);
        assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    }
    let c = read_cover(&set, &pws(&["bad", "", "s3cret"]), u64::MAX)
        .unwrap()
        .unwrap();
    assert_eq!(c.entry_name, "1.jpg");
    assert!(c.bytes == e[1].1);
}

#[test]
fn zip_zipcrypto_passwords() {
    let tmp = tempfile::tempdir().unwrap();
    let f = p(tmp.path(), "zc.zip");
    let e = entries_of(&["2.jpg", "1.jpg"]);
    fs::write(&f, make_zipcrypto(&borrowed(&e), "pässword")).unwrap();
    let set = set_of(&f);
    for given in [pws(&[]), pws(&["bad", "worse"])] {
        let r = read_cover(&set, &given, u64::MAX);
        assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    }
    let c = read_cover(&set, &pws(&["bad", "pässword"]), u64::MAX)
        .unwrap()
        .unwrap();
    assert_eq!(c.entry_name, "1.jpg");
    assert!(c.bytes == e[1].1);
}

#[test]
fn sevenz_passwords() {
    let e = entries_of(&["2.jpg", "1.jpg"]);
    for (encrypt_header, solid) in [(true, false), (false, false), (true, true), (false, true)] {
        let tmp = tempfile::tempdir().unwrap();
        let f = p(tmp.path(), "e.7z");
        fs::write(
            &f,
            make_7z(&borrowed(&e), Some("pw1"), encrypt_header, solid),
        )
        .unwrap();
        let set = set_of(&f);
        let tag = format!("encrypted headers: {encrypt_header}, solid: {solid}");
        for given in [pws(&[]), pws(&["bad", "worse"])] {
            let r = read_cover(&set, &given, u64::MAX);
            assert!(
                matches!(r, Err(ExtractError::WrongPassword)),
                "{tag}: {r:?}"
            );
        }
        let c = read_cover(&set, &pws(&["bad", "pw1"]), u64::MAX)
            .unwrap_or_else(|err| panic!("{tag}: {err:?}"))
            .unwrap();
        assert_eq!(c.entry_name, "1.jpg", "{tag}");
        assert!(c.bytes == e[1].1, "{tag}");
    }
}

// ----------------------------------------------------------------- splits

#[test]
fn split_zip_and_7z() {
    let e = entries_of(&["3.jpg", "1.jpg", "2.jpg"]);
    let entries: Vec<(&str, Vec<u8>)> = e
        .iter()
        .map(|(n, _)| (n.as_str(), img(n, 20_000)))
        .collect();
    let want = img("1.jpg", 20_000);
    for (base, bytes) in [
        (
            "d.zip",
            make_zip(&entries, CompressionMethod::Stored, None, &[]),
        ),
        ("d.7z", make_7z(&entries, None, true, false)),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let vols = write_split(tmp.path(), base, &bytes, 4);
        assert_eq!(vols.len(), 4);
        let sets = find_archive_sets(&vols);
        assert_eq!(sets.len(), 1);
        let c = read_cover(&sets[0], &[], u64::MAX).unwrap().unwrap();
        assert_eq!(c.entry_name, "1.jpg", "{base}");
        assert!(c.bytes == want, "{base}");

        // last volume missing
        let sets = find_archive_sets(&vols[..3]);
        match read_cover(&sets[0], &[], u64::MAX) {
            Err(ExtractError::MissingVolume(n)) => assert_eq!(n, format!("{base}.004")),
            other => panic!("{base}: {other:?}"),
        }
        // gap in the middle
        let mut gap = vols.clone();
        gap.remove(1);
        let sets = find_archive_sets(&gap);
        match read_cover(&sets[0], &[], u64::MAX) {
            Err(ExtractError::MissingVolume(n)) => assert_eq!(n, format!("{base}.002")),
            other => panic!("{base}: {other:?}"),
        }
    }
}

#[test]
fn split_encrypted_7z() {
    let e = entries_of(&["2.jpg", "1.jpg"]);
    let tmp = tempfile::tempdir().unwrap();
    let bytes = make_7z(&borrowed(&e), Some("k"), true, false);
    let vols = write_split(tmp.path(), "e.7z", &bytes, 3);
    let sets = find_archive_sets(&vols);
    let c = read_cover(&sets[0], &pws(&["x", "k"]), u64::MAX)
        .unwrap()
        .unwrap();
    assert_eq!(c.entry_name, "1.jpg");
}

// ------------------------------------------------------ damage and errors

#[test]
fn damaged_archives_are_corrupt() {
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "bad.zip");
    fs::write(&z, b"this is not a zip file at all, just text").unwrap();
    let r = read_cover(&set_of(&z), &[], u64::MAX);
    assert!(matches!(r, Err(ExtractError::Corrupt(_))), "{r:?}");

    let s = p(tmp.path(), "bad.7z");
    fs::write(&s, b"this is not a 7z file at all, just text").unwrap();
    let r = read_cover(&set_of(&s), &[], u64::MAX);
    assert!(matches!(r, Err(ExtractError::Corrupt(_))), "{r:?}");

    // data damaged inside a stored zip entry (CRC mismatch)
    let e = entries_of(&["1.jpg"]);
    let mut bytes = make_zip(&borrowed(&e), CompressionMethod::Stored, None, &[]);
    let at = bytes.windows(8).position(|w| w == &e[0].1[..8]).unwrap() + 100;
    bytes[at] ^= 0xFF;
    let d = p(tmp.path(), "dmg.zip");
    fs::write(&d, bytes).unwrap();
    let r = read_cover(&set_of(&d), &[], u64::MAX);
    assert!(matches!(r, Err(ExtractError::Corrupt(_))), "{r:?}");
}

#[test]
fn set_without_volumes_is_an_error() {
    let set = ArchiveSet {
        kind: ArchiveKind::Zip,
        volumes: Vec::new(),
    };
    assert!(matches!(
        read_cover(&set, &[], u64::MAX),
        Err(ExtractError::Corrupt(_))
    ));
}

#[test]
fn missing_file_is_a_missing_volume() {
    let tmp = tempfile::tempdir().unwrap();
    let set = ArchiveSet {
        kind: ArchiveKind::Zip,
        volumes: vec![p(tmp.path(), "gone.zip")],
    };
    assert!(matches!(
        read_cover(&set, &[], u64::MAX),
        Err(ExtractError::MissingVolume(_))
    ));
}

// ---------------------------------------------------------- Shift_JIS name

#[test]
fn zip_shift_jis_image_name() {
    // "テスト/ファイル.jpg" in Shift_JIS, patched over a same-length placeholder.
    let sjis: Vec<u8> = vec![
        0x83, 0x65, 0x83, 0x58, 0x83, 0x67, b'/', 0x83, 0x74, 0x83, 0x40, 0x83, 0x43, 0x83, 0x8B,
        b'.', b'j', b'p', b'g',
    ];
    let placeholder = vec![b'Q'; sjis.len()];
    let data = img("sjis", 600);
    let mut bytes = make_zip(
        &[
            (std::str::from_utf8(&placeholder).unwrap(), data.clone()),
            ("readme.txt", b"x".to_vec()),
        ],
        CompressionMethod::Stored,
        None,
        &[],
    );
    let mut patched = 0;
    let mut i = 0;
    while i + placeholder.len() <= bytes.len() {
        if bytes[i..i + placeholder.len()] == placeholder[..] {
            bytes[i..i + placeholder.len()].copy_from_slice(&sjis);
            patched += 1;
            i += placeholder.len();
        } else {
            i += 1;
        }
    }
    assert_eq!(patched, 2);
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "jp.zip");
    fs::write(&z, bytes).unwrap();
    let c = read_cover(&set_of(&z), &[], u64::MAX).unwrap().unwrap();
    assert_eq!(c.entry_name, "テスト/ファイル.jpg");
    assert!(c.bytes == data);
}

// -------------------------------------------------------------------- rar
//
// None of the rar fixtures contains an image, so the in-memory `read()` path
// of the rar cover reader is NOT exercised by any test. What is covered:
// header listing, `Ok(None)` for non-image entries, passwords on encrypted
// headers, and missing volumes.

#[test]
fn rar_fixtures_without_images_give_none() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["version.rar", "unicode.rar"] {
        let f = fixture(name, tmp.path());
        let before = dir_listing(tmp.path());
        let r = read_cover(&set_of(&f), &[], u64::MAX);
        assert!(matches!(r, Ok(None)), "{name}: {r:?}");
        assert_eq!(dir_listing(tmp.path()), before);
    }
    // Data-encrypted, but it holds no image, so nothing has to be decrypted.
    let f = fixture("crypted.rar", tmp.path());
    let r = read_cover(&set_of(&f), &[], u64::MAX);
    assert!(matches!(r, Ok(None)), "{r:?}");
}

#[test]
fn rar_encrypted_headers_need_the_password() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("comment-hpw-password.rar", tmp.path());
    let set = set_of(&f);
    for given in [pws(&[]), pws(&["nope", "worse"])] {
        let r = read_cover(&set, &given, u64::MAX);
        assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    }
    let r = read_cover(&set, &pws(&["nope", "password"]), u64::MAX);
    assert!(matches!(r, Ok(None)), "{r:?}");
}

#[test]
fn rar_missing_volume() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("archive.part1.rar", tmp.path());
    match read_cover(&set_of(&f), &[], u64::MAX) {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "archive.part2.rar"),
        other => panic!("{other:?}"),
    }
    // volume 3 present, 2 absent
    let f3 = tmp.path().join("archive.part3.rar");
    fs::write(&f3, b"x").unwrap();
    let sets = find_archive_sets(&[f, f3]);
    match read_cover(&sets[0], &[], u64::MAX) {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "archive.part2.rar"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn comic_book_names_give_their_cover() {
    let tmp = tempfile::tempdir().unwrap();
    let e = entries_of(&["002.jpg", "001.jpg"]);
    let z = p(tmp.path(), "a.cbz");
    fs::write(
        &z,
        make_zip(&borrowed(&e), CompressionMethod::Stored, None, &[]),
    )
    .unwrap();
    let c = read_cover(&set_of(&z), &[], 1 << 20).unwrap().unwrap();
    assert_eq!(c.entry_name, "001.jpg");
    let s = p(tmp.path(), "b.cb7");
    fs::write(&s, make_7z(&borrowed(&e), None, true, false)).unwrap();
    let c = read_cover(&set_of(&s), &[], 1 << 20).unwrap().unwrap();
    assert_eq!(c.entry_name, "001.jpg");
    // a rar (fixture without images) read as .cbr: no cover, but readable
    let f = fixture("version.rar", tmp.path());
    let r = p(tmp.path(), "c.cbr");
    fs::rename(&f, &r).unwrap();
    assert!(read_cover(&set_of(&r), &[], 1 << 20).unwrap().is_none());
}
