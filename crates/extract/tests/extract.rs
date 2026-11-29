use mydownloader_extract::*;
use sevenz_rust2::{
    encoder_options::AesEncoderOptions, ArchiveEntry, ArchiveWriter, EncoderMethod, Password,
};
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use zip::write::SimpleFileOptions;
use zip::{AesMode, CompressionMethod, ZipWriter};

// ---------------------------------------------------------------- helpers

fn p(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}

fn sample() -> Vec<(&'static str, Vec<u8>)> {
    let big: Vec<u8> = (0..300_000u32).map(|i| (i * 31 % 251) as u8).collect();
    vec![
        ("hello.txt", b"hello world".to_vec()),
        ("dir/sub/data.bin", big),
        ("dir/empty.txt", Vec::new()),
    ]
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

fn make_7z(entries: &[(&str, Vec<u8>)], dirs: &[&str], password: Option<&str>) -> Vec<u8> {
    let mut w = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    if let Some(pw) = password {
        w.set_content_methods(vec![
            AesEncoderOptions::new(Password::new(pw)).into(),
            EncoderMethod::LZMA2.into(),
        ]);
    }
    for d in dirs {
        w.push_archive_entry::<&[u8]>(ArchiveEntry::new_directory(d), None)
            .unwrap();
    }
    for (name, data) in entries {
        w.push_archive_entry(ArchiveEntry::new_file(name), Some(&data[..]))
            .unwrap();
    }
    w.finish().unwrap().into_inner()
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

fn run(
    set: &ArchiveSet,
    dest: &Path,
    opts: &ExtractOptions,
) -> (Result<ExtractReport, ExtractError>, Vec<ExtractProgress>) {
    let mut calls = Vec::new();
    let cancel = AtomicBool::new(false);
    let r = extract_set(set, dest, opts, &mut |pr| calls.push(pr), &cancel);
    (r, calls)
}

fn one(path: &Path) -> ArchiveSet {
    let sets = find_archive_sets(&[path.to_path_buf()]);
    assert_eq!(sets.len(), 1, "{path:?}");
    sets.into_iter().next().unwrap()
}

fn opts(pws: &[&str]) -> ExtractOptions {
    ExtractOptions {
        passwords: pws.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn assert_sample(root: &Path) {
    for (name, data) in sample() {
        assert_eq!(fs::read(root.join(name)).unwrap(), data, "{name}");
    }
}

fn tree(root: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let rel = e
                .path()
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
            if e.path().is_dir() {
                walk(base, &e.path(), out);
            }
        }
    }
    let mut v = Vec::new();
    if root.exists() {
        walk(root, root, &mut v);
    }
    v.sort();
    v
}

// -------------------------------------------------------------- detection

fn pb(names: &[&str]) -> Vec<PathBuf> {
    names
        .iter()
        .map(|n| PathBuf::from(format!("/d/{n}")))
        .collect()
}

fn names(set: &ArchiveSet) -> Vec<String> {
    set.volumes
        .iter()
        .map(|v| v.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn detect_all_schemes_and_ordering() {
    let files = pb(&[
        "notes.txt",
        "movie.mkv",
        "a.zip",
        "b.7z",
        "c.rar",
        // part style with padding, shuffled input order
        "p.part10.rar",
        "p.part02.rar",
        "p.part01.rar",
        "p.part03.rar",
        // legacy
        "old.r01",
        "old.rar",
        "old.r00",
        "old.r02",
        // numbered
        "s.7z.002",
        "s.7z.001",
        "s.7z.003",
        "z.zip.002",
        "z.zip.001",
        // mixed case
        "Mixed.PART2.RAR",
        "Mixed.Part1.Rar",
        "Up.7Z.001",
        "Up.7z.002",
        "LEG.RAR",
        "LEG.R00",
        // orphans: first volume missing
        "orphan.part2.rar",
        "orphan.part3.rar",
        "lonely.r00",
        "lonely.r01",
        "gone.7z.002",
        "gone2.zip.003",
    ]);
    let sets = find_archive_sets(&files);
    let got: Vec<(ArchiveKind, Vec<String>)> = sets.iter().map(|s| (s.kind, names(s))).collect();
    let find = |first: &str| {
        got.iter()
            .find(|(_, v)| v[0] == first)
            .unwrap_or_else(|| panic!("no set starting with {first}: {got:?}"))
            .clone()
    };
    assert_eq!(find("a.zip"), (ArchiveKind::Zip, vec!["a.zip".into()]));
    assert_eq!(find("b.7z"), (ArchiveKind::SevenZ, vec!["b.7z".into()]));
    assert_eq!(find("c.rar"), (ArchiveKind::Rar, vec!["c.rar".into()]));
    assert_eq!(
        find("p.part01.rar").1,
        [
            "p.part01.rar",
            "p.part02.rar",
            "p.part03.rar",
            "p.part10.rar"
        ]
    );
    assert_eq!(
        find("old.rar"),
        (
            ArchiveKind::Rar,
            ["old.rar", "old.r00", "old.r01", "old.r02"]
                .map(String::from)
                .to_vec()
        )
    );
    assert_eq!(
        find("s.7z.001"),
        (
            ArchiveKind::SevenZ,
            ["s.7z.001", "s.7z.002", "s.7z.003"]
                .map(String::from)
                .to_vec()
        )
    );
    assert_eq!(
        find("z.zip.001"),
        (
            ArchiveKind::Zip,
            ["z.zip.001", "z.zip.002"].map(String::from).to_vec()
        )
    );
    assert_eq!(
        find("Mixed.Part1.Rar").1,
        ["Mixed.Part1.Rar", "Mixed.PART2.RAR"]
    );
    assert_eq!(
        find("Up.7Z.001"),
        (
            ArchiveKind::SevenZ,
            ["Up.7Z.001", "Up.7z.002"].map(String::from).to_vec()
        )
    );
    assert_eq!(find("LEG.RAR").1, ["LEG.RAR", "LEG.R00"]);
    // 11 sets expected; no orphans, no non-archives
    assert_eq!(sets.len(), 10, "{got:?}");
    for (_, v) in &got {
        assert!(
            !v[0].starts_with("orphan") && !v[0].starts_with("lonely") && !v[0].starts_with("gone")
        );
    }
}

#[test]
fn detect_padding_variants_and_dirs() {
    let files = vec![
        PathBuf::from("/a/x.part1.rar"),
        PathBuf::from("/a/x.part2.rar"),
        PathBuf::from("/b/x.part001.rar"),
        PathBuf::from("/b/x.part002.rar"),
        PathBuf::from("/b/x.part003.rar"),
    ];
    let sets = find_archive_sets(&files);
    assert_eq!(sets.len(), 2);
    let a = sets
        .iter()
        .find(|s| s.volumes[0].starts_with("/a"))
        .unwrap();
    let b = sets
        .iter()
        .find(|s| s.volumes[0].starts_with("/b"))
        .unwrap();
    assert_eq!(a.volumes.len(), 2);
    assert_eq!(b.volumes.len(), 3);
    assert!(find_archive_sets(&[]).is_empty());
    assert!(find_archive_sets(&pb(&[
        "x.txt",
        "y.001",
        "z.part1.txt",
        "r00",
        ".rar",
        ".zip"
    ]))
    .is_empty());
}

#[test]
fn detect_keeps_gap_for_extract_to_report() {
    let sets = find_archive_sets(&pb(&["g.part1.rar", "g.part3.rar"]));
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].volumes.len(), 2);
}

// -------------------------------------------------------------------- zip

#[test]
fn zip_roundtrip_stored_and_deflate() {
    for method in [CompressionMethod::Stored, CompressionMethod::Deflated] {
        let tmp = tempfile::tempdir().unwrap();
        let z = p(tmp.path(), "a.zip");
        fs::write(
            &z,
            make_zip(&sample(), method, None, &["emptydir/", "x/y/"]),
        )
        .unwrap();
        let out = tmp.path().join("out");
        let (r, _) = run(&one(&z), &out, &ExtractOptions::default());
        let r = r.unwrap();
        assert_eq!(r.output_dir, out);
        assert_eq!(r.files, 3);
        assert_eq!(
            r.bytes,
            sample().iter().map(|s| s.1.len() as u64).sum::<u64>()
        );
        assert_sample(&out);
        assert!(out.join("emptydir").is_dir());
        assert!(out.join("x/y").is_dir());
        // no temp files left
        assert!(
            tree(&out).iter().all(|n| !n.contains(".tmp")),
            "{:?}",
            tree(&out)
        );
    }
}

#[test]
fn zip_aes_password_order_and_wrong_password() {
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "enc.zip");
    fs::write(
        &z,
        make_zip(&sample(), CompressionMethod::Deflated, Some("s3cret"), &[]),
    )
    .unwrap();
    let set = one(&z);

    // no password at all
    let out = tmp.path().join("o1");
    let (r, _) = run(&set, &out, &ExtractOptions::default());
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert!(tree(&out).is_empty(), "leftovers: {:?}", tree(&out));

    // only wrong candidates
    let (r, _) = run(&set, &out, &opts(&["nope", "also-no"]));
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert!(tree(&out).is_empty());

    // none, wrong, right
    let out2 = tmp.path().join("o2");
    let (r, _) = run(&set, &out2, &opts(&["nope", "s3cret", "unused"]));
    r.unwrap();
    assert_sample(&out2);
    assert!(z.exists());
}

#[test]
fn zip_zipcrypto_passwords() {
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "zc.zip");
    fs::write(&z, make_zipcrypto(&sample(), "pässword")).unwrap();
    let set = one(&z);
    let out = tmp.path().join("o");
    let (r, _) = run(&set, &out, &opts(&["bad"]));
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert!(tree(&out).is_empty(), "{:?}", tree(&out));
    let (r, _) = run(&set, &out, &opts(&["bad", "pässword"]));
    r.unwrap();
    assert_sample(&out);
}

