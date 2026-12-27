//! Parsing, lossless patching, override rendering, and `TerminalKind` identifier tests for
//! `terminal_config`.

use super::super::*;

#[test]
fn alacritty_import_patcher_orders_theme_before_overrides_and_keeps_custom_imports() {
    let existing = "# User comment\n[general]\nimport = [\n    \"~/.config/alacritty/custom.toml\",\n    \"~/.config/alacritty/niridesk-overrides.toml\",\n    \"~/.config/niri/theme/alacritty.toml\"\n]\n\n[env]\nTERM = \"xterm-256color\"\n";
    let out = patch_alacritty_toml_imports(existing, true, true);
    let custom_pos = out.find("custom.toml").unwrap();
    let theme_pos = out.find("niri/theme/alacritty.toml").unwrap();
    let ov_pos = out.find("niridesk-overrides.toml").unwrap();
    assert!(custom_pos < theme_pos);
    assert!(theme_pos < ov_pos);
    assert!(out.contains("[env]\nTERM = \"xterm-256color\""));
    assert!(out.contains("# User comment"));

    let theme_off = patch_alacritty_toml_imports(&out, false, true);
    assert!(!theme_off.contains("niri/theme/alacritty.toml"));
    assert!(theme_off.contains("niridesk-overrides.toml"));
    assert!(theme_off.contains("custom.toml"));
}

#[test]
fn alacritty_overrides_escapes_font_family_and_clamps_ranges() {
    let prefs = TerminalStudioPrefs {
        font_family: "My \"Quoted\" \\ Font".into(),
        font_size_pt: 99.0,
        opacity: 0.10,
        padding_x: 100,
        padding_y: 12,
        scrollback_lines: 10,
        cursor_shape: TerminalCursorShape::Block,
        cursor_blinking: TerminalCursorBlink::Always,
        decorations: TerminalDecorations::Full,
        ..Default::default()
    };
    let toml = render_alacritty_overrides_toml(&prefs).unwrap();
    assert!(toml.contains("live_config_reload = true"));
    assert!(toml.contains("family = \"My \\\"Quoted\\\" \\\\ Font\""));
    assert!(toml.contains("size = 28\n"));
    assert!(toml.contains("opacity = 0.4\n"));
    assert!(toml.contains("padding = { x = 32, y = 12 }"));
    assert!(toml.contains("history = 500\n"));
    assert!(toml.contains("shape = \"Block\", blinking = \"Always\""));
    assert!(toml.contains("decorations = \"Full\""));
}

#[test]
fn foot_kitty_and_ghostty_include_patchers_are_lossless_and_reversible() {
    let foot_in = "[main]\nfont=monospace:size=10\n\n[colors]\nbackground=101014\n";
    let foot_on = patch_foot_ini_include(foot_in, "/tmp/foot/niridesk-overrides.ini", true);
    assert!(foot_on.contains("include=/tmp/foot/niridesk-overrides.ini"));
    assert!(foot_on.find("include=").unwrap() < foot_on.find("[colors]").unwrap());
    let foot_off = patch_foot_ini_include(&foot_on, "/tmp/foot/niridesk-overrides.ini", false);
    assert!(!foot_off.contains("include="));
    assert!(foot_off.contains("background=101014"));

    let kitty_in = "enable_audio_bell no\n";
    let kitty_on = patch_kitty_conf_include(kitty_in, true);
    assert!(kitty_on.contains("include niridesk-overrides.conf"));
    assert!(kitty_on.contains("enable_audio_bell no"));
    let kitty_off = patch_kitty_conf_include(&kitty_on, false);
    assert!(!kitty_off.contains("niridesk-overrides.conf"));

    let ghostty_in = "shell-integration = fish\n";
    let ghostty_on = patch_ghostty_config_include(ghostty_in, true);
    assert!(ghostty_on.contains("config-file = ?niridesk-overrides.conf"));
    assert!(ghostty_on.contains("shell-integration = fish"));
    let ghostty_off = patch_ghostty_config_include(&ghostty_on, false);
    assert!(!ghostty_off.contains("niridesk-overrides.conf"));
}

