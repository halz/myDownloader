//! Folder rules and destination resolution.

use crate::types::{FolderRule, RuleCondition, RuleField, RuleOp, Settings};
use crate::util::{is_within, sanitize_component};
use regex::RegexBuilder;
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

/// What a rule can look at. `author` / `publisher` are only known after the
/// AI step; a condition on an unknown value never matches.
#[derive(Debug, Clone, Default)]
pub struct RuleCtx<'a> {
    pub file_name: &'a str,
    pub work_title: &'a str,
    pub volume: &'a str,
    pub package_name: &'a str,
    pub extension: &'a str,
    pub source_url: &'a str,
    pub author: Option<&'a str>,
    pub publisher: Option<&'a str>,
}

/// Extension in lower case without the dot (`x.part1.rar` -> `rar`).
pub fn extension_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

fn fold(s: &str) -> String {
    s.nfkc().collect::<String>().to_lowercase()
}

fn build_regex(pat: &str) -> Result<regex::Regex, String> {
    let pat: String = pat.nfkc().collect();
    RegexBuilder::new(&pat)
        .case_insensitive(true)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| {
            // The regex error quotes the whole pattern; keep the first line.
            let msg = e.to_string();
            msg.lines()
                .last()
                .unwrap_or("invalid regular expression")
                .trim()
                .to_string()
        })
}

fn field_value<'a>(c: &RuleCtx<'a>, f: RuleField) -> Option<&'a str> {
    match f {
        RuleField::FileName => Some(c.file_name),
        RuleField::WorkTitle => Some(c.work_title),
        RuleField::PackageName => Some(c.package_name),
        RuleField::Extension => Some(c.extension),
        RuleField::SourceUrl => Some(c.source_url),
        RuleField::Author => c.author,
        RuleField::Publisher => c.publisher,
    }
}

fn condition_matches(cond: &RuleCondition, ctx: &RuleCtx<'_>) -> bool {
    let Some(raw) = field_value(ctx, cond.field) else {
        return false;
    };
    let hay = fold(raw);
    match cond.op {
        RuleOp::Regex => match build_regex(&cond.value) {
            Ok(r) => r.is_match(&hay),
            Err(_) => false,
        },
        op => {
            let needle = fold(&cond.value);
            match op {
                RuleOp::Contains => hay.contains(&needle),
                RuleOp::Equals => hay == needle,
                RuleOp::StartsWith => hay.starts_with(&needle),
                RuleOp::EndsWith => hay.ends_with(&needle),
                RuleOp::Regex => unreachable!(),
            }
        }
    }
}

/// A rule matches when it is enabled, has at least one condition and all of
/// its conditions match.
pub fn rule_matches(rule: &FolderRule, ctx: &RuleCtx<'_>) -> bool {
    rule.enabled
        && !rule.conditions.is_empty()
        && rule.conditions.iter().all(|c| condition_matches(c, ctx))
}

pub fn matching_rule<'a>(rules: &'a [FolderRule], ctx: &RuleCtx<'_>) -> Option<&'a FolderRule> {
    rules.iter().find(|r| rule_matches(r, ctx))
}

const PLACEHOLDERS: [&str; 5] = ["title", "volume", "author", "publisher", "package"];

/// Placeholders used in `template`; `Err` names an unknown or unbalanced one.
fn check_placeholders(template: &str) -> Result<(), String> {
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        if rest[i..].starts_with('}') {
            return Err("a \"}\" without a matching \"{\"".into());
        }
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            return Err("a \"{\" without a closing \"}\"".into());
        };
        let name = &after[..j];
        if !PLACEHOLDERS.contains(&name) {
            return Err(format!(
                "unknown placeholder {{{name}}} (use {{title}} {{volume}} {{author}} {{publisher}} {{package}})"
            ));
        }
        rest = &after[j + 1..];
    }
    Ok(())
}

/// Checks every rule (regex, placeholders, absolute destination) and stores
/// the normalised destination. `norm` makes a folder absolute and clean.
pub fn validate_rules(
    rules: &mut [FolderRule],
    norm: &dyn Fn(&str) -> Result<String, String>,
) -> Result<(), String> {
    for (n, r) in rules.iter_mut().enumerate() {
        let label = if r.name.trim().is_empty() {
            format!("Folder rule {}", n + 1)
        } else {
            format!("Folder rule \"{}\"", r.name.trim())
        };
        for c in &r.conditions {
            if c.op == RuleOp::Regex {
                build_regex(&c.value)
                    .map_err(|e| format!("{label}: invalid regular expression: {e}"))?;
            }
        }
        check_placeholders(&r.dest_dir).map_err(|e| format!("{label}: {e}"))?;
        r.dest_dir = norm(&r.dest_dir).map_err(|e| format!("{label}: {e}"))?;
    }
    Ok(())
}