#[test]
fn zip_slip_is_rejected_and_nothing_written() {
    let tmp = tempfile::tempdir().unwrap();
    for evil in [
        "../evil.txt",
        "a/../../evil.txt",
        "/abs/evil.txt",
        "C:/evil.txt",
        "..\\evil.txt",
    ] {
        let entries = vec![("fine.txt", b"ok".to_vec()), (evil, b"pwn".to_vec())];
        let z = p(tmp.path(), "slip.zip");
        fs::write(&z, make_zip(&entries, CompressionMethod::Stored, None, &[])).unwrap();
        let out = tmp.path().join("sandbox/out");
        let (r, _) = run(&one(&z), &out, &ExtractOptions::default());
        assert!(
            matches!(r, Err(ExtractError::UnsafePath(_))),
            "{evil}: {r:?}"
        );
        assert!(!tmp.path().join("sandbox/evil.txt").exists());
        assert!(!tmp.path().join("evil.txt").exists());
        assert!(!Path::new("/abs/evil.txt").exists());
        // validated up front: not even the harmless entry is written
        assert!(tree(&out).is_empty(), "{evil}: {:?}", tree(&out));
    }
}

#[test]
fn sevenz_slip_is_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "slip.7z");
    fs::write(&z, make_7z(&[("../evil.txt", b"pwn".to_vec())], &[], None)).unwrap();
    let out = tmp.path().join("sandbox/out");
    let (r, _) = run(&one(&z), &out, &ExtractOptions::default());
    assert!(matches!(r, Err(ExtractError::UnsafePath(_))), "{r:?}");
    assert!(!tmp.path().join("sandbox/evil.txt").exists());
}