#[test]
fn terminal_kind_from_identifier_handles_aliases_paths_desktop_stems_and_rejects_bad_input() {
    assert_eq!(TerminalKind::from_identifier("Alacritty"), Some(TerminalKind::Alacritty));
    assert_eq!(
        TerminalKind::from_identifier("  org.alacritty.desktop  "),
        Some(TerminalKind::Alacritty)
    );
    assert_eq!(
        TerminalKind::from_identifier("/usr/bin/footclient"),
        Some(TerminalKind::Foot)
    );
    assert_eq!(
        TerminalKind::from_identifier("com.mitchellh.ghostty.desktop"),
        Some(TerminalKind::Ghostty)
    );
    assert_eq!(
        TerminalKind::from_identifier("org.wezfurlong.wezterm"),
        Some(TerminalKind::WezTerm)
    );
    assert_eq!(
        TerminalKind::from_identifier("org.kde.konsole.desktop"),
        Some(TerminalKind::Konsole)
    );
    assert_eq!(
        TerminalKind::from_identifier("gnome_terminal"),
        Some(TerminalKind::GnomeTerminal)
    );
    assert_eq!(TerminalKind::from_identifier("org.gnome.Terminal"), Some(TerminalKind::GnomeTerminal));
    assert_eq!(TerminalKind::from_identifier(""), None);
    assert_eq!(TerminalKind::from_identifier("unknown-term"), None);
    assert_eq!(TerminalKind::from_identifier("foot\u{202E}"), None);

    assert!(TerminalKind::Alacritty.supports_overrides() && TerminalKind::Alacritty.supports_live_reload());
    assert!(TerminalKind::Foot.supports_overrides() && !TerminalKind::Foot.supports_live_reload());
    assert!(TerminalKind::Kitty.supports_overrides() && TerminalKind::Kitty.supports_live_reload());
    assert!(TerminalKind::Ghostty.supports_overrides() && TerminalKind::Ghostty.supports_live_reload());
    for unmanaged in [TerminalKind::WezTerm, TerminalKind::Konsole, TerminalKind::GnomeTerminal] {
        assert!(!unmanaged.supports_overrides());
        assert!(unmanaged.override_rel_path().is_none());
    }
}

