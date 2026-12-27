//! Input validation, Bidi/delimiter/symlink safety, `components.json` preservation, apply/reset
//! round-trip, and shell discovery tests for `terminal_config`.

use std::fs;

use serde_json::Value;

use super::super::*;
use crate::system_ops::create_unique_stage_dir;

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
    use super::super::alacritty_codec::{escape_toml_basic_string, format_f32_clean};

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

#[test]
fn prefs_sanitized_clamps_bounds_rounds_decimals_and_handles_all_non_finite_floats() {
    for bad_float in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let p = TerminalStudioPrefs {
            font_size_pt: bad_float,
            opacity: bad_float,
            ..Default::default()
        }
        .sanitized()
        .unwrap();
        assert_eq!(p.font_size_pt, 11.5);
        assert_eq!(p.opacity, 0.94);
    }

    let low = TerminalStudioPrefs {
        font_family: "  JetBrains Mono  ".into(),
        font_size_pt: 2.0,
        line_offset_y: -50,
        opacity: -0.0,
        padding_x: 0,
        padding_y: 0,
        scrollback_lines: 0,
        visual_bell_ms: 0,
        ..Default::default()
    }
    .sanitized()
    .unwrap();
    assert_eq!(low.font_family, "JetBrains Mono");
    assert_eq!(low.font_size_pt, 8.0);
    assert_eq!(low.line_offset_y, -4);
    assert_eq!(low.opacity, 0.4);
    assert_eq!(low.padding_x, 0);
    assert_eq!(low.padding_y, 0);
    assert_eq!(low.scrollback_lines, 500);
    assert_eq!(low.visual_bell_ms, 0);

    let high = TerminalStudioPrefs {
        font_family: "a".repeat(160),
        font_size_pt: 12.349,
        line_offset_y: 99,
        opacity: 1.5,
        padding_x: 64,
        padding_y: 64,
        scrollback_lines: u32::MAX,
        visual_bell_ms: u16::MAX,
        ..Default::default()
    }
    .sanitized()
    .unwrap();
    assert_eq!(high.font_family.len(), 160);
    assert_eq!(high.font_size_pt, 12.35);
    assert_eq!(high.line_offset_y, 12);
    assert_eq!(high.opacity, 1.0);
    assert_eq!(high.padding_x, 32);
    assert_eq!(high.padding_y, 32);
    assert_eq!(high.scrollback_lines, 100_000);
    assert_eq!(high.visual_bell_ms, 500);

    let too_long = TerminalStudioPrefs {
        font_family: "a".repeat(161),
        ..Default::default()
    };
    assert!(too_long.sanitized().is_err());
}

#[test]
fn non_toml_codecs_reject_backslash_and_foot_rejects_colon_and_comma() {
    let backslash_font = TerminalStudioPrefs {
        font_family: "Hack\\Mono".into(),
        ..Default::default()
    };
    assert!(render_foot_overrides_ini(&backslash_font).is_err());
    assert!(render_kitty_overrides_conf(&backslash_font).is_err());
    assert!(render_ghostty_overrides_conf(&backslash_font).is_err());

    for foot_only_bad in ["Hack,Monospace", "Hack:style=Bold"] {
        let p = TerminalStudioPrefs {
            font_family: foot_only_bad.into(),
            ..Default::default()
        };
        assert!(render_foot_overrides_ini(&p).is_err());
    }
}