#[test]
fn zip_shift_jis_names() {
    // "テスト/ファイル.txt" in Shift_JIS, written with an ASCII placeholder of
    // identical length and patched into both the local and central headers.
    let sjis: Vec<u8> = vec![
        0x83, 0x65, 0x83, 0x58, 0x83, 0x67, b'/', 0x83, 0x74, 0x83, 0x40, 0x83, 0x43, 0x83, 0x8B,
        b'.', b't', b'x', b't',
    ];
    let placeholder = vec![b'Q'; sjis.len()];
    let mut bytes = make_zip(
        &[(std::str::from_utf8(&placeholder).unwrap(), b"jp".to_vec())],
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
    let out = tmp.path().join("out");
    run(&one(&z), &out, &ExtractOptions::default()).0.unwrap();
    assert_eq!(fs::read(out.join("テスト/ファイル.txt")).unwrap(), b"jp");
}

#[test]
fn zip_utf8_names_and_windows_sanitizing() {
    let entries = vec![
        ("日本語/ファイル.txt", b"a".to_vec()),
        ("we:ird/na?me*.txt", b"b".to_vec()),
        ("sub/CON.txt", b"c".to_vec()),
        ("sub/trail. ", b"d".to_vec()),
    ];
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "n.zip");
    fs::write(&z, make_zip(&entries, CompressionMethod::Stored, None, &[])).unwrap();
    let out = tmp.path().join("out");
    run(&one(&z), &out, &ExtractOptions::default()).0.unwrap();
    assert_eq!(fs::read(out.join("日本語/ファイル.txt")).unwrap(), b"a");
    assert_eq!(fs::read(out.join("we_ird/na_me_.txt")).unwrap(), b"b");
    assert_eq!(fs::read(out.join("sub/_CON.txt")).unwrap(), b"c");
    assert_eq!(fs::read(out.join("sub/trail")).unwrap(), b"d");
}

#[test]
fn zip_symlink_entries_are_skipped() {
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    w.start_file("real.txt", SimpleFileOptions::default())
        .unwrap();
    w.write_all(b"real").unwrap();
    w.add_symlink("link", "/etc", SimpleFileOptions::default())
        .unwrap();
    w.add_symlink("link2", "../..", SimpleFileOptions::default())
        .unwrap();
    let bytes = w.finish().unwrap().into_inner();
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "l.zip");
    fs::write(&z, bytes).unwrap();
    let out = tmp.path().join("out");
    run(&one(&z), &out, &ExtractOptions::default()).0.unwrap();
    assert_eq!(tree(&out), ["real.txt"]);
}

#[cfg(unix)]
#[test]
fn does_not_write_through_existing_symlinked_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside).unwrap();
    let out = tmp.path().join("out");
    fs::create_dir(&out).unwrap();
    std::os::unix::fs::symlink(&outside, out.join("dir")).unwrap();
    let z = p(tmp.path(), "a.zip");
    fs::write(
        &z,
        make_zip(
            &[("dir/x.txt", b"x".to_vec())],
            CompressionMethod::Stored,
            None,
            &[],
        ),
    )
    .unwrap();
    let (r, _) = run(&one(&z), &out, &ExtractOptions::default());
    assert!(matches!(r, Err(ExtractError::UnsafePath(_))), "{r:?}");
    assert!(tree(&outside).is_empty());
}

// --------------------------------------------------------------------- 7z

#[test]
fn sevenz_roundtrip_plain() {
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "a.7z");
    fs::write(&z, make_7z(&sample(), &["emptydir"], None)).unwrap();
    let out = tmp.path().join("out");
    let r = run(&one(&z), &out, &ExtractOptions::default()).0.unwrap();
    assert_eq!(r.files, 3);
    assert_sample(&out);
    assert!(out.join("emptydir").is_dir());
}

#[test]
fn sevenz_encrypted_password_order() {
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "e.7z");
    fs::write(&z, make_7z(&sample(), &[], Some("pw1"))).unwrap();
    let set = one(&z);
    let out = tmp.path().join("out");
    let (r, _) = run(&set, &out, &ExtractOptions::default());
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "none: {r:?}");
    let (r, _) = run(&set, &out, &opts(&["bad"]));
    assert!(
        matches!(r, Err(ExtractError::WrongPassword)),
        "wrong: {r:?}"
    );
    assert!(tree(&out).is_empty(), "{:?}", tree(&out));
    let (r, _) = run(&set, &out, &opts(&["bad", "pw1"]));
    r.unwrap();
    assert_sample(&out);
}

// ---------------------------------------------------------- split volumes

#[test]
fn sevenz_split_volumes_roundtrip_and_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = make_7z(&sample(), &[], None);
    let vols = write_split(tmp.path(), "data.7z", &bytes, 4);
    assert_eq!(vols.len(), 4);
    let sets = find_archive_sets(&vols);
    assert_eq!(sets.len(), 1);
    let out = tmp.path().join("out");
    run(&sets[0], &out, &ExtractOptions::default()).0.unwrap();
    assert_sample(&out);

    // missing middle volume
    let mut gap = vols.clone();
    let removed = gap.remove(1);
    let sets = find_archive_sets(&gap);
    let (r, _) = run(&sets[0], &tmp.path().join("o2"), &ExtractOptions::default());
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "data.7z.002"),
        other => panic!("{other:?} (removed {removed:?})"),
    }

    // missing last volume
    let sets = find_archive_sets(&vols[..3]);
    let (r, _) = run(&sets[0], &tmp.path().join("o3"), &ExtractOptions::default());
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "data.7z.004"),
        other => panic!("{other:?}"),
    }

    // first volume missing: not a set at all
    assert!(find_archive_sets(&vols[1..]).is_empty());
}

#[test]
fn sevenz_split_encrypted() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = make_7z(&sample(), &[], Some("k"));
    let vols = write_split(tmp.path(), "e.7z", &bytes, 3);
    let sets = find_archive_sets(&vols);
    let out = tmp.path().join("out");
    run(&sets[0], &out, &opts(&["x", "k"])).0.unwrap();
    assert_sample(&out);
}

#[test]
fn zip_split_volumes_roundtrip_and_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = make_zip(&sample(), CompressionMethod::Stored, None, &[]);
    let vols = write_split(tmp.path(), "data.zip", &bytes, 5);
    let sets = find_archive_sets(&vols);
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].kind, ArchiveKind::Zip);
    let out = tmp.path().join("out");
    run(&sets[0], &out, &ExtractOptions::default()).0.unwrap();
    assert_sample(&out);

    let mut gap = vols.clone();
    gap.remove(2);
    let sets = find_archive_sets(&gap);
    let (r, _) = run(&sets[0], &tmp.path().join("o2"), &ExtractOptions::default());
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "data.zip.003"),
        other => panic!("{other:?}"),
    }

    let sets = find_archive_sets(&vols[..4]);
    let (r, _) = run(&sets[0], &tmp.path().join("o3"), &ExtractOptions::default());
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "data.zip.005"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn volume_deleted_after_detection_is_missing_volume() {
    let tmp = tempfile::tempdir().unwrap();
    let bytes = make_zip(&sample(), CompressionMethod::Stored, None, &[]);
    let vols = write_split(tmp.path(), "d.zip", &bytes, 3);
    let sets = find_archive_sets(&vols);
    fs::remove_file(&vols[1]).unwrap();
    let (r, _) = run(&sets[0], &tmp.path().join("o"), &ExtractOptions::default());
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "d.zip.002"),
        other => panic!("{other:?}"),
    }
}

