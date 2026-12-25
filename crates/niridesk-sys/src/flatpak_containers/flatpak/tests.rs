//! Focused unit tests for the `flatpak` submodule covering scope mapping, parser edge cases,
//! override argument generation, and launch spec fallback behavior.
//!
//! - **Owns**: Offline fixture tests for `types`, `parse`, and pure helper logic in `flatpak`.
//! - **Does NOT own**: Cross-module container/Waydroid tests (`flatpak_containers/tests.rs`) or
//!   live host Flatpak mutations.
//! - **Safety boundary**: Zero subprocess execution against host Flatpak state.

use super::*;

#[test]
fn flatpak_scope_and_list_edge_cases_degrade_gracefully() {
    assert_eq!(FlatpakScope::from_installation("user"), FlatpakScope::User);
    assert_eq!(
        FlatpakScope::from_installation("Per-User"),
        FlatpakScope::User
    );
    assert_eq!(
        FlatpakScope::from_installation("user (custom)"),
        FlatpakScope::User
    );
    assert_eq!(
        FlatpakScope::from_installation("system"),
        FlatpakScope::System
    );
    assert_eq!(
        FlatpakScope::from_installation("unknown"),
        FlatpakScope::System
    );
    assert_eq!(FlatpakScope::User.as_flag(), "--user");
    assert_eq!(FlatpakScope::System.as_flag(), "--system");

    let list = "\
\n\
short\trow\t1.0\tstable\n\
org.example.NoName\t   \t2.0\tstable\tflathub\n\
com.example.Alpha\talpha\t1.0\tmain\tflathub\tuser\t12 MB\n\
";
    let apps = parse_flatpak_list_output(list);
    assert_eq!(apps.len(), 2);
    assert_eq!(apps[0].app_id, "com.example.Alpha");
    assert_eq!(apps[0].scope, FlatpakScope::User);
    assert_eq!(apps[0].size, "12 MB");
    // Missing name falls back to app_id; missing installation defaults to System.
    assert_eq!(apps[1].app_id, "org.example.NoName");
    assert_eq!(apps[1].name, "org.example.NoName");
    assert_eq!(apps[1].scope, FlatpakScope::System);
    assert_eq!(apps[1].size, "");
}

#[test]
fn flatpak_permissions_ignore_comments_and_non_context_and_handle_suffixes() {
    let info = "\
# leading comment
[context]
shared=ipc;
sockets=x11;fallback-x11;
filesystems=home:create;host:reset;

[Session Bus Policy]
shared=network;
devices=all;
";
    let comment_only_override = "\
# just a comment
[Context]
";
    let parsed = parse_flatpak_permissions("org.example.App", info, comment_only_override);
    assert!(!parsed.network);
    assert!(parsed.ipc);
    assert!(parsed.x11);
    assert!(!parsed.all_devices);
    assert!(parsed.fs_home);
    assert!(parsed.fs_host);
    assert!(!parsed.has_user_overrides);
    assert!(parsed.raw_overrides.is_empty());

    // Clearing only `x11` leaves `fallback-x11` active until it is negated too.
    let partial_override = "[Context]\nsockets=!x11;\nfilesystems=!host:ro;\n";
    let after_partial = parse_flatpak_permissions("org.example.App", info, partial_override);
    assert!(after_partial.x11);
    assert!(!after_partial.fs_host);
    assert!(after_partial.has_user_overrides);

    // Every permission variant builds valid `--user` override args and rejects invalid IDs.
    for perm in FlatpakPermission::ALL {
        let allow_args = build_flatpak_override_args("org.example.App", perm, true);
        let deny_args = build_flatpak_override_args("org.example.App", perm, false);
        assert!(allow_args.is_ok());
        assert!(deny_args.is_ok());
        assert!(build_flatpak_override_args("--bad", perm, true).is_err());
    }
    let sanitized_launch = build_flatpak_launch_spec("org.example.App", None, true);
    let spec = match sanitized_launch {
        Ok(s) => s,
        Err(err) => panic!("expected valid launch spec, got {err}"),
    };
    assert!(!spec.use_systemd_scope);
    assert_eq!(spec.program, "flatpak");
    assert_eq!(spec.args, vec!["run", "org.example.App"]);
}
