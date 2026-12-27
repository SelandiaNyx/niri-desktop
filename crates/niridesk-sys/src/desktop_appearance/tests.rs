//! Unit Tests for `desktop_appearance` (Font Classification, Theme Scan, GTK INI & Input KDL).

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::system_ops::{InputSettingsKdl, SystemOpsError};

use super::*;

fn make_temp_sandbox(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = env::temp_dir().join(format!(
        "niridesk-desktop-app-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn parse_fc_list_fonts_classifies_ui_mono_and_nerd_fonts() {
    let all_raw = "\
Adwaita Sans
Noto Sans CJK SC,Noto Sans CJK SC Medium
Noto Sans Anatolian Hieroglyphs
JetBrainsMono Nerd Font,JetBrainsMono NF
JetBrainsMono Nerd Font Mono,JetBrainsMono NFM
JetBrainsMono Nerd Font Propo,JetBrainsMono NFP
Adwaita Mono
Noto Color Emoji
Inter,Inter Variable
";
    let mono_raw = "\
Adwaita Mono
JetBrainsMono Nerd Font
JetBrainsMono Nerd Font Mono
Noto Color Emoji
";
    let snap = parse_fc_list_fonts(all_raw, Some(mono_raw));
    assert!(snap.fontconfig_available);
    assert!(snap.has_nerd_font);
    assert_eq!(
        snap.nerd_fonts,
        vec![
            "JetBrainsMono Nerd Font",
            "JetBrainsMono Nerd Font Mono",
            "JetBrainsMono Nerd Font Propo",
        ]
    );
    assert!(snap.mono_fonts.contains(&"Adwaita Mono".to_string()));
    assert!(
        snap.mono_fonts
            .contains(&"JetBrainsMono Nerd Font".to_string())
    );
    assert!(
        !snap
            .mono_fonts
            .contains(&"JetBrainsMono Nerd Font Propo".to_string())
    );
    assert!(!snap.mono_fonts.contains(&"Noto Color Emoji".to_string()));

    assert!(snap.ui_fonts.contains(&"Adwaita Sans".to_string()));
    assert!(snap.ui_fonts.contains(&"Inter".to_string()));
    assert!(snap.ui_fonts.contains(&"Noto Sans CJK SC".to_string()));
    assert!(
        snap.ui_fonts
            .contains(&"JetBrainsMono Nerd Font Propo".to_string())
    );
    // Primary UI fonts must sort ahead of secondary script-specific Noto fonts and emoji fonts.
    let pos_inter = snap.ui_fonts.iter().position(|f| f == "Inter").unwrap();
    let pos_cjk = snap
        .ui_fonts
        .iter()
        .position(|f| f == "Noto Sans CJK SC")
        .unwrap();
    let pos_anatolian = snap
        .ui_fonts
        .iter()
        .position(|f| f == "Noto Sans Anatolian Hieroglyphs")
        .unwrap();
    let pos_emoji = snap
        .ui_fonts
        .iter()
        .position(|f| f == "Noto Color Emoji")
        .unwrap();
    assert!(pos_inter < pos_anatolian);
    assert!(pos_cjk < pos_anatolian);
    assert!(pos_anatolian < pos_emoji);
}

#[test]
fn parse_fc_list_fonts_without_mono_hint_still_detects_mono_and_no_nerd_font() {
    let raw = "Fira Sans\nFira Code\nDejaVu Sans Mono\nNoto Sans\n";
    let snap = parse_fc_list_fonts(raw, None);
    assert!(!snap.has_nerd_font);
    assert!(snap.nerd_fonts.is_empty());
    assert_eq!(snap.mono_fonts, vec!["DejaVu Sans Mono", "Fira Code"]);
    assert_eq!(snap.ui_fonts, vec!["Fira Sans", "Noto Sans"]);
}

#[test]
fn scan_icon_and_cursor_themes_respects_xdg_priority_and_filters_incomplete_dirs() {
    let root = make_temp_sandbox("themes");
    let user_icons = root.join("user_data/icons");
    let sys_icons = root.join("sys_data/icons");

    // User-level icon + cursor theme overrides system one with same ID
    fs::create_dir_all(user_icons.join("StudioIcons/16x16/apps")).unwrap();
    fs::write(
        user_icons.join("StudioIcons/index.theme"),
        "[Icon Theme]\nName=Studio User Icons\nComment=Override\nDirectories=16x16/apps\n",
    )
    .unwrap();
    fs::create_dir_all(sys_icons.join("StudioIcons/16x16/apps")).unwrap();
    fs::write(
        sys_icons.join("StudioIcons/index.theme"),
        "[Icon Theme]\nName=Studio System Icons\nDirectories=16x16/apps\n",
    )
    .unwrap();

    // Hidden fallback icon theme (`hicolor`)
    fs::create_dir_all(sys_icons.join("hicolor")).unwrap();
    fs::write(
        sys_icons.join("hicolor/index.theme"),
        "[Icon Theme]\nName=Hicolor\nHidden=true\nDirectories=16x16/apps\n",
    )
    .unwrap();

    // Cursor-only theme (`cursors/` present, no `Directories=` in `index.theme`)
    fs::create_dir_all(user_icons.join("StudioCursor/cursors")).unwrap();
    fs::write(
        user_icons.join("StudioCursor/index.theme"),
        "[Icon Theme]\nName=Studio Cursor\nComment=Crisp pointer\n",
    )
    .unwrap();

    // Incomplete theme (e.g. `default` with only `Inherits=`) -> neither icon nor cursor
    fs::create_dir_all(sys_icons.join("default")).unwrap();
    fs::write(
        sys_icons.join("default/index.theme"),
        "[Icon Theme]\nInherits=StudioIcons\n",
    )
    .unwrap();

    let (icons, cursors) =
        scan_icon_and_cursor_themes_in(&[user_icons.clone(), sys_icons.clone()]);
    assert_eq!(icons.len(), 2);
    let studio = icons.iter().find(|t| t.id == "StudioIcons").unwrap();
    assert_eq!(studio.display_name, "Studio User Icons");
    assert_eq!(studio.path, user_icons.join("StudioIcons"));
    assert!(!studio.hidden);

    let visible = visible_icon_themes(&icons, None);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, "StudioIcons");

    assert_eq!(cursors.len(), 1);
    assert_eq!(cursors[0].id, "StudioCursor");
    assert_eq!(cursors[0].display_name, "Studio Cursor");
    assert_eq!(cursors[0].comment.as_deref(), Some("Crisp pointer"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scan_icon_and_cursor_themes_skips_oversized_index_theme() {
    let root = make_temp_sandbox("themes-oversized");
    let icons_dir = root.join("icons");

    // Oversized icon theme (> 512 KiB) must be skipped cleanly without aborting the scan.
    let huge_icon_dir = icons_dir.join("HugeIcons");
    fs::create_dir_all(&huge_icon_dir).unwrap();
    let mut huge_index = String::from("[Icon Theme]\nName=Huge Icons\nDirectories=16x16/apps\n# ");
    huge_index.push_str(&"x".repeat(512 * 1024 + 1));
    fs::write(huge_icon_dir.join("index.theme"), huge_index).unwrap();

    // Valid sibling icon theme must still be discovered.
    let small_icon_dir = icons_dir.join("SmallIcons");
    fs::create_dir_all(&small_icon_dir).unwrap();
    fs::write(
        small_icon_dir.join("index.theme"),
        "[Icon Theme]\nName=Small Icons\nDirectories=16x16/apps\n",
    )
    .unwrap();

    // Cursor theme with oversized index.theme still registers via `cursors/` with ID fallback name.
    let huge_cursor_dir = icons_dir.join("HugeCursor");
    fs::create_dir_all(huge_cursor_dir.join("cursors")).unwrap();
    let mut huge_cursor_index = String::from("[Icon Theme]\nName=Should Ignore\n# ");
    huge_cursor_index.push_str(&"y".repeat(512 * 1024 + 1));
    fs::write(huge_cursor_dir.join("index.theme"), huge_cursor_index).unwrap();

    let (icons, cursors) = scan_icon_and_cursor_themes_in(&[icons_dir]);
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].id, "SmallIcons");
    assert_eq!(cursors.len(), 1);
    assert_eq!(cursors[0].id, "HugeCursor");
    assert_eq!(cursors[0].display_name, "HugeCursor");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn gtk_settings_ini_roundtrip_preserves_unrelated_keys_and_rejects_symlinks() {
    let root = make_temp_sandbox("gtk-ini");
    let ini_path = root.join("gtk-4.0/settings.ini");
    fs::create_dir_all(ini_path.parent().unwrap()).unwrap();
    let initial = "\
# User custom GTK4 config
[Settings]
gtk-cursor-blink=true
gtk-cursor-blink-time=1000
gtk-decoration-layout=icon:minimize,maximize,close
gtk-font-name=Old Font 9
gtk-icon-theme-name=OldIcons
gtk-theme-name=CustomUserTheme

[OtherSection]
custom-flag=keep-me
";
    fs::write(&ini_path, initial).unwrap();

    write_gtk_settings_ini_at(
        &ini_path,
        &[
            ("gtk-font-name", "Inter 11"),
            ("gtk-cursor-theme-name", "Breeze_Snow"),
            ("gtk-cursor-theme-size", "32"),
        ],
    )
    .unwrap();

    let after = fs::read_to_string(&ini_path).unwrap();
    assert!(after.contains("# User custom GTK4 config"));
    assert!(after.contains("gtk-cursor-blink=true"));
    assert!(after.contains("gtk-decoration-layout=icon:minimize,maximize,close"));
    assert!(after.contains("gtk-theme-name=CustomUserTheme"));
    assert!(after.contains("gtk-icon-theme-name=OldIcons"));
    assert!(after.contains("[OtherSection]\ncustom-flag=keep-me"));
    assert!(after.contains("gtk-font-name=Inter 11"));
    assert!(after.contains("gtk-cursor-theme-name=Breeze_Snow"));
    assert!(after.contains("gtk-cursor-theme-size=32"));

    let parsed = parse_gtk_settings_ini(&after);
    assert_eq!(parsed.font_name.as_deref(), Some("Inter 11"));
    assert_eq!(parsed.icon_theme_name.as_deref(), Some("OldIcons"));
    assert_eq!(parsed.cursor_theme_name.as_deref(), Some("Breeze_Snow"));
    assert_eq!(parsed.cursor_theme_size, Some(32));

    // Symlink rejection guard
    let sym_target = root.join("real.ini");
    fs::write(&sym_target, "[Settings]\n").unwrap();
    let sym_path = root.join("gtk-3.0-link.ini");
    symlink(&sym_target, &sym_path).unwrap();
    let err =
        write_gtk_settings_ini_at(&sym_path, &[("gtk-font-name", "Inter 10")]).unwrap_err();
    assert!(matches!(err, SystemOpsError::PermissionDenied(_)));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn split_gtk_font_name_handles_multiword_and_numeric_families() {
    assert_eq!(
        split_gtk_font_name("Noto Sans CJK SC 10.5"),
        ("Noto Sans CJK SC".to_string(), Some(11))
    );
    assert_eq!(
        split_gtk_font_name("JetBrainsMono Nerd Font 12"),
        ("JetBrainsMono Nerd Font".to_string(), Some(12))
    );
    assert_eq!(
        split_gtk_font_name("0xProto Nerd Font"),
        ("0xProto Nerd Font".to_string(), None)
    );
}

#[test]
fn patch_input_kdl_cursor_preserves_input_rules_and_comments_and_roundtrips() {
    let existing = "\
// User comment preserved
input {
    keyboard {
        xkb { layout \"us\"; }
        repeat-delay 250
        repeat-rate 40
        numlock
    }
    mouse { accel-profile \"flat\"; }
    workspace-auto-back-and-forth
}

cursor {
    xcursor-theme \"OldCursor\"
    xcursor-size 24
    // Keep cursor hide preference
    hide-when-typing
    hide-after-inactive-ms 3000
}

gestures {
    hot-corners { off; }
}
";
    let patched = patch_input_kdl_cursor(Some(existing), "NewCursor", 32).unwrap();
    assert!(patched.contains("// User comment preserved"));
    assert!(patched.contains("// Keep cursor hide preference"));
    assert!(patched.contains("hide-when-typing"));
    assert!(patched.contains("hide-after-inactive-ms 3000"));
    assert!(patched.contains("xcursor-theme \"NewCursor\""));
    assert!(patched.contains("xcursor-size 32"));

    let parsed = InputSettingsKdl::parse_kdl(&patched);
    assert_eq!(parsed.xcursor_theme, "NewCursor");
    assert_eq!(parsed.xcursor_size, 32);
    assert!(parsed.numlock);
    assert!(parsed.cursor_hide_when_typing);
    assert_eq!(parsed.cursor_hide_after_inactive_ms, Some(3000));

    // Single-line cursor block & missing cursor block cases
    let single_line = "\
input {
    keyboard {
        xkb { layout \"de\"; }
    }
}
cursor { xcursor-theme \"A\"; xcursor-size 20; hide-when-typing; }
";
    let patched_single = patch_input_kdl_cursor(Some(single_line), "B", 48).unwrap();
    let parsed_single = InputSettingsKdl::parse_kdl(&patched_single);
    assert_eq!(parsed_single.xcursor_theme, "B");
    assert_eq!(parsed_single.xcursor_size, 48);
    assert_eq!(parsed_single.xkb_layout, "de");
    assert!(parsed_single.cursor_hide_when_typing);

    let no_cursor = "\
input {
    keyboard {
        xkb { layout \"gb\"; }
    }
}
";
    let patched_added = patch_input_kdl_cursor(Some(no_cursor), "AddedTheme", 28).unwrap();
    let parsed_added = InputSettingsKdl::parse_kdl(&patched_added);
    assert_eq!(parsed_added.xcursor_theme, "AddedTheme");
    assert_eq!(parsed_added.xcursor_size, 28);
    assert_eq!(parsed_added.xkb_layout, "gb");
}

#[test]
fn validation_rejects_unsafe_fonts_themes_and_out_of_range_sizes() {
    assert!(validate_font_family_name("").is_err());
    assert!(validate_font_family_name("Bad\nFont").is_err());
    assert!(validate_font_family_name("Bad=Font").is_err());
    assert!(validate_theme_id("../escape").is_err());
    assert!(validate_theme_id("bad/name").is_err());
    assert!(validate_theme_id("bad\"quote").is_err());
    assert!(validate_cursor_size(8).is_err());
    assert!(validate_cursor_size(128).is_err());
    assert!(validate_font_size_pt(4).is_err());
    assert!(validate_font_size_pt(72).is_err());
    assert!(patch_input_kdl_cursor(None, "Bad\"Theme", 24).is_err());
    assert!(patch_input_kdl_cursor(None, "ValidTheme", 120).is_err());
}

#[test]
fn validation_and_ini_codecs_block_bidi_crlf_nul_and_ini_injection() {
    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    assert!(validate_font_family_name("-leading-dash").is_err());
    assert!(validate_theme_id("-leading-dash").is_err());
    for ch in bidi_all.chars() {
        let s = format!("Inter{ch}Sans");
        assert!(validate_font_family_name(&s).is_err(), "font allowed {ch:?}");
        assert!(validate_theme_id(&s).is_err(), "theme allowed {ch:?}");
    }

    // `patch_gtk_settings_ini` silently ignores unsafe keys/values; `write_gtk_settings_ini_at` errors.
    let patched = patch_gtk_settings_ini(
        Some("[Settings]\ngtk-font-name=Inter 10\n"),
        &[
            ("gtk-font-name\n[Evil]", "Hack 10"),
            ("gtk-icon-theme-name", "Papirus\r\n[Evil]\nfoo=bar"),
            ("gtk-cursor-theme-name", "Breeze\u{202E}\0"),
            ("gtk-cursor-theme-size", "24"),
        ],
    );
    assert!(!patched.contains("[Evil]"));
    assert!(!patched.contains('\u{202E}'));
    assert!(!patched.contains('\0'));
    assert!(patched.contains("gtk-font-name=Inter 10"));
    assert!(patched.contains("gtk-cursor-theme-size=24"));

    let root = make_temp_sandbox("gtk-inject");
    let ini_path = root.join("gtk-4.0/settings.ini");
    fs::create_dir_all(ini_path.parent().unwrap()).unwrap();
    let err = write_gtk_settings_ini_at(&ini_path, &[("gtk-font-name", "Inter 10\r\n[Evil]")])
        .unwrap_err();
    assert!(matches!(err, SystemOpsError::Validation(_)));
    assert!(!ini_path.exists());

    // Symlinked parent directory must be refused.
    let real_parent = root.join("real-gtk");
    fs::create_dir_all(&real_parent).unwrap();
    let link_parent = root.join("link-gtk");
    symlink(&real_parent, &link_parent).unwrap();
    let parent_err = write_gtk_settings_ini_at(
        &link_parent.join("settings.ini"),
        &[("gtk-font-name", "Inter 10")],
    )
    .unwrap_err();
    assert!(matches!(parent_err, SystemOpsError::PermissionDenied(_)));

    // `parse_gtk_settings_ini` and `scan_icon_and_cursor_themes_in` strip control/Bidi/NUL chars.
    let parsed = parse_gtk_settings_ini(&format!(
        "[Settings]\ngtk-font-name=Inter{bidi_all}\x07\0 11\ngtk-icon-theme-name=Papirus\r\x1bDark\n"
    ));
    assert_eq!(parsed.font_name.as_deref(), Some("Inter 11"));
    assert_eq!(parsed.icon_theme_name.as_deref(), Some("PapirusDark"));

    let icons_dir = root.join("icons");
    fs::create_dir_all(icons_dir.join("DirtyIcons")).unwrap();
    fs::write(
        icons_dir.join("DirtyIcons/index.theme"),
        format!("[Icon Theme]\nName=Clean{bidi_all}\x1bName\nComment=Safe\0Desc\nDirectories=16x16\n"),
    )
    .unwrap();
    let (icons, _) = scan_icon_and_cursor_themes_in(&[icons_dir]);
    assert_eq!(icons.len(), 1);
    assert_eq!(icons[0].display_name, "CleanName");
    assert_eq!(icons[0].comment.as_deref(), Some("SafeDesc"));

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn parses_empty_or_comment_only_ini_and_dedups_fc_list_fonts() {
    // Empty and comment-only INI yield None for all optional fields.
    let empty_parsed = parse_gtk_settings_ini("");
    assert!(empty_parsed.font_name.is_none());
    assert!(empty_parsed.icon_theme_name.is_none());
    assert!(empty_parsed.cursor_theme_name.is_none());
    assert!(empty_parsed.cursor_theme_size.is_none());

    let comment_only = parse_gtk_settings_ini("# comment\n; another\n[Other]\ngtk-font-name=Skip 10\n");
    assert!(comment_only.font_name.is_none());

    // Invalid non-numeric cursor size is ignored cleanly.
    let bad_size = parse_gtk_settings_ini("[Settings]\ngtk-cursor-theme-size=not-a-num\n");
    assert!(bad_size.cursor_theme_size.is_none());

    // `patch_input_kdl_cursor(None, ...)` creates a clean cursor block that round-trips.
    let created = patch_input_kdl_cursor(None, "FreshCursor", 24).unwrap();
    let parsed_created = InputSettingsKdl::parse_kdl(&created);
    assert_eq!(parsed_created.xcursor_theme, "FreshCursor");
    assert_eq!(parsed_created.xcursor_size, 24);

    // `parse_fc_list_fonts` handles empty input, blank lines, and deduplicates repeats.
    let empty_fonts = parse_fc_list_fonts("", None);
    assert!(empty_fonts.ui_fonts.is_empty());
    assert!(empty_fonts.mono_fonts.is_empty());
    assert!(empty_fonts.nerd_fonts.is_empty());
    assert!(!empty_fonts.has_nerd_font);

    let dup_fonts = parse_fc_list_fonts("\nInter\n  \nInter\nAdwaita Mono\nAdwaita Mono\n", None);
    assert_eq!(dup_fonts.ui_fonts, vec!["Inter"]);
    assert_eq!(dup_fonts.mono_fonts, vec!["Adwaita Mono"]);
}

#[test]
fn validation_rejects_control_chars_dot_segments_and_handles_split_font_edge_cases() {
    assert!(validate_theme_id(".").is_err());
    assert!(validate_theme_id("..").is_err());
    assert!(validate_theme_id("").is_err());
    assert!(validate_theme_id("   ").is_err());
    assert!(validate_font_family_name("   ").is_err());
    for ctrl in ['\0', '\x07', '\x1b', '\r', '\n'] {
        assert!(
            validate_font_family_name(&format!("Font{ctrl}Name")).is_err(),
            "font allowed ctrl={ctrl:?}"
        );
        assert!(
            validate_theme_id(&format!("Theme{ctrl}Id")).is_err(),
            "theme allowed ctrl={ctrl:?}"
        );
    }

    assert_eq!(split_gtk_font_name(""), ("".to_string(), None));
    assert_eq!(split_gtk_font_name("   "), ("".to_string(), None));
    assert_eq!(
        split_gtk_font_name("Inter Regular 10.2"),
        ("Inter Regular".to_string(), Some(10))
    );
}