// ---------------------------------------------------------------- options

#[test]
fn to_subfolder_naming() {
    let tmp = tempfile::tempdir().unwrap();
    let zip_bytes = make_zip(&sample(), CompressionMethod::Stored, None, &[]);
    let seven = make_7z(&sample(), &[], None);
    let mut cases: Vec<(Vec<PathBuf>, &str)> = Vec::new();
    let f = p(tmp.path(), "backup.zip");
    fs::write(&f, &zip_bytes).unwrap();
    cases.push((vec![f], "backup"));
    let f = p(tmp.path(), "My.Photos.7z");
    fs::write(&f, &seven).unwrap();
    cases.push((vec![f], "My.Photos"));
    cases.push((write_split(tmp.path(), "data.7z", &seven, 2), "data"));
    cases.push((write_split(tmp.path(), "arc.zip", &zip_bytes, 2), "arc"));
    let o = ExtractOptions {
        to_subfolder: true,
        ..Default::default()
    };
    for (files, base) in cases {
        let dest = tmp.path().join(format!("dest-{base}"));
        let set = &find_archive_sets(&files)[0];
        let r = run(set, &dest, &o).0.unwrap();
        assert_eq!(r.output_dir, dest.join(base));
        assert_sample(&dest.join(base));
    }
    // rar: `.partN.rar` suffix is stripped as well
    let fake = p(tmp.path(), "backup.part1.rar");
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/version.rar"),
        &fake,
    )
    .unwrap();
    let set = find_archive_sets(std::slice::from_ref(&fake)).remove(0);
    let dest = tmp.path().join("dest-rar");
    let r = run(&set, &dest, &o).0.unwrap();
    assert_eq!(r.output_dir, dest.join("backup"));
    assert_eq!(
        fs::read_to_string(dest.join("backup/VERSION")).unwrap(),
        "unrar-0.4.0"
    );
}

#[test]
fn delete_archives_only_after_success() {
    let tmp = tempfile::tempdir().unwrap();
    let o = ExtractOptions {
        delete_archives: true,
        passwords: vec!["bad".into()],
        ..Default::default()
    };
    // failure: wrong password keeps the archive
    let z = p(tmp.path(), "enc.zip");
    fs::write(
        &z,
        make_zip(&sample(), CompressionMethod::Stored, Some("right"), &[]),
    )
    .unwrap();
    let (r, _) = run(&one(&z), &tmp.path().join("o1"), &o);
    assert!(matches!(r, Err(ExtractError::WrongPassword)));
    assert!(z.exists());
    // failure: corrupt
    let bad = p(tmp.path(), "bad.7z");
    fs::write(
        &bad,
        b"7z\xBC\xAF\x27\x1C\x00\x04garbage garbage garbage garbage",
    )
    .unwrap();
    let (r, _) = run(&one(&bad), &tmp.path().join("o2"), &o);
    assert!(r.is_err());
    assert!(bad.exists());
    // success: all volumes removed
    let bytes = make_7z(&sample(), &[], None);
    let vols = write_split(tmp.path(), "ok.7z", &bytes, 3);
    let set = find_archive_sets(&vols).remove(0);
    run(&set, &tmp.path().join("o3"), &o).0.unwrap();
    assert!(vols.iter().all(|v| !v.exists()));
    // success without the option keeps them
    let z2 = p(tmp.path(), "keep.zip");
    fs::write(
        &z2,
        make_zip(&sample(), CompressionMethod::Stored, None, &[]),
    )
    .unwrap();
    run(
        &one(&z2),
        &tmp.path().join("o4"),
        &ExtractOptions::default(),
    )
    .0
    .unwrap();
    assert!(z2.exists());
}

#[test]
fn corrupt_zip_reports_corrupt() {
    let tmp = tempfile::tempdir().unwrap();
    let mut bytes = make_zip(&sample(), CompressionMethod::Stored, None, &[]);
    // flip bytes inside the stored payload of the big entry -> CRC mismatch
    let mid = bytes.len() / 2;
    for b in &mut bytes[mid..mid + 16] {
        *b ^= 0xFF;
    }
    let z = p(tmp.path(), "c.zip");
    fs::write(&z, bytes).unwrap();
    let out = tmp.path().join("out");
    let (r, _) = run(&one(&z), &out, &ExtractOptions::default());
    assert!(matches!(r, Err(ExtractError::Corrupt(_))), "{r:?}");
    assert!(tree(&out).iter().all(|n| !n.contains(".tmp")));
}

// ----------------------------------------------------- progress / cancel

#[test]
fn progress_is_throttled_monotonic_and_ends_at_one() {
    let big = vec![
        ("a.bin", vec![1u8; 3_000_000]),
        ("b.bin", vec![2u8; 3_000_000]),
        ("c.bin", vec![3u8; 3_000_000]),
    ];
    for (name, bytes) in [
        (
            "p.zip",
            make_zip(&big, CompressionMethod::Stored, None, &[]),
        ),
        ("p.7z", make_7z(&big, &[], None)),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let f = p(tmp.path(), name);
        fs::write(&f, bytes).unwrap();
        let (r, calls) = run(&one(&f), &tmp.path().join("o"), &ExtractOptions::default());
        r.unwrap();
        assert!(!calls.is_empty());
        assert!(calls.len() <= 12, "{} calls", calls.len());
        assert_eq!(calls.last().unwrap().fraction, 1.0);
        assert_eq!(calls[0].archive, name);
        let mut prev = 0.0;
        for c in &calls {
            assert!((0.0..=1.0).contains(&c.fraction));
            assert!(c.fraction >= prev - 1e-6, "{calls:?}");
            prev = c.fraction;
        }
    }
}

