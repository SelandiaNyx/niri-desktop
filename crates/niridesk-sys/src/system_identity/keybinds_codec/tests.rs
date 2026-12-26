//! Targeted security and parser-hardening unit tests for `system_identity::keybinds_codec`.
//!
//! Responsibility:
//! - Verify whitespace-before-`is_control()` title normalization, Bidi/control stripping, and
//!   bounded chord/command/entry/buffer caps.
//! - Verify UTF-8 escape safety, comment/raw-string resilience, property-spoofing resistance, and
//!   round-trip preservation of user comments outside the managed marker block.

use super::validate::sanitize_overlay_title;
use super::*;

#[test]
fn title_sanitization_collapses_whitespace_before_controls_and_enforces_caps() {
    // Tabs satisfy both `is_whitespace()` and `is_control()` in Rust; collapsing whitespace first
    // ensures adjacent words remain separated while Bidi and non-whitespace controls are stripped.
    assert_eq!(
        sanitize_overlay_title("  Launch\t\tYazi\u{202E}\x1b[31m\x07  "),
        "Launch Yazi[31m"
    );

    let entry = CustomKeybindEntry {
        chord: "Mod+Shift+B".into(),
        command: vec!["alacritty".into(), "--title".into(), "Clean".into()],
        allow_when_locked: false,
        title: "Open\tTerm\u{2066}\x1b".into(),
    };
    let rendered = upsert_custom_keybinds_in_local_kdl("// user comment\n", &[entry]).unwrap();
    assert!(rendered.starts_with("// user comment\n"));
    let parsed = parse_custom_keybinds_from_local_kdl(&rendered);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].title, "Open Term");

    // Reject Bidi/control characters in command arguments and oversized chord/arg/buffer limits.
    assert!(split_command_args("echo hi\u{202E}").is_err());
    assert!(split_command_args("echo \x1b[31mred").is_err());
    assert!(validate_custom_keybind_chord(&vec!["Mod"; MAX_CHORD_TOKENS + 1].join("+")).is_err());
    assert!(split_command_args(&vec!["a"; MAX_COMMAND_ARGS + 1].join(" ")).is_err());

    let too_many_entries: Vec<CustomKeybindEntry> = (0..=MAX_CUSTOM_BIND_ENTRIES)
        .map(|i| CustomKeybindEntry {
            chord: format!("Mod+K{i}"),
            command: vec!["true".into()],
            allow_when_locked: false,
            title: String::new(),
        })
        .collect();
    assert!(upsert_custom_keybinds_in_local_kdl("", &too_many_entries).is_err());

    let oversized = "a".repeat(MAX_CUSTOM_BINDS_BYTES + 1);
    assert!(upsert_custom_keybinds_in_local_kdl(&oversized, &[]).is_err());
    assert!(parse_custom_keybinds_from_local_kdl(&oversized).is_empty());
}

#[test]
fn kdl_parser_resists_comments_utf8_escapes_raw_strings_and_prop_spoofing() {
    let tricky = format!(
        "// outer header comment\n\
         {CUSTOM_BINDS_BEGIN_MARKER}\n\
         // binds {{ fake outer comment should be ignored\n\
         /* {{ nested /* brace */ comment }} */\n\
         binds {{\n\
             Mod+U hotkey-overlay-title=\"allow-when-locked=true \\é\" {{ spawn \"echo\" ##\"raw \"# inner\"##; }}\n\
             Mod+W x-note=\"hotkey-overlay-title=\\\"fake\\\"\" y-raw=##\"hotkey-overlay-title=\"fake2\"\"## {{ spawn \"true\"; }}\n\
             Mod+X {{ spawn-sh \"whoami\"; }}\n\
             Mod+Z allow-when-locked=true hotkey-overlay-title=\"Real\\tTitle\u{202E}\" {{ spawn \"notify-send\" \"ok\"; }}\n\
         }}\n\
         {CUSTOM_BINDS_END_MARKER}\n\
         // trailing user comment\n",
    );

    let parsed = parse_custom_keybinds_from_local_kdl(&tricky);
    // Mod+X uses `spawn-sh` and must be ignored.
    assert_eq!(parsed.len(), 3);

    assert_eq!(parsed[0].chord, "Mod+U");
    assert!(!parsed[0].allow_when_locked);
    assert_eq!(parsed[0].title, "allow-when-locked=true é");
    assert_eq!(parsed[0].command, vec!["echo", "raw \"# inner"]);

    assert_eq!(parsed[1].chord, "Mod+W");
    assert!(!parsed[1].allow_when_locked);
    assert_eq!(parsed[1].title, "");
    assert_eq!(parsed[1].command, vec!["true"]);

    assert_eq!(parsed[2].chord, "Mod+Z");
    assert!(parsed[2].allow_when_locked);
    assert_eq!(parsed[2].title, "Real Title");
    assert_eq!(parsed[2].command, vec!["notify-send", "ok"]);

    // Unclosed quote inside spawn args must not panic or return bogus arguments.
    let unclosed_kdl = format!(
        "{CUSTOM_BINDS_BEGIN_MARKER}\n\
         binds {{\n\
             Mod+Y {{ spawn \"unclosed; }}\n\
         }}\n\
         {CUSTOM_BINDS_END_MARKER}\n",
    );
    assert!(parse_custom_keybinds_from_local_kdl(&unclosed_kdl).is_empty());

    // Reject multi-action semicolon injection, empty executable, and VT/FF control bytes.
    let multi_action_kdl = format!(
        "{CUSTOM_BINDS_BEGIN_MARKER}\n\
         binds {{\n\
             Mod+A {{ spawn \"true\"; quit; }}\n\
             Mod+B {{ spawn \"\"; }}\n\
         }}\n\
         {CUSTOM_BINDS_END_MARKER}\n",
    );
    assert!(parse_custom_keybinds_from_local_kdl(&multi_action_kdl).is_empty());
    assert!(split_command_args("echo\x0bhi").is_err());
    assert!(split_command_args("echo\x0chi").is_err());
}
