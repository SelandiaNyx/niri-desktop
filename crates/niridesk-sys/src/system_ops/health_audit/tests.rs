//! Unit and integration tests for `health_audit` (7-layer audit purity, guard preservation
//! during factory reset, `.pacnew`/`.pacsave`/KDL/session-env checks, and THP parser).

use std::env;
use std::fs;

use super::super::current_unix_ms;
use super::types_and_guards::{parse_transparent_hugepage_mode, validate_kdl_structural_syntax};
use super::*;

#[tokio::test]
async fn seven_layer_health_audit_and_factory_defaults_preserve_guards() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-audit-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let niri_dir = tmp.join("niri");
    let state_dir = tmp.join("state");
    fs::create_dir_all(niri_dir.join("conf")).unwrap();
    fs::create_dir_all(&state_dir).unwrap();

    fs::write(
        niri_dir.join("config.kdl"),
        "include \"conf/00-environment.kdl\"\ninclude \"conf/display-settings.kdl\"\ninclude \"conf/desktop-settings.kdl\"\ninclude \"conf/render-guard.kdl\"\ninclude \"conf/custom-binds.kdl\"\ninclude \"conf/custom-window-rules.kdl\"\ninclude \"conf/local.kdl\"\ninclude \"monitor.kdl\"\n",
    )
    .unwrap();
    let env_guard = "environment {\n    LIBVA_DRIVER_NAME \"iHD\"\n}\n";
    let display_guard = "output \"DP-6\" {\n    mode \"3840x2160@160.000\"\n    scale 1.25\n}\n";
    let render_guard = "// GPU render guard\n";
    let custom_binds_guard = "binds {\n    Mod+Shift+Return { spawn \"alacritty\"; }\n}\n";
    let custom_rules_guard = "// BEGIN NIRIDESK CUSTOM WINDOW RULES\nwindow-rule {\n    match app-id=\"^firefox$\"\n    opacity 0.95\n}\n// END NIRIDESK CUSTOM WINDOW RULES\n";
    let local_guard = "// Machine-local user overrides\n";
    let monitor_guard = "output \"eDP-1\" {\n    scale 1.0\n}\n";
    fs::write(niri_dir.join("conf/00-environment.kdl"), env_guard).unwrap();
    fs::write(niri_dir.join("conf/display-settings.kdl"), display_guard).unwrap();
    fs::write(niri_dir.join("conf/render-guard.kdl"), render_guard).unwrap();
    fs::write(niri_dir.join("conf/custom-binds.kdl"), custom_binds_guard).unwrap();
    fs::write(niri_dir.join("conf/custom-window-rules.kdl"), custom_rules_guard).unwrap();
    fs::write(niri_dir.join("conf/local.kdl"), local_guard).unwrap();
    fs::write(niri_dir.join("monitor.kdl"), monitor_guard).unwrap();
    fs::write(
        niri_dir.join("conf/desktop-settings.kdl"),
        "layout {\n    gaps 28\n}\n",
    )
    .unwrap();

    // 7-Layer Health Audit runs read-only and returns all 7 layers
    let audit = run_seven_layer_health_audit(&niri_dir).await;
    assert_eq!(audit.items.len(), 7);
    for (idx, item) in audit.items.iter().enumerate() {
        assert_eq!(item.layer_index, (idx as u8) + 1);
        // Verify pure English fields contain 0 CJK characters!
        for en in [&item.layer_en, &item.title_en, &item.detail_en, &item.hint_en] {
            assert!(
                !en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                "English audit text must contain 0 CJK chars: {en}"
            );
        }
    }

    // Transactional Factory Defaults resets desktop-settings.kdl while preserving monitor, display, env, render-guard, custom-binds, custom-window-rules & local guards!
    let outcome = restore_factory_defaults_transactional(&niri_dir, &state_dir)
        .await
        .expect("restore factory defaults");
    assert!(outcome.snapshot_dir.join("manifest.json").is_file());
    for rel in [
        "conf/render-guard.kdl",
        "conf/custom-binds.kdl",
        "conf/custom-window-rules.kdl",
        "conf/local.kdl",
        "monitor.kdl",
    ] {
        assert!(
            outcome.preserved_guards.contains(&niri_dir.join(rel)),
            "missing preserved guard {rel}"
        );
    }
    assert_eq!(
        fs::read_to_string(niri_dir.join("conf/display-settings.kdl")).unwrap(),
        display_guard,
        "monitor output guard must be 100% preserved"
    );
    assert_eq!(
        fs::read_to_string(niri_dir.join("conf/00-environment.kdl")).unwrap(),
        env_guard,
        "hardware render environment guard must be 100% preserved"
    );
    assert_eq!(
        fs::read_to_string(niri_dir.join("conf/render-guard.kdl")).unwrap(),
        render_guard,
        "GPU render guard must be 100% preserved"
    );
    assert_eq!(
        fs::read_to_string(niri_dir.join("conf/custom-binds.kdl")).unwrap(),
        custom_binds_guard,
        "Studio custom keybinds must be 100% preserved"
    );
    assert_eq!(
        fs::read_to_string(niri_dir.join("conf/custom-window-rules.kdl")).unwrap(),
        custom_rules_guard,
        "Studio custom window rules must be 100% preserved"
    );
    assert_eq!(
        fs::read_to_string(niri_dir.join("conf/local.kdl")).unwrap(),
        local_guard,
        "machine-local overrides must be 100% preserved"
    );
    assert_eq!(
        fs::read_to_string(niri_dir.join("monitor.kdl")).unwrap(),
        monitor_guard,
        "fallback monitor.kdl must be 100% preserved"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn deep_audit_checks_pacnew_window_rules_and_session_env_dropins() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-deep-audit-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&tmp);
    let niri_dir = tmp.join("niri");
    let xdg_dir = tmp.join("xdg");
    let etc_dir = tmp.join("etc");
    let outside = tmp.join("outside");
    fs::create_dir_all(niri_dir.join("conf")).unwrap();
    fs::create_dir_all(xdg_dir.join("environment.d")).unwrap();
    fs::create_dir_all(&etc_dir).unwrap();
    fs::create_dir_all(&outside).unwrap();

    fs::write(
        niri_dir.join("config.kdl"),
        "include \"conf/render-guard.kdl\"\ninclude \"conf/custom-binds.kdl\"\ninclude \"conf/custom-window-rules.kdl\"\n",
    )
    .unwrap();
    fs::write(
        niri_dir.join("conf/render-guard.kdl"),
        "window-rule {\n    match app-id=r#\"^cs2$\"#\n    variable-refresh-rate false\n}\n",
    )
    .unwrap();
    fs::write(
        niri_dir.join("conf/custom-binds.kdl"),
        "binds {\n    Mod+Shift+Return { spawn \"alacritty\"; }\n}\n",
    )
    .unwrap();
    fs::write(
        niri_dir.join("conf/custom-window-rules.kdl"),
        "// BEGIN NIRIDESK CUSTOM WINDOW RULES\nwindow-rule {\n    match app-id=\"^firefox$\"\n    opacity 0.95\n}\n// END NIRIDESK CUSTOM WINDOW RULES\n",
    )
    .unwrap();
    fs::write(
        niri_dir.join("conf/workspaces.kdl"),
        "// BEGIN NIRIDESK NAMED WORKSPACES\nworkspace \"code\"\n// END NIRIDESK NAMED WORKSPACES\n",
    )
    .unwrap();

    // 1. Clean baseline: 0 .pacnew/.pacsave, valid KDL guards, absent proxy/user-env drop-ins
    let clean = run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
    assert_eq!(clean.items.len(), 7);
    let l6_clean = &clean.items[5];
    assert_eq!(l6_clean.layer_index, 6);
    assert!(l6_clean.detail_en.contains("pending .pacnew/.pacsave: 0"));
    assert!(!l6_clean.hint_en.contains(".pacnew"));
    let l7_clean = &clean.items[6];
    assert_eq!(l7_clean.layer_index, 7);
    assert!(l7_clean.detail_en.contains("Niri guards: ok"));
    assert!(l7_clean.detail_en.contains("Session env: not configured"));

    // 2. Pending .pacnew + .pacsave triggers Layer 6 Warn + Studio guidance; valid 60/61 env drop-ins pass Layer 7
    fs::write(etc_dir.join("pacman.conf"), "[options]\n").unwrap();
    fs::write(etc_dir.join("pacman.conf.pacnew"), "[options]\nColor\n").unwrap();
    fs::write(etc_dir.join("old.conf.pacsave"), "x=1\n").unwrap();
    fs::write(
        xdg_dir.join("environment.d/60-niridesk-proxy.conf"),
        "HTTP_PROXY=http://127.0.0.1:7890\nNO_PROXY=localhost,127.0.0.1,::1\n",
    )
    .unwrap();
    fs::write(
        xdg_dir.join("environment.d/61-niridesk-user-env.conf"),
        "EDITOR=nvim\nQT_QPA_PLATFORM=\"wayland;xcb\"\n",
    )
    .unwrap();

    let with_pac = run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
    let l6_pac = &with_pac.items[5];
    assert_eq!(l6_pac.severity, AuditSeverity::Warn);
    assert!(l6_pac.detail_en.contains("pending .pacnew/.pacsave: 2"));
    assert!(l6_pac.hint_en.contains("Configs & Audit"));
    assert!(l6_pac.hint_zh.contains("配置与诊断"));
    let l7_env_ok = &with_pac.items[6];
    assert!(l7_env_ok.detail_en.contains("Niri guards: ok"));
    assert!(
        l7_env_ok
            .detail_en
            .contains("Session env: ok (60-niridesk-proxy.conf, 61-niridesk-user-env.conf)")
    );

    // 3. Missing custom-window-rules.kdl is reported cleanly
    fs::remove_file(niri_dir.join("conf/custom-window-rules.kdl")).unwrap();
    let missing_rules =
        run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
    let l7_missing = &missing_rules.items[6];
    assert_ne!(l7_missing.severity, AuditSeverity::Ok);
    assert!(
        l7_missing
            .detail_en
            .contains("Niri guards: missing (custom-window-rules.kdl)")
    );

    // 4. Malformed custom-window-rules.kdl, invalid proxy URL, and symlinked user-env drop-in -> Error
    fs::write(
        niri_dir.join("conf/custom-window-rules.kdl"),
        "window-rule {\n    opacity 0.5\n",
    )
    .unwrap();
    fs::write(
        xdg_dir.join("environment.d/60-niridesk-proxy.conf"),
        "HTTP_PROXY=not-a-valid-proxy\n",
    )
    .unwrap();
    fs::remove_file(xdg_dir.join("environment.d/61-niridesk-user-env.conf")).unwrap();
    fs::write(outside.join("env.conf"), "FOO=bar\n").unwrap();
    std::os::unix::fs::symlink(
        outside.join("env.conf"),
        xdg_dir.join("environment.d/61-niridesk-user-env.conf"),
    )
    .unwrap();

    let broken = run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
    let l7_broken = &broken.items[6];
    assert_eq!(l7_broken.severity, AuditSeverity::Error);
    assert!(l7_broken.detail_en.contains("custom-window-rules.kdl"));
    assert!(l7_broken.detail_en.contains("60-niridesk-proxy.conf"));
    assert!(l7_broken.detail_en.contains("61-niridesk-user-env.conf"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn kdl_structural_validator_handles_raw_strings_nested_comments_and_unclosed_braces() {
    assert!(
        validate_kdl_structural_syntax(
            "/* outer /* inner */ outer */ window-rule {\n    match app-id=r#\"^(a|b){1}$\"#\n}\n"
        )
        .is_ok()
    );
    assert!(validate_kdl_structural_syntax("window-rule {\n    opacity 0.5\n").is_err());
    assert!(validate_kdl_structural_syntax("window-rule }\n").is_err());
    assert!(validate_kdl_structural_syntax("match app-id=r#\"unclosed\n").is_err());
}

#[test]
fn transparent_hugepage_mode_parser_handles_all_kernel_states() {
    assert_eq!(
        parse_transparent_hugepage_mode("[always] madvise never\n"),
        "always"
    );
    assert_eq!(
        parse_transparent_hugepage_mode("always [madvise] never\n"),
        "madvise"
    );
    assert_eq!(
        parse_transparent_hugepage_mode("always madvise [never]\n"),
        "never"
    );
    assert_eq!(parse_transparent_hugepage_mode(""), "unavailable");
    assert_eq!(parse_transparent_hugepage_mode("unexpected"), "unavailable");
}