#[test]
fn progress_final_call_even_for_tiny_archive() {
    let tmp = tempfile::tempdir().unwrap();
    let f = p(tmp.path(), "t.zip");
    fs::write(
        &f,
        make_zip(
            &[("a", b"x".to_vec())],
            CompressionMethod::Stored,
            None,
            &[],
        ),
    )
    .unwrap();
    let (r, calls) = run(&one(&f), &tmp.path().join("o"), &ExtractOptions::default());
    r.unwrap();
    assert_eq!(calls.last().unwrap().fraction, 1.0);
}

#[test]
fn cancel_removes_partial_file() {
    let entries = vec![
        ("first.bin", vec![1u8; 100_000]),
        (
            "second.bin",
            (0..80_000_000u32).map(|i| (i >> 3) as u8).collect(),
        ),
    ];
    let mut w = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![EncoderMethod::COPY.into()]);
    for (n, d) in &entries {
        w.push_archive_entry(ArchiveEntry::new_file(n), Some(&d[..]))
            .unwrap();
    }
    let seven = w.finish().unwrap().into_inner();
    for (name, bytes) in [
        (
            "c.zip",
            make_zip(&entries, CompressionMethod::Stored, None, &[]),
        ),
        ("c.7z", seven),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let f = p(tmp.path(), name);
        fs::write(&f, bytes).unwrap();
        let out = tmp.path().join("out");
        let cancel = AtomicBool::new(false);
        let finished = AtomicBool::new(false);
        let saw_partial = AtomicBool::new(false);
        let set = one(&f);
        let r = std::thread::scope(|s| {
            // Cancel as soon as a partially written temp file of the big entry exists.
            s.spawn(|| {
                while !finished.load(Ordering::Relaxed) {
                    if let Ok(rd) = fs::read_dir(&out) {
                        for e in rd.flatten() {
                            let n = e.file_name().to_string_lossy().into_owned();
                            if n.ends_with(".tmp")
                                && e.metadata().map(|m| m.len()).unwrap_or(0) > 1_000_000
                            {
                                saw_partial.store(true, Ordering::Relaxed);
                                cancel.store(true, Ordering::Relaxed);
                                return;
                            }
                        }
                    }
                    std::thread::sleep(std::time::Duration::from_micros(500));
                }
            });
            let r = extract_set(&set, &out, &ExtractOptions::default(), &mut |_| {}, &cancel);
            finished.store(true, Ordering::Relaxed);
            r
        });
        assert!(
            saw_partial.load(Ordering::Relaxed),
            "{name}: never saw a partial file"
        );
        assert!(matches!(r, Err(ExtractError::Cancelled)), "{name}: {r:?}");
        let t = tree(&out);
        assert!(t.iter().all(|n| n == "first.bin"), "{name}: {t:?}");
        assert!(f.exists());
    }
}

#[test]
fn cancel_preset_does_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let f = p(tmp.path(), "c.zip");
    fs::write(
        &f,
        make_zip(&sample(), CompressionMethod::Stored, None, &[]),
    )
    .unwrap();
    let cancel = AtomicBool::new(true);
    let out = tmp.path().join("out");
    let r = extract_set(
        &one(&f),
        &out,
        &ExtractOptions::default(),
        &mut |_| {},
        &cancel,
    );
    assert!(matches!(r, Err(ExtractError::Cancelled)));
    assert!(!out.exists() || tree(&out).is_empty());
}

// -------------------------------------------------------------------- rar

fn fixture(name: &str, to: &Path) -> PathBuf {
    let src = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let dst = to.join(name);
    fs::copy(src, &dst).unwrap();
    dst
}

#[test]
fn rar_plain_extract_and_progress() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("version.rar", tmp.path());
    let out = tmp.path().join("out");
    let (r, calls) = run(&one(&f), &out, &ExtractOptions::default());
    let r = r.unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(
        fs::read_to_string(out.join("VERSION")).unwrap(),
        "unrar-0.4.0"
    );
    assert_eq!(calls.last().unwrap().fraction, 1.0);
}

#[test]
fn rar_unicode_name() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("unicode.rar", tmp.path());
    let out = tmp.path().join("out");
    run(&one(&f), &out, &ExtractOptions::default()).0.unwrap();
    // '…―st✌' survive; name is otherwise unchanged
    assert_eq!(tree(&out), ["te…―st✌"]);
}

#[test]
fn rar_data_encrypted_passwords() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("crypted.rar", tmp.path());
    let set = one(&f);
    let out = tmp.path().join("out");
    let (r, _) = run(&set, &out, &ExtractOptions::default());
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert!(tree(&out).is_empty(), "{:?}", tree(&out));
    let (r, _) = run(&set, &out, &opts(&["bad", "worse"]));
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert!(tree(&out).is_empty(), "{:?}", tree(&out));
    run(&set, &out, &opts(&["bad", "unrar"])).0.unwrap();
    assert_eq!(
        fs::read_to_string(out.join(".gitignore")).unwrap(),
        "target\nCargo.lock\n"
    );
}

#[test]
fn rar_encrypted_headers() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("comment-hpw-password.rar", tmp.path());
    let set = one(&f);
    let out = tmp.path().join("out");
    let (r, _) = run(&set, &out, &opts(&["nope"]));
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert!(tree(&out).is_empty());
    run(&set, &out, &opts(&["nope", "password"])).0.unwrap();
    assert_eq!(
        fs::read_to_string(out.join(".gitignore")).unwrap(),
        "target\nCargo.lock\n"
    );
}

#[test]
fn rar_missing_volume_is_reported_by_name() {
    // archive.part1.rar is volume 1 of a multi-volume set whose later volumes are absent.
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("archive.part1.rar", tmp.path());
    let set = one(&f);
    assert_eq!(set.volumes.len(), 1);
    let (r, _) = run(&set, &tmp.path().join("out"), &ExtractOptions::default());
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "archive.part2.rar"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn rar_gap_between_present_volumes() {
    let tmp = tempfile::tempdir().unwrap();
    let f1 = fixture("archive.part1.rar", tmp.path());
    let f3 = tmp.path().join("archive.part3.rar");
    fs::write(&f3, b"x").unwrap();
    let sets = find_archive_sets(&[f1, f3]);
    assert_eq!(sets[0].volumes.len(), 2);
    let (r, _) = run(
        &sets[0],
        &tmp.path().join("out"),
        &ExtractOptions::default(),
    );
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "archive.part2.rar"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn rar_legacy_gap_names() {
    let tmp = tempfile::tempdir().unwrap();
    let mk = |n: &str| {
        let p = tmp.path().join(n);
        fs::write(&p, b"x").unwrap();
        p
    };
    let sets = find_archive_sets(&[mk("L.rar"), mk("L.r00"), mk("L.r02")]);
    let (r, _) = run(
        &sets[0],
        &tmp.path().join("out"),
        &ExtractOptions::default(),
    );
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "L.r01"),
        other => panic!("{other:?}"),
    }
    let sets = find_archive_sets(&[mk("M.part01.rar"), mk("M.part03.rar")]);
    let (r, _) = run(
        &sets[0],
        &tmp.path().join("out"),
        &ExtractOptions::default(),
    );
    match r {
        Err(ExtractError::MissingVolume(n)) => assert_eq!(n, "M.part02.rar"),
        other => panic!("{other:?}"),
    }
}

