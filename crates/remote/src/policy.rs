//! What a remote device may call. The one list lives here; a test in
//! `src-tauri` compares it with `REMOTE_DENIED` / `REMOTE_ADD_ONLY` in
//! `src/lib/types.ts`.

use crate::{Role, MSG_ADD_ONLY, MSG_NOT_ALLOWED};

/// Commands a remote device may never call, whatever its role.
pub const REMOTE_DENIED: &[&str] = &[
    "login",
    "logout",
    "set_ai_key",
    "test_ai",
    "reveal_item",
    "open_package_dir",
    "open_log_dir",
    "get_app_info",
    "get_remote_config",
    "set_remote_config",
    "get_remote_status",
    "start_pairing",
    "cancel_pairing",
    "list_devices",
    "update_device",
    "revoke_device",
    "list_hosts",
    "pair_with_host",
    "forget_host",
    "inspect_pairing_code",
    "remote_attach",
    "dismiss_pending_error",
    "remote_invoke",
    "start_extension_pairing",
    "list_extensions",
    "revoke_extension",
];

/// All an `addOnly` controller may call.
pub const REMOTE_ADD_ONLY: &[&str] = &["add_links_text", "get_host_info"];

/// The check made for every remote request, against the role in the host's
/// own list. `known` says whether `cmd` is a command at all. The comparison
/// is exact: no trimming, no case folding, no decoding.
pub fn check(role: Role, cmd: &str, known: impl Fn(&str) -> bool) -> Result<(), &'static str> {
    if REMOTE_DENIED.contains(&cmd) {
        return Err(MSG_NOT_ALLOWED);
    }
    if !known(cmd) {
        // Not "unknown command": a remote device learns nothing about names.
        return Err(MSG_NOT_ALLOWED);
    }
    if role == Role::AddOnly && !REMOTE_ADD_ONLY.contains(&cmd) {
        return Err(MSG_ADD_ONLY);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denied_wins_over_everything() {
        for c in REMOTE_DENIED {
            assert_eq!(check(Role::Full, c, |_| true), Err(MSG_NOT_ALLOWED), "{c}");
            assert_eq!(
                check(Role::AddOnly, c, |_| true),
                Err(MSG_NOT_ALLOWED),
                "{c}"
            );
        }
    }

    #[test]
    fn near_misses_are_not_the_denied_name_and_are_unknown() {
        let known = |c: &str| c == "list_packages";
        for c in [
            "Login", " login", "login ", "login\0", "LOGIN", "lоgin", "logout\n",
        ] {
            assert!(check(Role::Full, c, known).is_err(), "{c:?}");
        }
    }

    #[test]
    fn add_only_is_limited() {
        let all = |_: &str| true;
        assert!(check(Role::AddOnly, "add_links_text", all).is_ok());
        assert!(check(Role::AddOnly, "get_host_info", all).is_ok());
        assert_eq!(
            check(Role::AddOnly, "list_packages", all),
            Err(MSG_ADD_ONLY)
        );
        assert!(check(Role::Full, "list_packages", all).is_ok());
    }
}