#[test]
fn all_four_override_codecs_render_variants_clamp_non_finite_and_omit_empty_optionals() {
    let default_prefs = TerminalStudioPrefs::default();
    let alacritty_def = render_alacritty_overrides_toml(&default_prefs).unwrap();
    assert!(!alacritty_def.contains("[font.normal]"));
    assert!(alacritty_def.contains("opacity = 0.94\n"));
    assert!(alacritty_def.contains("padding = { x = 12, y = 8 }\n"));
    assert!(alacritty_def.contains("offset = { x = 0, y = 2 }\n"));
    assert!(alacritty_def.contains("shape = \"Beam\", blinking = \"On\""));
    assert!(alacritty_def.contains("decorations = \"None\""));
    assert!(alacritty_def.contains("duration = 0\n"));

    let foot_def = render_foot_overrides_ini(&default_prefs).unwrap();
    assert!(foot_def.contains("font=monospace:size=11.5\n"));
    assert!(foot_def.contains("pad=12x8\n"));
    assert!(foot_def.contains("selection-target=primary\n"));
    assert!(foot_def.contains("alpha=0.94\n"));
    assert!(foot_def.contains("style=beam\n"));
    assert!(foot_def.contains("blink=yes\n"));
    assert!(foot_def.contains("unfocused-style=hollow\n"));
    assert!(foot_def.contains("visual=no\n"));
    assert!(foot_def.contains("preferred=none\n"));

    let kitty_def = render_kitty_overrides_conf(&default_prefs).unwrap();
    assert!(!kitty_def.contains("font_family "));
    assert!(kitty_def.contains("font_size 11.5\n"));
    assert!(kitty_def.contains("modify_font cell_height +2px\n"));
    // Kitty `window_padding_width` expects vertical (y) before horizontal (x).
    assert!(kitty_def.contains("window_padding_width 8 12\n"));
    assert!(kitty_def.contains("cursor_shape beam\n"));
    assert!(kitty_def.contains("cursor_blink_interval 0.5\n"));
    assert!(kitty_def.contains("copy_on_select no\n"));
    assert!(kitty_def.contains("visual_bell_duration 0\n"));
    assert!(kitty_def.contains("hide_window_decorations yes\n"));

    let ghostty_def = render_ghostty_overrides_conf(&default_prefs).unwrap();
    assert!(!ghostty_def.contains("font-family = "));
    assert!(ghostty_def.contains("font-size = 11.5\n"));
    assert!(ghostty_def.contains("adjust-cell-height = 2\n"));
    assert!(ghostty_def.contains("window-padding-x = 12\n"));
    assert!(ghostty_def.contains("window-padding-y = 8\n"));
    assert!(ghostty_def.contains("window-decoration = false\n"));
    assert!(ghostty_def.contains("cursor-style = bar\n"));
    assert!(ghostty_def.contains("cursor-style-blink = true\n"));
    assert!(ghostty_def.contains("scrollback-limit = 1000000\n"));
    assert!(ghostty_def.contains("copy-on-select = false\n"));

    let custom = TerminalStudioPrefs {
        font_family: "JetBrains Mono".into(),
        font_size_pt: f32::NAN,
        line_offset_y: 0,
        opacity: f32::NEG_INFINITY,
        padding_x: 99,
        padding_y: 4,
        dynamic_padding: false,
        cursor_shape: TerminalCursorShape::Underline,
        cursor_blinking: TerminalCursorBlink::Off,
        unfocused_hollow: false,
        scrollback_lines: 200_000,
        copy_on_select: true,
        visual_bell_ms: 250,
        decorations: TerminalDecorations::Full,
        follow_niridesk_theme: false,
    };

    let alacritty_c = render_alacritty_overrides_toml(&custom).unwrap();
    assert!(alacritty_c.contains("[font.normal]\nfamily = \"JetBrains Mono\"\n"));
    assert!(alacritty_c.contains("[font.bold_italic]\nfamily = \"JetBrains Mono\"\n"));
    assert!(alacritty_c.contains("opacity = 0.94\n"));
    assert!(alacritty_c.contains("size = 11.5\n"));
    assert!(alacritty_c.contains("padding = { x = 32, y = 4 }\n"));
    assert!(alacritty_c.contains("shape = \"Underline\", blinking = \"Off\""));
    assert!(alacritty_c.contains("unfocused_hollow = false\n"));
    assert!(alacritty_c.contains("save_to_clipboard = true\n"));
    assert!(alacritty_c.contains("duration = 250\n"));
    assert!(!alacritty_c.contains("NaN") && !alacritty_c.contains("inf"));

    let foot_c = render_foot_overrides_ini(&custom).unwrap();
    assert!(foot_c.contains("font=JetBrains Mono:size=11.5\n"));
    assert!(foot_c.contains("pad=32x4\n"));
    assert!(foot_c.contains("selection-target=clipboard\n"));
    assert!(foot_c.contains("alpha=0.94\n"));
    assert!(foot_c.contains("lines=100000\n"));
    assert!(foot_c.contains("style=underline\n"));
    assert!(foot_c.contains("blink=no\n"));
    assert!(foot_c.contains("unfocused-style=unchanged\n"));
    assert!(foot_c.contains("visual=yes\n"));
    assert!(foot_c.contains("preferred=server\n"));

    let kitty_c = render_kitty_overrides_conf(&custom).unwrap();
    assert!(kitty_c.contains("font_family JetBrains Mono\n"));
    assert!(!kitty_c.contains("modify_font cell_height"));
    assert!(kitty_c.contains("background_opacity 0.94\n"));
    assert!(kitty_c.contains("window_padding_width 4 32\n"));
    assert!(kitty_c.contains("cursor_shape underline\n"));
    assert!(kitty_c.contains("cursor_blink_interval 0\n"));
    assert!(kitty_c.contains("scrollback_lines 100000\n"));
    assert!(kitty_c.contains("copy_on_select yes\n"));
    assert!(kitty_c.contains("visual_bell_duration 0.25\n"));
    assert!(kitty_c.contains("hide_window_decorations no\n"));

    let ghostty_c = render_ghostty_overrides_conf(&custom).unwrap();
    assert!(ghostty_c.contains("font-family = JetBrains Mono\n"));
    assert!(!ghostty_c.contains("adjust-cell-height"));
    assert!(ghostty_c.contains("background-opacity = 0.94\n"));
    assert!(ghostty_c.contains("window-padding-x = 32\n"));
    assert!(ghostty_c.contains("window-padding-y = 4\n"));
    assert!(ghostty_c.contains("window-decoration = true\n"));
    assert!(ghostty_c.contains("cursor-style = underline\n"));
    assert!(ghostty_c.contains("cursor-style-blink = false\n"));
    assert!(ghostty_c.contains("scrollback-limit = 10000000\n"));
    assert!(ghostty_c.contains("copy-on-select = clipboard\n"));
}