// ------------------------------------------- never touch pre-existing files

fn plain_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    for (n, d) in entries {
        w.start_file(*n, SimpleFileOptions::default()).unwrap();
        w.write_all(d).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn subfolder() -> ExtractOptions {
    ExtractOptions {
        to_subfolder: true,
        ..Default::default()
    }
}

/// No `.mdl-extract-*.tmp` leftovers anywhere below `root`.
fn assert_no_tmp(root: &Path) {
    for t in tree(root) {
        assert!(!t.contains(".mdl-extract-"), "leftover temp file {t}");
    }
}

#[test]
fn scenario_a_existing_subfolder_is_not_overwritten() {
    let tmp = tempfile::tempdir().unwrap();
    let dl = tmp.path();
    fs::create_dir_all(dl.join("photos-2024")).unwrap();
    fs::write(dl.join("photos-2024/notes.txt"), "MY NEWER EDITS").unwrap();
    let z = p(dl, "photos-2024.zip");
    fs::write(&z, plain_zip(&[("notes.txt", b"old backup content")])).unwrap();

    let r = run(&one(&z), dl, &subfolder()).0.unwrap();
    assert_eq!(r.output_dir, dl.join("photos-2024 (1)"));
    assert_eq!(
        fs::read_to_string(dl.join("photos-2024/notes.txt")).unwrap(),
        "MY NEWER EDITS"
    );
    assert_eq!(
        fs::read_to_string(dl.join("photos-2024 (1)/notes.txt")).unwrap(),
        "old backup content"
    );
    // a second run goes to (2)
    let r = run(&one(&z), dl, &subfolder()).0.unwrap();
    assert_eq!(r.output_dir, dl.join("photos-2024 (2)"));
    // an existing but empty folder is reused
    fs::create_dir(dl.join("empty-one")).unwrap();
    let z2 = p(dl, "empty-one.zip");
    fs::write(&z2, plain_zip(&[("x.txt", b"x")])).unwrap();
    let r = run(&one(&z2), dl, &subfolder()).0.unwrap();
    assert_eq!(r.output_dir, dl.join("empty-one"));
    assert_no_tmp(dl);
}

#[test]
fn scenario_b_failed_password_attempt_keeps_existing_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dl = tmp.path();
    fs::create_dir_all(dl.join("docs")).unwrap();
    fs::write(dl.join("docs/readme.txt"), "USER FILE THAT EXISTED BEFORE").unwrap();
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    w.start_file(
        "readme.txt",
        SimpleFileOptions::default().compression_method(CompressionMethod::Stored),
    )
    .unwrap();
    w.write_all(b"plain entry").unwrap();
    w.start_file(
        "secret.bin",
        SimpleFileOptions::default().with_aes_encryption(AesMode::Aes256, "hunter2"),
    )
    .unwrap();
    w.write_all(&vec![7u8; 5000]).unwrap();
    let z = p(dl, "docs.zip");
    fs::write(&z, w.finish().unwrap().into_inner()).unwrap();

    // to_subfolder on and off, with and without wrong candidate passwords
    for sub in [true, false] {
        let o = ExtractOptions {
            passwords: vec!["nope".into()],
            to_subfolder: sub,
            ..Default::default()
        };
        let before = tree(dl);
        let target = if sub {
            dl.to_path_buf()
        } else {
            dl.join("docs")
        };
        let (r, _) = run(&one(&z), &target, &o);
        assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
        assert_eq!(
            fs::read_to_string(dl.join("docs/readme.txt")).unwrap(),
            "USER FILE THAT EXISTED BEFORE"
        );
        assert_eq!(tree(dl), before, "failed run must leave no trace");
    }
}

#[test]
fn scenario_c_flat_extraction_writes_beside_existing_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dl = tmp.path();
    fs::write(dl.join("report.pdf"), "the separately downloaded report").unwrap();
    fs::create_dir(dl.join("sub")).unwrap();
    fs::write(dl.join("sub/a.tar.gz"), "mine").unwrap();
    let z = p(dl, "bundle.zip");
    fs::write(
        &z,
        plain_zip(&[
            ("report.pdf", b"from the zip"),
            ("sub/a.tar.gz", b"zip a"),
            ("noext", b"1"),
        ]),
    )
    .unwrap();
    let r = run(&one(&z), dl, &ExtractOptions::default()).0.unwrap();
    assert_eq!(r.files, 3);
    assert_eq!(
        fs::read_to_string(dl.join("report.pdf")).unwrap(),
        "the separately downloaded report"
    );
    assert_eq!(
        fs::read_to_string(dl.join("report (1).pdf")).unwrap(),
        "from the zip"
    );
    assert_eq!(fs::read_to_string(dl.join("sub/a.tar.gz")).unwrap(), "mine");
    assert_eq!(
        fs::read_to_string(dl.join("sub/a.tar (1).gz")).unwrap(),
        "zip a"
    );
    assert_no_tmp(dl);
    // extracting again keeps everything and adds (2)
    run(&one(&z), dl, &ExtractOptions::default()).0.unwrap();
    assert_eq!(
        fs::read_to_string(dl.join("report (2).pdf")).unwrap(),
        "from the zip"
    );
}

