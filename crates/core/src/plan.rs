//! Where a file goes and whether it is subject to AI renaming; decided when
//! an item is added (and again when its real name becomes known).

use crate::rules::{extension_of, resolve_dest, RuleCtx};
use crate::titlekey::title_key;
use crate::types::{AiState, Settings};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Names that may be an archive of page images (zip / cbz / rar / 7z, also
/// split forms).
pub fn looks_like_image_archive(name: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| {
        Regex::new(r"(?i)\.(zip|cbz|rar|cbr|7z|cb7)$|\.(zip|7z|rar)\.\d{2,4}$|\.r\d{2}$").unwrap()
    });
    r.is_match(name.trim())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// '' = the package's folder.
    pub dest_dir: String,
    pub relative_dir: String,
    pub ai_state: AiState,
}

/// The staging folder is used as is; rules, the package folder and grouping
/// decide otherwise.
pub fn plan_item(
    settings: &Settings,
    package_name: &str,
    package_dest: &Path,
    package_subfolder: bool,
    name: &str,
    relative_dir: &str,
    source_url: Option<&str>,
) -> Plan {
    if settings.ai.enabled
        && !settings.ai.staging_dir.trim().is_empty()
        && looks_like_image_archive(name)
    {
        return Plan {
            dest_dir: settings.ai.staging_dir.clone(),
            relative_dir: String::new(),
            ai_state: AiState::Pending,
        };
    }
    let (title, volume) = title_key(name)
        .map(|k| (k.title, k.volume))
        .unwrap_or_default();
    let ext = extension_of(name);
    let ctx = RuleCtx {
        file_name: name,
        work_title: &title,
        volume: &volume,
        package_name,
        extension: &ext,
        source_url: source_url.unwrap_or(""),
        author: None,
        publisher: None,
    };
    let dest: PathBuf = resolve_dest(settings, &ctx, package_dest, package_subfolder);
    Plan {
        dest_dir: if dest == package_dest {
            String::new()
        } else {
            dest.to_string_lossy().into_owned()
        },
        relative_dir: relative_dir.to_string(),
        ai_state: AiState::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    #[test]
    fn archive_names() {
        for n in [
            "a.zip",
            "A.CBZ",
            "a.part01.rar",
            "a.7z.001",
            "a.r00",
            "a.rar",
        ] {
            assert!(looks_like_image_archive(n), "{n}");
        }
        for n in ["a.pdf", "a.txt", "a", "zip", "a.mkv"] {
            assert!(!looks_like_image_archive(n), "{n}");
        }
    }

    #[test]
    fn staging_rules_and_grouping() {
        let mut s = Settings::with_defaults("/dl".into());
        let p = plan_item(
            &s,
            "pkg",
            Path::new("/dl"),
            false,
            "Sample Saga 第3巻.zip",
            "",
            None,
        );
        assert_eq!(p.ai_state, AiState::None);
        assert_eq!(p.dest_dir, "");
        s.group_by_work_title = true;
        let p = plan_item(
            &s,
            "pkg",
            Path::new("/dl"),
            false,
            "Sample Saga 第3巻.zip",
            "rel",
            None,
        );
        assert_eq!(p.dest_dir, "/dl/Sample Saga");
        assert_eq!(p.relative_dir, "rel");
        s.ai.enabled = true;
        let p = plan_item(&s, "pkg", Path::new("/dl"), false, "x.zip", "rel", None);
        assert_eq!(p.ai_state, AiState::Pending);
        assert_eq!(p.dest_dir, "/dl/_AI未処理");
        assert_eq!(p.relative_dir, "");
        let p = plan_item(&s, "pkg", Path::new("/dl"), false, "x.pdf", "", None);
        assert_eq!(p.ai_state, AiState::None);
        s.folder_rules.push(FolderRule {
            id: "1".into(),
            name: "pdf".into(),
            enabled: true,
            conditions: vec![RuleCondition {
                field: RuleField::Extension,
                op: RuleOp::Equals,
                value: "pdf".into(),
            }],
            dest_dir: "/docs".into(),
        });
        s.group_by_work_title = false;
        let p = plan_item(&s, "pkg", Path::new("/dl"), false, "x.pdf", "", None);
        assert_eq!(p.dest_dir, "/docs");
    }

    #[test]
    fn the_package_folder() {
        let mut s = Settings::with_defaults("/dl".into());
        let name = "Sample Saga 第3巻.zip";
        let plan = |s: &Settings, pkg: &str, sub: bool, n: &str| {
            plan_item(s, pkg, Path::new("/dl"), sub, n, "rel", None)
        };
        // off: the package's own folder (stored as '')
        assert_eq!(plan(&s, "Weekly scans", false, name).dest_dir, "");
        // on: <dest>/<package name>, the relative folder still below it
        let p = plan(&s, "Weekly scans", true, name);
        assert_eq!(p.dest_dir, "/dl/Weekly scans");
        assert_eq!(p.relative_dir, "rel");
        // sanitised like every component, and it cannot leave the destination
        for (evil, want) in [
            ("..", "/dl/_"),
            ("../../etc", "/dl/.._.._etc"),
            ("/etc/passwd", "/dl/_etc_passwd"),
            ("C:\\Windows\\x", "/dl/C__Windows_x"),
            ("CON", "/dl/_CON"),
            ("nul.txt", "/dl/_nul.txt"),
            ("a/b", "/dl/a_b"),
            ("trailing dots...", "/dl/trailing dots"),
        ] {
            let p = plan(&s, evil, true, name);
            let d = PathBuf::from(&p.dest_dir);
            assert!(
                d.starts_with("/dl") && d.parent() == Some(Path::new("/dl")),
                "{evil}: {d:?}"
            );
            if evil != "../../etc" {
                assert_eq!(p.dest_dir, want, "{evil}");
            }
        }
        assert_eq!(plan(&s, "   ", true, name).dest_dir, "/dl/Package");
        // a matching rule: its destination as written, no package folder,
        // {package} allowed
        s.folder_rules.push(FolderRule {
            id: "1".into(),
            name: "all".into(),
            enabled: true,
            conditions: vec![RuleCondition {
                field: RuleField::Extension,
                op: RuleOp::Equals,
                value: "zip".into(),
            }],
            dest_dir: "/books/{package}".into(),
        });
        assert_eq!(
            plan(&s, "Weekly scans", true, name).dest_dir,
            "/books/Weekly scans"
        );
        s.folder_rules[0].dest_dir = "/books".into();
        assert_eq!(plan(&s, "Weekly scans", true, name).dest_dir, "/books");
        // a rule that does not match: the package folder
        assert_eq!(
            plan(&s, "Weekly scans", true, "x.pdf").dest_dir,
            "/dl/Weekly scans"
        );
        s.folder_rules.clear();
        // with grouping: a work folder below the package folder ...
        s.group_by_work_title = true;
        assert_eq!(
            plan(&s, "Weekly scans", true, name).dest_dir,
            "/dl/Weekly scans/Sample Saga"
        );
        // ... but not one that only repeats it
        assert_eq!(
            plan(&s, "Sample Saga", true, name).dest_dir,
            "/dl/Sample Saga"
        );
        assert_eq!(
            plan(&s, "sample saga", true, name).dest_dir,
            "/dl/sample saga"
        );
        // grouping alone is as before
        assert_eq!(
            plan(&s, "Weekly scans", false, name).dest_dir,
            "/dl/Sample Saga"
        );
        // the AI staging folder is not a package folder
        s.ai.enabled = true;
        let p = plan(&s, "Weekly scans", true, "x.zip");
        assert_eq!(p.ai_state, AiState::Pending);
        assert_eq!(p.dest_dir, "/dl/_AI未処理");
    }
}