#[test]
fn alacritty_import_patcher_handles_missing_general_quoted_brackets_comments_and_unknown_keys() {
    // Missing `[general]` (and `[general.extra]` must not be mistaken for `[general]`).
    let no_general = "[colors.primary]\nbackground = \"#11111b\"\n\n[general.extra]\ncustom = true\n";
    let patched = patch_alacritty_toml_imports(no_general, true, true);
    assert!(patched.starts_with(&format!(
        "[general]\nimport = [\"{ALACRITTY_THEME_IMPORT_STR}\", \"{ALACRITTY_OVERRIDES_IMPORT_STR}\"]\n\n"
    )));
    assert!(patched.contains("[colors.primary]\nbackground = \"#11111b\""));
    assert!(patched.contains("[general.extra]\ncustom = true"));

    // `[general]` present without `import = [...]` keeps unrelated keys before next section.
    let general_no_import = "[general]\nworking_directory = \"/tmp\"\n\n[window]\nopacity = 0.9\n";
    let patched_gen = patch_alacritty_toml_imports(general_no_import, false, true);
    let wd_pos = patched_gen.find("working_directory = \"/tmp\"").unwrap();
    let imp_pos = patched_gen.find("import = [").unwrap();
    let win_pos = patched_gen.find("[window]").unwrap();
    assert!(wd_pos < imp_pos && imp_pos < win_pos);

    // Multi-line array with `#` and `]` inside quotes, inline comments, single quotes, duplicates,
    // and legacy absolute managed import paths.
    let tricky = "[general]\nimport = [\n  \"~/.config/a#b.toml\", # trailing note\n  '~/.config/dir[1]/c.toml',\n  \"~/.config/a#b.toml\",\n  \"/home/legacy/.config/niri/theme/alacritty.toml\",\n  \"/home/legacy/.config/alacritty/niridesk-overrides.toml\",\n]\n";
    let out = patch_alacritty_toml_imports(tricky, true, true);
    assert!(out.contains("a#b.toml"));
    assert_eq!(out.matches("a#b.toml").count(), 1);
    assert!(out.contains("dir[1]/c.toml"));
    assert!(!out.contains("/home/legacy/"));
    assert!(out.contains(ALACRITTY_THEME_IMPORT_STR));
    assert!(out.contains(ALACRITTY_OVERRIDES_IMPORT_STR));

    // Disabling both managed imports with no user imports leaves an empty valid array.
    let cleared = patch_alacritty_toml_imports(
        &format!("[general]\nimport = [\"{ALACRITTY_THEME_IMPORT_STR}\", \"{ALACRITTY_OVERRIDES_IMPORT_STR}\"]\n"),
        false,
        false,
    );
    assert_eq!(cleared, "[general]\nimport = []\n");
}

#[test]
fn foot_kitty_ghostty_patchers_preserve_unknown_keys_and_handle_edge_sections() {
    // Foot: `[main-extra]` is not `[main]`; custom include is preserved; stale managed path replaced.
    let foot_no_main = "[main-extra]\nfoo=bar\n\n[colors]\ninclude=/old/.config/foot/niridesk-overrides.ini\nbackground=101014\n";
    let foot_patched = patch_foot_ini_include(foot_no_main, "/cfg/foot/niridesk-overrides.ini", true);
    assert!(foot_patched.starts_with("[main]\ninclude=/cfg/foot/niridesk-overrides.ini\n\n"));
    assert!(foot_patched.contains("[main-extra]\nfoo=bar"));
    assert!(foot_patched.contains("background=101014"));
    assert!(!foot_patched.contains("/old/"));

    let foot_custom = "[main]\ninclude=/custom/user.ini\ninclude=/old/.config/foot/niridesk-overrides.ini\n";
    let foot_updated = patch_foot_ini_include(foot_custom, "/new/foot/niridesk-overrides.ini", true);
    assert!(foot_updated.contains("include=/custom/user.ini"));
    assert!(foot_updated.contains("include=/new/foot/niridesk-overrides.ini"));
    assert!(!foot_updated.contains("/old/"));
    assert_eq!(patch_foot_ini_include(foot_custom, "", true), "[main]\ninclude=/custom/user.ini\n");

    // Kitty: deduplicates repeated managed directive while keeping user includes and settings.
    let kitty_dup = "# header\ninclude themes/user.conf\ninclude niridesk-overrides.conf\ninclude niridesk-overrides.conf\nfont_size 10\n";
    let kitty_on = patch_kitty_conf_include(kitty_dup, true);
    assert_eq!(kitty_on.matches("include niridesk-overrides.conf").count(), 1);
    assert!(kitty_on.contains("include themes/user.conf"));
    assert!(kitty_on.contains("font_size 10"));
    assert_eq!(patch_kitty_conf_include("include niridesk-overrides.conf\n", false), "");

    // Ghostty: strips both spaced and compact forms while preserving custom `config-file` entries.
    let ghostty_dup = "theme = custom\nconfig-file = ?other.conf\nconfig-file=?niridesk-overrides.conf\nconfig-file = ?niridesk-overrides.conf\n";
    let ghostty_on = patch_ghostty_config_include(ghostty_dup, true);
    assert_eq!(ghostty_on.matches("niridesk-overrides.conf").count(), 1);
    assert!(ghostty_on.contains("config-file = ?other.conf"));
    assert!(ghostty_on.contains("theme = custom"));
    let ghostty_off = patch_ghostty_config_include(&ghostty_on, false);
    assert!(!ghostty_off.contains("niridesk-overrides.conf"));
    assert!(ghostty_off.contains("config-file = ?other.conf"));
}