#[test]
fn failure_after_partial_extraction_removes_only_own_files() {
    // second entry is corrupt (bad CRC) after the first was written
    let tmp = tempfile::tempdir().unwrap();
    let dl = tmp.path();
    fs::write(dl.join("keep.txt"), "mine").unwrap();
    let mut bytes = make_zip(
        &[
            ("keep.txt", b"zip".to_vec()),
            ("b.txt", b"0123456789".to_vec()),
        ],
        CompressionMethod::Stored,
        None,
        &[],
    );
    let at = bytes.windows(10).position(|w| w == b"0123456789").unwrap();
    bytes[at] = b'X'; // payload changed, CRC now wrong
    let z = p(dl, "bad.zip");
    fs::write(&z, bytes).unwrap();
    let before = tree(dl);
    let (r, _) = run(&one(&z), dl, &subfolder());
    assert!(r.is_err(), "{r:?}");
    assert_eq!(tree(dl), before);
    let (r, _) = run(&one(&z), dl, &ExtractOptions::default());
    assert!(r.is_err(), "{r:?}");
    assert_eq!(tree(dl), before);
    assert_eq!(fs::read_to_string(dl.join("keep.txt")).unwrap(), "mine");
}

// ------------------------------------------------------------ concurrency

#[test]
fn concurrent_extractions_into_same_folder() {
    let big = |seed: u8| -> Vec<u8> {
        (0..3_000_000u32)
            .map(|i| (i.wrapping_mul(31).wrapping_add(seed as u32) % 251) as u8)
            .collect()
    };
    for round in 0..4 {
        let tmp = tempfile::tempdir().unwrap();
        let dl = tmp.path().to_path_buf();
        let (a_same, b_same) = (big(1), big(2));
        let a_only = big(3);
        let b_only = big(4);
        fs::write(
            dl.join("a.zip"),
            make_zip(
                &[("same.bin", a_same.clone()), ("a.bin", a_only.clone())],
                CompressionMethod::Stored,
                None,
                &[],
            ),
        )
        .unwrap();
        fs::write(
            dl.join("b.zip"),
            make_zip(
                &[("same.bin", b_same.clone()), ("b.bin", b_only.clone())],
                CompressionMethod::Stored,
                None,
                &[],
            ),
        )
        .unwrap();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles: Vec<_> = ["a.zip", "b.zip"]
            .into_iter()
            .map(|n| {
                let dl = dl.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let set = one(&dl.join(n));
                    let o = ExtractOptions {
                        delete_archives: true,
                        ..Default::default()
                    };
                    barrier.wait();
                    run(&set, &dl, &o).0
                })
            })
            .collect();
        for h in handles {
            let r = h
                .join()
                .unwrap()
                .unwrap_or_else(|e| panic!("round {round}: {e}"));
            assert_eq!(r.files, 2);
        }
        assert_eq!(fs::read(dl.join("a.bin")).unwrap(), a_only);
        assert_eq!(fs::read(dl.join("b.bin")).unwrap(), b_only);
        let s1 = fs::read(dl.join("same.bin")).unwrap();
        let s2 = fs::read(dl.join("same (1).bin")).unwrap();
        assert!(
            (s1 == a_same && s2 == b_same) || (s1 == b_same && s2 == a_same),
            "round {round}: both contents must survive"
        );
        assert!(!dl.join("a.zip").exists() && !dl.join("b.zip").exists());
        assert_no_tmp(&dl);
    }
}

// ----------------------------------------------------------- empty folders

#[test]
fn failed_or_cancelled_extraction_leaves_no_empty_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dl = tmp.path();
    // wrong password
    let z = p(dl, "enc.zip");
    fs::write(
        &z,
        make_zip(&sample(), CompressionMethod::Deflated, Some("pw"), &[]),
    )
    .unwrap();
    let (r, _) = run(&one(&z), dl, &subfolder());
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert!(!dl.join("enc").exists());
    // corrupt archive, nested destination that did not exist
    let bad = p(dl, "bad.zip");
    fs::write(&bad, b"PK\x03\x04 not really a zip").unwrap();
    let nested = dl.join("x/y");
    let (r, _) = run(&one(&bad), &nested, &subfolder());
    assert!(r.is_err());
    assert!(!dl.join("x").exists(), "{:?}", tree(dl));
    // cancel in the middle
    let z = p(dl, "ok.zip");
    fs::write(
        &z,
        make_zip(&sample(), CompressionMethod::Deflated, None, &["emptydir"]),
    )
    .unwrap();
    let cancel = AtomicBool::new(false);
    let mut n = 0;
    let r = extract_set(
        &one(&z),
        dl,
        &subfolder(),
        &mut |_| {
            n += 1;
            cancel.store(true, Ordering::Relaxed);
        },
        &cancel,
    );
    assert!(matches!(r, Err(ExtractError::Cancelled)), "{r:?}");
    assert!(!dl.join("ok").exists(), "{:?}", tree(dl));
    // a pre-existing empty destination folder is kept
    fs::create_dir(dl.join("enc2")).unwrap();
    fs::copy(dl.join("enc.zip"), dl.join("enc2.zip")).unwrap();
    let (r, _) = run(&one(&dl.join("enc2.zip")), dl, &subfolder());
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert!(dl.join("enc2").is_dir());
}

// -------------------------------------------------------------- timestamps

fn secs(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}
fn mtime(p: &Path) -> u64 {
    secs(fs::metadata(p).unwrap().modified().unwrap())
}

#[test]
fn zip_restores_utc_extended_timestamp_and_dos_local_time() {
    use chrono::{Local, TimeZone};
    let tmp = tempfile::tempdir().unwrap();
    let dl = tmp.path();
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    // 1) DOS time only (local wall clock): 2021-03-04 05:06:08
    let dos = zip::DateTime::from_date_and_time(2021, 3, 4, 5, 6, 8).unwrap();
    w.start_file(
        "dos.txt",
        SimpleFileOptions::default().last_modified_time(dos),
    )
    .unwrap();
    w.write_all(b"d").unwrap();
    // 2) extended timestamp (UTC, unix seconds) that disagrees with the DOS time
    let ut: u32 = 1_600_000_000;
    let mut o = zip::write::FullFileOptions::default().last_modified_time(dos);
    let mut field = vec![1u8];
    field.extend_from_slice(&ut.to_le_bytes());
    o.add_extra_field(0x5455, field, false).unwrap();
    w.start_file("ut.txt", o).unwrap();
    w.write_all(b"u").unwrap();
    // 3) a directory entry with a time
    w.add_directory("adir", SimpleFileOptions::default().last_modified_time(dos))
        .unwrap();
    let z = p(dl, "t.zip");
    fs::write(&z, w.finish().unwrap().into_inner()).unwrap();

    let out = dl.join("out");
    run(&one(&z), &out, &ExtractOptions::default()).0.unwrap();
    let want_dos = secs(
        Local
            .with_ymd_and_hms(2021, 3, 4, 5, 6, 8)
            .earliest()
            .unwrap()
            .into(),
    );
    assert_eq!(mtime(&out.join("dos.txt")), want_dos);
    assert_eq!(mtime(&out.join("ut.txt")), ut as u64);
    assert_eq!(mtime(&out.join("adir")), want_dos);
}

