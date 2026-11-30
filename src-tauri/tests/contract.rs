//! The command and policy lists in Rust against `src/lib/types.ts`.

use mydownloader_lib::commands::{is_command, COMMANDS};
use mydownloader_remote::{REMOTE_ADD_ONLY, REMOTE_DENIED};
use regex::Regex;

fn types_ts() -> String {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/lib/types.ts");
    std::fs::read_to_string(p).expect("types.ts")
}

/// The quoted names of `export const <name> = [ ... ]`.
fn list_of(ts: &str, name: &str) -> Vec<String> {
    let start = ts
        .find(&format!("export const {name} = ["))
        .unwrap_or_else(|| panic!("{name}"));
    let rest = &ts[start..];
    let end = rest.find("]").unwrap();
    Regex::new(r"'([a-z_]+)'")
        .unwrap()
        .captures_iter(&rest[..end])
        .map(|c| c[1].to_string())
        .collect()
}

#[test]
fn remote_denied_and_add_only_match_types_ts_exactly() {
    let ts = types_ts();
    let denied = list_of(&ts, "REMOTE_DENIED");
    let add_only = list_of(&ts, "REMOTE_ADD_ONLY");
    assert!(!denied.is_empty() && !add_only.is_empty());
    assert_eq!(
        denied,
        REMOTE_DENIED
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        add_only,
        REMOTE_ADD_ONLY
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    );
}

#[test]
fn the_command_table_is_exactly_the_commands_of_types_ts() {
    let ts = types_ts();
    let start = ts.find("export interface Commands {").expect("Commands");
    let body = &ts[start..];
    let end = body.find("\n}\n").unwrap();
    let re = Regex::new(r"(?m)^  ([a-z_]+): [{A-Za-z]").unwrap();
    let mut keys: Vec<String> = re
        .captures_iter(&body[..end])
        .map(|c| c[1].to_string())
        .collect();
    keys.sort();
    let mut ours: Vec<String> = COMMANDS.iter().map(|s| s.to_string()).collect();
    ours.sort();
    assert_eq!(keys, ours);
    // Every name in both lists is a command.
    for c in REMOTE_DENIED.iter().chain(REMOTE_ADD_ONLY) {
        assert!(is_command(c), "{c}");
    }
}

#[test]
fn the_event_names_of_the_remote_block_are_the_ones_we_emit() {
    // The names used in the source of this crate for remote events.
    let ts = types_ts();
    for e in [
        "remote:status",
        "remote:devices",
        "remote:hosts",
        "remote:event",
        "remote:links-added",
        "share:received",
    ] {
        assert!(ts.contains(&format!("'{e}'")), "{e}");
    }
}
