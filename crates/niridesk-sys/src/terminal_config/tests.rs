//! Unit tests for `terminal_config` (TOML/INI/Kitty/Ghostty lossless patchers, escaping/clamping,
//! `components.json` key preservation, apply/reset round-trips, and shell discovery).

use std::fs;

use serde_json::Value;

use super::*;
use crate::system_ops::create_unique_stage_dir;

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
fn apply_reset_and_components_json_preserve_unrelated_keys() {
    let stage = create_unique_stage_dir("term-studio").unwrap();
    let cfg = stage.0.join("config");
    let state = stage.0.join("state");
    let bak = stage.0.join("backups");
    let etc_shells = stage.0.join("shells");
    fs::create_dir_all(cfg.join("alacritty")).unwrap();
    fs::create_dir_all(&state).unwrap();
    fs::write(
        &etc_shells,
        "/bin/sh\n/bin/bash\n/usr/bin/fish\n/usr/bin/zsh\n",
    )
    .unwrap();
    fs::write(
        state.join("components.json"),
        "{\n  \"browser\": \"firefox\",\n  \"terminal\": \"kitty\"\n}\n",
    )
    .unwrap();
    fs::write(
        cfg.join("alacritty/alacritty.toml"),
        "[general]\nimport = [\"~/.config/niri/theme/alacritty.toml\"]\n",
    )
    .unwrap();

    set_default_terminal_emulator_in(&state, &bak, TerminalKind::Alacritty).unwrap();
    let comp_raw: Value =
        serde_json::from_str(&fs::read_to_string(state.join("components.json")).unwrap()).unwrap();
    assert_eq!(comp_raw["browser"], "firefox");
    assert_eq!(comp_raw["terminal"], "alacritty");

    let prefs = TerminalStudioPrefs {
        font_size_pt: 13.0,
        opacity: 0.90,
        ..Default::default()
    };
    let outcome = apply_terminal_studio_prefs_in(
        &cfg,
        &state,
        &bak,
        &prefs,
        &[
            TerminalKind::Alacritty,
            TerminalKind::Foot,
            TerminalKind::Kitty,
            TerminalKind::Ghostty,
        ],
    )
    .unwrap();
    assert_eq!(outcome.applied_terminals.len(), 4);
    assert!(cfg.join(ALACRITTY_OVERRIDES_REL).is_file());
    assert!(cfg.join(FOOT_OVERRIDES_REL).is_file());
    assert!(cfg.join(KITTY_OVERRIDES_REL).is_file());
    assert!(cfg.join(GHOSTTY_OVERRIDES_REL).is_file());
    assert!(bak.join("alacritty_toml").is_dir());

    let probed = probe_terminal_studio_state_in(&cfg, &state, &etc_shells);
    assert_eq!(probed.active_default, Some(TerminalKind::Alacritty));
    assert_eq!(probed.prefs.font_size_pt, 13.0);
    assert!(probed.installed_shells.iter().any(|s| s.ends_with("/fish")));
    assert!(probed.installed_shells.iter().any(|s| s.ends_with("/bash")));

    reset_terminal_overrides_in(&cfg, &state, &bak, TerminalKind::Alacritty).unwrap();
    let after_reset = load_terminal_studio_prefs_in(&state);
    assert_eq!(after_reset.font_size_pt, TerminalStudioPrefs::default().font_size_pt);
    assert!(!cfg.join(ALACRITTY_OVERRIDES_REL).exists());
    let alacritty_after = fs::read_to_string(cfg.join("alacritty/alacritty.toml")).unwrap();
    assert!(alacritty_after.contains("niri/theme/alacritty.toml"));
    assert!(!alacritty_after.contains("niridesk-overrides.toml"));

    reset_terminal_overrides_in(&cfg, &state, &bak, TerminalKind::Foot).unwrap();
    let foot_after = fs::read_to_string(cfg.join("foot/foot.ini")).unwrap();
    assert!(!foot_after.contains("include="));
}

#[test]
fn validation_rejects_control_characters_in_font_family() {
    let bad = TerminalStudioPrefs {
        font_family: "Hack\nInjected=1".into(),
        ..Default::default()
    };
    assert!(render_alacritty_overrides_toml(&bad).is_err());
}