#[test]
fn sevenz_restores_modification_time_of_files_and_dirs() {
    let tmp = tempfile::tempdir().unwrap();
    let dl = tmp.path();
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
    let nt = sevenz_rust2::NtTime::try_from(when).unwrap();
    let mut w = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    let mut d = ArchiveEntry::new_directory("sdir");
    d.has_last_modified_date = true;
    d.last_modified_date = nt;
    w.push_archive_entry::<&[u8]>(d, None).unwrap();
    let mut f = ArchiveEntry::new_file("sdir/f.txt");
    f.has_last_modified_date = true;
    f.last_modified_date = nt;
    w.push_archive_entry(f, Some(&b"data"[..])).unwrap();
    let z = p(dl, "t.7z");
    fs::write(&z, w.finish().unwrap().into_inner()).unwrap();
    let out = dl.join("out");
    run(&one(&z), &out, &ExtractOptions::default()).0.unwrap();
    assert_eq!(mtime(&out.join("sdir/f.txt")), 1_500_000_000);
    assert_eq!(mtime(&out.join("sdir")), 1_500_000_000);
}

#[test]
fn rar_fixture_files_get_archive_times_and_existing_files_survive() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("version.rar", tmp.path());
    let out = tmp.path().join("out");
    fs::create_dir_all(&out).unwrap();
    fs::write(out.join("VERSION"), "MINE").unwrap();
    let r = run(&one(&f), &out, &ExtractOptions::default()).0.unwrap();
    assert_eq!(r.files, 1);
    assert_eq!(fs::read_to_string(out.join("VERSION")).unwrap(), "MINE");
    assert_eq!(
        fs::read_to_string(out.join("VERSION (1)")).unwrap(),
        "unrar-0.4.0"
    );
    let m = mtime(&out.join("VERSION (1)"));
    let now = secs(std::time::SystemTime::now());
    // the fixture was made years ago; the extracted copy must not carry "now"
    assert!(m < now - 86_400 * 30, "mtime {m} not restored (now {now})");
    assert!(m > 946_684_800, "mtime {m} implausible");
    assert_no_tmp(&out);
    // encrypted rar failing must not touch an existing file either
    let c = fixture("crypted.rar", tmp.path());
    fs::write(out.join(".gitignore"), "MINE TOO").unwrap();
    let (r, _) = run(&one(&c), &out, &opts(&["bad"]));
    assert!(matches!(r, Err(ExtractError::WrongPassword)), "{r:?}");
    assert_eq!(
        fs::read_to_string(out.join(".gitignore")).unwrap(),
        "MINE TOO"
    );
    assert_no_tmp(&out);
}

// ------------------------------------------------------- comic book names

#[test]
fn cbz_cbr_cb7_are_zip_rar_and_7z() {
    let tmp = tempfile::tempdir().unwrap();
    let names = ["a.cbz", "B.CBR", "c.cb7", "d (1).Cbz"];
    let files: Vec<PathBuf> = names.iter().map(|n| p(tmp.path(), n)).collect();
    for f in &files {
        fs::write(f, b"x").unwrap();
    }
    let sets = find_archive_sets(&files);
    assert_eq!(sets.len(), 4, "{sets:?}");
    let kind_of = |n: &str| {
        sets.iter()
            .find(|s| s.volumes[0].file_name().unwrap().to_string_lossy() == n)
            .unwrap()
            .kind
    };
    assert_eq!(kind_of("a.cbz"), ArchiveKind::Zip);
    assert_eq!(kind_of("B.CBR"), ArchiveKind::Rar);
    assert_eq!(kind_of("c.cb7"), ArchiveKind::SevenZ);
    assert_eq!(kind_of("d (1).Cbz"), ArchiveKind::Zip);
    // a bare extension is not an archive name
    assert!(find_archive_sets(&[p(tmp.path(), ".cbz")]).is_empty());
}

#[test]
fn cbz_and_cb7_extract_like_zip_and_7z() {
    let tmp = tempfile::tempdir().unwrap();
    let z = p(tmp.path(), "book.cbz");
    fs::write(
        &z,
        make_zip(&sample(), CompressionMethod::Deflated, None, &[]),
    )
    .unwrap();
    let out = tmp.path().join("z");
    run(&one(&z), &out, &ExtractOptions::default()).0.unwrap();
    assert_sample(&out);
    let s = p(tmp.path(), "book.cb7");
    fs::write(&s, make_7z(&sample(), &[], None)).unwrap();
    let out = tmp.path().join("s");
    run(&one(&s), &out, &ExtractOptions::default()).0.unwrap();
    assert_sample(&out);
    // to_subfolder names the folder after the book, not "book.cbz"
    let out = tmp.path().join("sub");
    let o = ExtractOptions {
        to_subfolder: true,
        ..Default::default()
    };
    run(&one(&z), &out, &o).0.unwrap();
    assert!(out.join("book").join("hello.txt").exists());
}

#[test]
fn cbr_extracts_like_rar() {
    let tmp = tempfile::tempdir().unwrap();
    let f = fixture("version.rar", tmp.path());
    let cbr = p(tmp.path(), "book.cbr");
    fs::rename(&f, &cbr).unwrap();
    let out = tmp.path().join("out");
    run(&one(&cbr), &out, &ExtractOptions::default()).0.unwrap();
    assert_eq!(
        fs::read_to_string(out.join("VERSION")).unwrap(),
        "unrar-0.4.0"
    );
}
