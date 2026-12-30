//! Security-sensitive text must survive byte-for-byte and never enter the diff.

use super::{super::policy::compare, KdlFileStatus::*};

#[test]
fn protected_commands_and_private_comments_never_leak() {
    let old = "// secret-note\nspawn-at-startup \"secret-cmd\"\nenvironment { TOKEN \"secret-value\"; }\nlayout { gaps 4; }\n";
    let next = old.replace("gaps 4", "gaps 13");
    let (status, diff) = compare("config.kdl", Some(old), Some(&next));
    assert_eq!(status, Ready);
    assert!(diff.contains("gaps 4") && diff.contains("gaps 13"));
    assert!(!diff.contains("secret") && !diff.contains("TOKEN"));
    for secret in ["secret-note", "secret-cmd", "secret-value"] {
        let modified = next.replace(secret, "modified");
        assert_eq!(
            compare("x.kdl", Some(old), Some(&modified)),
            (Protected, String::new())
        );
    }
}

#[test]
fn additional_includes_outputs_scripts_shaders_unknown_settings_and_comments_are_blocked() {
    for added in [
        "spawn-at-startup \"a\"",
        "include \"a.kdl\"",
        "output \"monitor\" { off; }",
        "binds { Mod+A { spawn \"a\"; }; }",
        "environment { TOKEN \"secret\"; }",
        "layout { /-spawn \"private\"; gaps 4; }",
        "layout { /* secret */ gaps 9; }",
        "animations { window-close { custom-shader \"secret\"; }; }",
        "screenshot-path \"secret\"",
        "cursor { xcursor-theme \"secret\"; }",
        "window-rule { opacity 0.0; }",
        "window-rule { block-out-from \"screencast\"; }",
    ] {
        let (status, diff) = compare("conf/local.kdl", Some("layout { gaps 6; }\n"), Some(added));
        assert!(!status.selectable(), "{added:?}");
        assert!(diff.is_empty());
    }
    for path in [
        "monitor.kdl",
        "conf/display-settings.kdl",
        "conf/render-guard.kdl",
        "theme/theme.kdl",
    ] {
        assert!(
            !compare(path, None, Some("layout { gaps 8; }\n"))
                .0
                .selectable()
        );
    }
}

#[test]
fn safe_fragments_under_custom_rules_preserve_protected_selectors() {
    let old = "window-rule {\n match app-id=\"secret\"\n geometry-corner-radius 8\n}\n";
    let (status, diff) = compare("conf/windows.kdl", Some(old), Some(&old.replace('8', "12")));
    assert_eq!(status, Ready);
    assert!(!diff.contains("secret"));
    let simple = "layout { gaps 4; center-focused-column \"never\"; }\n";
    assert_eq!(compare("layout.kdl", None, Some(simple)).0, Create);
    assert_eq!(compare("layout.kdl", Some(simple), None).0, Remove);
    assert_eq!(
        compare("layout.kdl", Some(simple), Some(simple)).0,
        Unchanged
    );
}