/// Template placeholders that name a path component.
pub fn fill_path(
    template: &str,
    title: &str,
    volume: &str,
    author: &str,
    publisher: &str,
    package: &str,
) -> String {
    let comp = |v: &str| {
        if v.trim().is_empty() {
            "_".to_string()
        } else {
            sanitize_component(v.trim())
        }
    };
    template
        .replace("{title}", &comp(title))
        .replace("{volume}", &comp(volume))
        .replace("{author}", &comp(author))
        .replace("{publisher}", &comp(publisher))
        .replace("{package}", &comp(package))
}

/// Folder for a file: the first matching rule's folder (placeholders filled,
/// used as written) or, with no rule, `package_dest` (with `subfolder`: the
/// folder named after the package below it), then, with `groupByWorkTitle`, a
/// folder named after the work, unless that would only repeat the package
/// folder.
pub fn resolve_dest(
    settings: &Settings,
    ctx: &RuleCtx<'_>,
    package_dest: &Path,
    subfolder: bool,
) -> PathBuf {
    let mut is_package_folder = false;
    let base: PathBuf = match matching_rule(&settings.folder_rules, ctx) {
        Some(r) => {
            let filled = fill_path(
                &r.dest_dir,
                ctx.work_title,
                ctx.volume,
                ctx.author.unwrap_or(""),
                ctx.publisher.unwrap_or(""),
                ctx.package_name,
            );
            let p = PathBuf::from(filled);
            if p.is_absolute()
                && !p
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                p
            } else {
                package_dest.to_path_buf()
            }
        }
        None if subfolder => {
            is_package_folder = true;
            let name = if ctx.package_name.trim().is_empty() {
                "Package".to_string()
            } else {
                sanitize_component(ctx.package_name.trim())
            };
            let p = package_dest.join(name);
            if is_within(&p, package_dest) {
                p
            } else {
                package_dest.to_path_buf()
            }
        }
        None => package_dest.to_path_buf(),
    };
    let work = sanitize_component(ctx.work_title.trim());
    let repeats_package = is_package_folder
        && base
            .file_name()
            .is_some_and(|n| n.to_string_lossy().to_lowercase() == work.to_lowercase());
    let out =
        if settings.group_by_work_title && !ctx.work_title.trim().is_empty() && !repeats_package {
            base.join(work)
        } else {
            base.clone()
        };
    if is_within(&out, &base) {
        out
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cond(field: RuleField, op: RuleOp, value: &str) -> RuleCondition {
        RuleCondition {
            field,
            op,
            value: value.into(),
        }
    }
    fn rule(conds: Vec<RuleCondition>, dest: &str) -> FolderRule {
        FolderRule {
            id: "r".into(),
            name: "r".into(),
            enabled: true,
            conditions: conds,
            dest_dir: dest.into(),
        }
    }
    fn ctx<'a>() -> RuleCtx<'a> {
        RuleCtx {
            file_name: "Sample Saga 第3巻.zip",
            work_title: "Sample Saga",
            volume: "3",
            package_name: "Scans of the week",
            extension: "zip",
            source_url: "https://scans.example.net/list/12",
            author: None,
            publisher: None,
        }
    }
    fn settings(rules: Vec<FolderRule>, group: bool) -> Settings {
        let mut s = Settings::with_defaults("/dl".into());
        s.folder_rules = rules;
        s.group_by_work_title = group;
        s
    }

    #[test]
    fn operators_fold_case_and_width() {
        let c = ctx();
        use RuleField::*;
        use RuleOp::*;
        assert!(rule_matches(
            &rule(vec![cond(FileName, Contains, "ｓａｍｐｌｅ")], "/a"),
            &c
        ));
        assert!(rule_matches(
            &rule(vec![cond(WorkTitle, Equals, "SAMPLE SAGA")], "/a"),
            &c
        ));
        assert!(!rule_matches(
            &rule(vec![cond(WorkTitle, Equals, "Sample")], "/a"),
            &c
        ));
        assert!(rule_matches(
            &rule(vec![cond(FileName, StartsWith, "sample")], "/a"),
            &c
        ));
        assert!(rule_matches(
            &rule(vec![cond(Extension, EndsWith, "ZIP")], "/a"),
            &c
        ));
        assert!(rule_matches(
            &rule(vec![cond(SourceUrl, Contains, "scans.example.net")], "/a"),
            &c
        ));
        assert!(rule_matches(
            &rule(vec![cond(PackageName, Regex, r"^scans of the \w+$")], "/a"),
            &c
        ));
        assert!(rule_matches(
            &rule(vec![cond(FileName, Regex, r"第\d巻")], "/a"),
            &c
        ));
    }

    #[test]
    fn conditions_are_anded_and_disabled_or_empty_never_match() {
        let c = ctx();
        use RuleField::*;
        use RuleOp::*;
        let both = rule(
            vec![
                cond(Extension, Equals, "zip"),
                cond(WorkTitle, Contains, "saga"),
            ],
            "/a",
        );
        assert!(rule_matches(&both, &c));
        let one_fails = rule(
            vec![
                cond(Extension, Equals, "zip"),
                cond(WorkTitle, Contains, "other"),
            ],
            "/a",
        );
        assert!(!rule_matches(&one_fails, &c));
        let mut off = both.clone();
        off.enabled = false;
        assert!(!rule_matches(&off, &c));
        assert!(!rule_matches(&rule(vec![], "/a"), &c));
    }

    #[test]
    fn author_and_publisher_do_not_match_before_the_ai_step() {
        let mut c = ctx();
        let r = rule(vec![cond(RuleField::Author, RuleOp::Contains, "")], "/a");
        assert!(!rule_matches(&r, &c));
        c.author = Some("Some Author");
        assert!(rule_matches(&r, &c));
    }

    #[test]
    fn invalid_regex_never_matches_and_is_rejected_on_validate() {
        let c = ctx();
        let r = rule(
            vec![cond(RuleField::FileName, RuleOp::Regex, "(unclosed")],
            "/a",
        );
        assert!(!rule_matches(&r, &c));
        let mut rs = vec![r];
        let e = validate_rules(&mut rs, &|d| Ok(d.to_string())).unwrap_err();
        assert!(e.contains("Folder rule \"r\""), "{e}");
        assert!(e.contains("regular expression"), "{e}");
    }

    #[test]
    fn validate_checks_placeholders_and_absolute_destinations() {
        let norm = |d: &str| {
            if d.starts_with('/') {
                Ok(d.to_string())
            } else {
                Err("The folder must be a full path".to_string())
            }
        };
        let mut ok = vec![rule(vec![], "/books/{author}/{title}")];
        validate_rules(&mut ok, &norm).unwrap();
        let mut bad = vec![rule(vec![], "/books/{genre}")];
        assert!(validate_rules(&mut bad, &norm)
            .unwrap_err()
            .contains("{genre}"));
        let mut rel = vec![rule(vec![], "books/x")];
        assert!(validate_rules(&mut rel, &norm)
            .unwrap_err()
            .contains("full path"));
        let mut unbalanced = vec![rule(vec![], "/books/{title")];
        assert!(validate_rules(&mut unbalanced, &norm).is_err());
    }

    #[test]
    fn first_matching_rule_wins_and_placeholders_are_filled() {
        let r1 = rule(
            vec![cond(RuleField::Extension, RuleOp::Equals, "rar")],
            "/rar",
        );
        let r2 = rule(
            vec![cond(RuleField::Extension, RuleOp::Equals, "zip")],
            "/books/{title}/v{volume}/{author}",
        );
        let r3 = rule(
            vec![cond(RuleField::Extension, RuleOp::Equals, "zip")],
            "/never",
        );
        let s = settings(vec![r1, r2, r3], false);
        assert_eq!(
            resolve_dest(&s, &ctx(), Path::new("/pkg"), false),
            PathBuf::from("/books/Sample Saga/v3/_")
        );
        let mut c = ctx();
        c.extension = "pdf";
        assert_eq!(
            resolve_dest(&s, &c, Path::new("/pkg"), false),
            PathBuf::from("/pkg")
        );
    }

    #[test]
    fn group_by_work_title_appends_a_folder() {
        let s = settings(vec![], true);
        assert_eq!(
            resolve_dest(&s, &ctx(), Path::new("/pkg"), false),
            PathBuf::from("/pkg/Sample Saga")
        );
        let mut c = ctx();
        c.work_title = "";
        assert_eq!(
            resolve_dest(&s, &c, Path::new("/pkg"), false),
            PathBuf::from("/pkg")
        );
    }

    #[test]
    fn hostile_titles_and_ai_output_cannot_leave_the_base() {
        let s = settings(
            vec![rule(
                vec![cond(RuleField::Extension, RuleOp::Equals, "zip")],
                "/books/{author}/{title}",
            )],
            true,
        );
        for evil in [
            "../../etc",
            "..",
            ".",
            "/abs/olute",
            "..\\..\\win",
            "a/../../b",
            "C:\\x",
            "\0nul",
            "....",
        ] {
            let mut c = ctx();
            c.work_title = evil;
            c.author = Some(evil);
            let out = resolve_dest(&s, &c, Path::new("/pkg"), false);
            assert!(out.starts_with("/books"), "{evil}: {out:?}");
            assert!(
                !out.components()
                    .any(|x| matches!(x, std::path::Component::ParentDir)),
                "{evil}: {out:?}"
            );
            // exactly /books/<author>/<title>/<title>
            assert_eq!(out.components().count(), 5, "{evil}: {out:?}");
            let plain = settings(vec![], true);
            let out = resolve_dest(&plain, &c, Path::new("/pkg"), false);
            assert!(
                out.starts_with("/pkg") && out.components().count() == 3,
                "{evil}: {out:?}"
            );
        }
    }
}