#[test]
fn state_ops_recover_corrupt_json_reject_symlinked_main_config_and_filter_shells() {
    use std::os::unix::fs::symlink;
    use crate::system_ops::SystemOpsError;

    let stage = create_unique_stage_dir("term-edge-ops").unwrap();
    let cfg = stage.0.join("config");
    let state = stage.0.join("state");
    let bak = stage.0.join("backups");
    let etc_shells = stage.0.join("shells");
    fs::create_dir_all(cfg.join("alacritty")).unwrap();
    fs::create_dir_all(&state).unwrap();

    // Corrupt, truncated, Bidi-poisoned, and symlinked state files fall back to defaults cleanly.
    fs::write(state.join("terminal-studio.json"), "{\"opacity\": 0.8").unwrap();
    assert_eq!(load_terminal_studio_prefs_in(&state), TerminalStudioPrefs::default());

    let bidi_state = serde_json::to_string(&TerminalStudioPrefs {
        font_family: "Hack\u{202E}".into(),
        ..Default::default()
    })
    .unwrap();
    fs::write(state.join("terminal-studio.json"), bidi_state).unwrap();
    assert_eq!(load_terminal_studio_prefs_in(&state), TerminalStudioPrefs::default());

    // Out-of-range persisted JSON values are clamped on load.
    let raw_extreme = serde_json::json!({
        "follow_niridesk_theme": true,
        "font_family": "Hack",
        "font_size_pt": 2.0,
        "line_offset_y": -99,
        "opacity": 0.05,
        "padding_x": 999,
        "padding_y": 999,
        "dynamic_padding": true,
        "cursor_shape": "beam",
        "cursor_blinking": "on",
        "unfocused_hollow": true,
        "scrollback_lines": 1,
        "copy_on_select": false,
        "visual_bell_ms": 9999,
        "decorations": "none"
    });
    fs::write(state.join("terminal-studio.json"), raw_extreme.to_string()).unwrap();
    let loaded = load_terminal_studio_prefs_in(&state);
    assert_eq!(loaded.font_size_pt, 8.0);
    assert_eq!(loaded.line_offset_y, -4);
    assert_eq!(loaded.opacity, 0.4);
    assert_eq!(loaded.padding_x, 32);
    assert_eq!(loaded.padding_y, 32);
    assert_eq!(loaded.scrollback_lines, 500);
    assert_eq!(loaded.visual_bell_ms, 500);

    // Unmanaged terminal targets persist state with empty `applied_terminals` and reset is a no-op.
    let unmanaged = apply_terminal_studio_prefs_in(
        &cfg,
        &state,
        &bak,
        &TerminalStudioPrefs {
            opacity: f32::NAN,
            font_size_pt: f32::INFINITY,
            ..Default::default()
        },
        &[TerminalKind::WezTerm, TerminalKind::Konsole, TerminalKind::GnomeTerminal],
    )
    .unwrap();
    assert!(unmanaged.applied_terminals.is_empty());
    let saved = load_terminal_studio_prefs_in(&state);
    assert_eq!(saved.opacity, 0.94);
    assert_eq!(saved.font_size_pt, 11.5);
    assert!(reset_terminal_overrides_in(&cfg, &state, &bak, TerminalKind::WezTerm).is_ok());

    // Symlinked `alacritty.toml` is refused with `PermissionDenied` and target remains untouched.
    let victim = stage.0.join("victim.toml");
    fs::write(&victim, "keep-alacritty").unwrap();
    symlink(&victim, cfg.join("alacritty/alacritty.toml")).unwrap();
    let sym_err = apply_terminal_studio_prefs_in(
        &cfg,
        &state,
        &bak,
        &TerminalStudioPrefs::default(),
        &[TerminalKind::Alacritty],
    )
    .unwrap_err();
    assert!(matches!(sym_err, SystemOpsError::PermissionDenied(_)));
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep-alacritty");

    // Corrupt/array `components.json` recovers cleanly; Bidi in `components.json` is sanitized.
    fs::write(state.join("components.json"), "[1, 2, 3]").unwrap();
    set_default_terminal_emulator_in(&state, &bak, TerminalKind::Kitty).unwrap();
    let comp: Value =
        serde_json::from_str(&fs::read_to_string(state.join("components.json")).unwrap()).unwrap();
    assert_eq!(comp["terminal"], "kitty");

    fs::write(
        state.join("components.json"),
        "{\"terminal\": \"footclient.desktop\\u202e\", \"custom\": {\"k\": 1}}",
    )
    .unwrap();
    fs::write(
        &etc_shells,
        "/bin/sh\n/bin/tcsh\n/usr/bin/nu\n/usr/bin/fish\n/usr/bin/fish\n",
    )
    .unwrap();
    fs::write(cfg.join("starship.toml"), "format = \"$all\"\n").unwrap();
    let probed = probe_terminal_studio_state_in(&cfg, &state, &etc_shells);
    assert_eq!(probed.active_default, Some(TerminalKind::Foot));
    assert_eq!(probed.installed_shells, vec!["/usr/bin/nu", "/usr/bin/fish"]);
    assert!(probed.starship_config_exists);
}