#[test]
fn codecs_reject_bidi_delimiters_and_guard_non_finite_floats_and_symlinks() {
    use std::os::unix::fs::symlink;
    use super::alacritty_codec::{escape_toml_basic_string, format_f32_clean};

    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    for ch in bidi_all.chars() {
        let bad = TerminalStudioPrefs {
            font_family: format!("Hack{ch}"),
            ..Default::default()
        };
        assert!(bad.sanitized().is_err(), "accepted Bidi char {ch:?}");
    }

    // Non-finite floats fall back to safe finite defaults and never emit `NaN`/`inf`.
    let non_finite = TerminalStudioPrefs {
        font_size_pt: f32::NAN,
        opacity: f32::INFINITY,
        ..Default::default()
    };
    let clean = non_finite.sanitized().unwrap();
    assert_eq!(clean.font_size_pt, 11.5);
    assert_eq!(clean.opacity, 0.94);
    assert_eq!(format_f32_clean(f32::NAN), "0");
    assert_eq!(format_f32_clean(f32::NEG_INFINITY), "0");
    assert_eq!(format_f32_clean(-0.0), "0");

    // TOML control escaping covers BEL/BS/FF/ESC/DEL/NUL.
    assert_eq!(
        escape_toml_basic_string("a\x00\x08\x0c\x1b\x7fb"),
        "a\\u0000\\b\\f\\u001B\\u007Fb"
    );

    // Duplicate `[general] import` lines never leak placeholder token and drop unsafe imports.
    let dup_toml = "[general]\nimport = [\"~/.config/a.toml\", \"bad\x1b.toml\"]\nimport = [\"~/.config/b.toml\", \"evil\u{202E}.toml\"]\n";
    let patched_dup = patch_alacritty_toml_imports(dup_toml, true, true);
    assert!(!patched_dup.contains("__NIRIDESK_IMPORT_SLOT__"));
    assert!(patched_dup.contains("a.toml") && patched_dup.contains("b.toml"));
    assert!(!patched_dup.contains("bad") && !patched_dup.contains("evil") && !patched_dup.contains('\u{202E}'));

    // Non-TOML override renderers reject fontconfig/config delimiter injection.
    let colon_font = TerminalStudioPrefs {
        font_family: "Monospace:size=99".into(),
        ..Default::default()
    };
    assert!(render_foot_overrides_ini(&colon_font).is_err());
    for bad_fam in ["Hack=1", "Hack#comment", "Hack[sec]", "Hack;x", "Hack\"q"] {
        let p = TerminalStudioPrefs {
            font_family: bad_fam.into(),
            ..Default::default()
        };
        assert!(render_foot_overrides_ini(&p).is_err());
        assert!(render_kitty_overrides_conf(&p).is_err());
        assert!(render_ghostty_overrides_conf(&p).is_err());
    }

    // `patch_foot_ini_include` refuses CRLF/NUL/Bidi override paths.
    let foot_evil = patch_foot_ini_include(
        "[main]\nfont=monospace:size=10\n",
        "/tmp/foot\r\n[main]\nfont=evil\u{202E}\0",
        true,
    );
    assert!(!foot_evil.contains("include="));
    assert!(!foot_evil.contains("evil"));

    // `apply_terminal_studio_prefs_in` refuses symlinked `terminal-studio.json`.
    let stage = create_unique_stage_dir("term-symlink").unwrap();
    let cfg = stage.0.join("config");
    let state = stage.0.join("state");
    let bak = stage.0.join("backups");
    fs::create_dir_all(&cfg).unwrap();
    fs::create_dir_all(&state).unwrap();
    let victim = stage.0.join("victim.json");
    fs::write(&victim, "keep-me").unwrap();
    symlink(&victim, state.join("terminal-studio.json")).unwrap();
    assert!(
        apply_terminal_studio_prefs_in(&cfg, &state, &bak, &TerminalStudioPrefs::default(), &[])
            .is_err()
    );
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep-me");
}
