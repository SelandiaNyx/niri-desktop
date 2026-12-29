//! Unit and integration tests for `health_audit` (7-layer audit purity, guard preservation
//! during factory reset, `.pacnew`/`.pacsave`/KDL/session-env checks, and THP parser).

use std::env;
use std::fs;

use super::super::current_unix_ms;
use super::gpu_vaapi::evaluate_gpu_vaapi_layer;
use super::types_and_guards::{
    join_niri_guard_validations, parse_transparent_hugepage_mode, validate_kdl_structural_syntax,
};
use super::*;
use crate::hardware::GpuDeviceInfo;
use std::path::PathBuf;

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

    // An unmarked hand-written layout is protected, not normalized. A valid
    // selected preference can still be reset independently.
    fs::write(state_dir.join("power.json"), r#"{"lock_minutes":33}"#).unwrap();
    let review = FactoryReview::inspect_in(
        niri_dir.join("config.kdl"), state_dir.clone(), FactoryAction::Reset, FactoryScope::ALL.to_vec(),
    ).await.unwrap();
    assert!(review.items().iter().any(|i| i.scope == FactoryScope::Layout && i.status == FactoryStatus::Protected));
    assert_eq!(review.apply(Default::default()).await.unwrap(), [FactoryScope::Power]);
    assert_eq!(fs::read_to_string(niri_dir.join("conf/desktop-settings.kdl")).unwrap(), "layout {\n    gaps 28\n}\n");
    assert_eq!(fs::read_to_string(state_dir.join("power.json")).unwrap(), r#"{"lock_minutes":10}"#);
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

fn mock_gpu(vendor_id: &str, driver: &str, model: &str, has_render: bool) -> GpuDeviceInfo {
    GpuDeviceInfo {
        card_name: "card0".into(),
        sysfs_card_path: PathBuf::from("/sys/class/drm/card0"),
        sysfs_device_path: PathBuf::from("/sys/class/drm/card0/device"),
        render_node: has_render.then(|| PathBuf::from("/dev/dri/renderD128")),
        pci_bdf: "0000:01:00.0".into(),
        vendor_id: vendor_id.into(),
        device_id: "0001".into(),
        driver: driver.into(),
        model_name: model.into(),
        has_connected_display: true,
    }
}

#[test]
fn evaluate_gpu_vaapi_layer_covers_intel_amd_nvidia_nouveau_virtio_and_empty() {
    let assert_en_pure = |en: &str, hint_en: &str| {
        for s in [en, hint_en] {
            assert!(
                !s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
                "English GPU audit string must contain 0 CJK chars: {s}"
            );
        }
    };

    // Empty GPUs -> Warn with hint
    let (sev, _zh, en, hzh, hen) = evaluate_gpu_vaapi_layer(&[], &[], false, false);
    assert_eq!(sev, AuditSeverity::Warn);
    assert!(en.contains("No DRM GPU"));
    assert!(!hzh.is_empty() && !hen.is_empty());
    assert_en_pure(&en, &hen);

    // Intel xe without iHD -> Warn with exact legacy token preserved
    let intel_xe = [mock_gpu("8086", "xe", "Intel Arc GPU", true)];
    let (sev, _zh, en, hzh, hen) = evaluate_gpu_vaapi_layer(&intel_xe, &[], false, false);
    assert_eq!(sev, AuditSeverity::Warn);
    assert!(en.contains("VA-API iHD: missing"));
    assert!(en.contains("PSR guard: default"));
    assert!(!hzh.is_empty() && hen.contains("intel-media-driver"));
    assert_en_pure(&en, &hen);

    // Intel xe with iHD + PSR guard -> Ok
    let ihd = vec!["iHD_drv_video.so".to_string()];
    let (sev, _zh, en, _hzh, hen) = evaluate_gpu_vaapi_layer(&intel_xe, &ihd, false, true);
    assert_eq!(sev, AuditSeverity::Ok);
    assert!(en.contains("VA-API iHD: ready"));
    assert!(en.contains("PSR guard: active"));
    assert_en_pure(&en, &hen);

    // Intel i915 with legacy i965 driver -> Ok
    let intel_i915 = [mock_gpu("8086", "i915", "Intel HD Graphics", true)];
    let i965 = vec!["i965_drv_video.so".to_string()];
    let (sev, _zh, en, _hzh, hen) = evaluate_gpu_vaapi_layer(&intel_i915, &i965, false, false);
    assert_eq!(sev, AuditSeverity::Ok);
    assert!(en.contains("VA-API i965: ready"));
    assert_en_pure(&en, &hen);

    // AMD amdgpu missing radeonsi -> Warn; with radeonsi -> Ok
    let amd = [mock_gpu("1002", "amdgpu", "AMD Radeon RX", true)];
    let (sev, _zh, en, hzh, hen) = evaluate_gpu_vaapi_layer(&amd, &[], false, false);
    assert_eq!(sev, AuditSeverity::Warn);
    assert!(en.contains("VA-API Mesa: missing"));
    assert!(!hzh.is_empty() && hen.contains("mesa"));
    assert_en_pure(&en, &hen);

    let radeonsi = vec!["radeonsi_drv_video.so".to_string()];
    let (sev, _zh, en, _hzh, hen) = evaluate_gpu_vaapi_layer(&amd, &radeonsi, false, false);
    assert_eq!(sev, AuditSeverity::Ok);
    assert!(en.contains("VA-API Mesa: ready"));
    assert_en_pure(&en, &hen);

    // NVIDIA proprietary: missing -> Warn; NVDEC only -> Ok; nvidia_drv_video -> Ok
    let nv = [mock_gpu("10de", "nvidia", "NVIDIA GeForce", true)];
    let (sev, _zh, en, hzh, hen) = evaluate_gpu_vaapi_layer(&nv, &[], false, false);
    assert_eq!(sev, AuditSeverity::Warn);
    assert!(en.contains("hardware decode: missing"));
    assert!(!hzh.is_empty() && hen.contains("nvidia-utils"));
    assert_en_pure(&en, &hen);

    let (sev, _zh, en, _hzh, hen) = evaluate_gpu_vaapi_layer(&nv, &[], true, false);
    assert_eq!(sev, AuditSeverity::Ok);
    assert!(en.contains("NVDEC: ready"));
    assert_en_pure(&en, &hen);

    let nv_va = vec!["nvidia_drv_video.so".to_string()];
    let (sev, _zh, en, _hzh, hen) = evaluate_gpu_vaapi_layer(&nv, &nv_va, false, false);
    assert_eq!(sev, AuditSeverity::Ok);
    assert!(en.contains("VA-API: ready"));
    assert_en_pure(&en, &hen);

    // Nouveau & VirtIO with render nodes -> Ok (no spurious warnings if VA-API is absent)
    let nouveau = [mock_gpu("10de", "nouveau", "Nouveau GPU", true)];
    let (sev, _zh, en, _hzh, hen) = evaluate_gpu_vaapi_layer(
        &nouveau,
        &["nouveau_drv_video.so".to_string()],
        false,
        false,
    );
    assert_eq!(sev, AuditSeverity::Ok);
    assert!(en.contains("VA-API nouveau: ready"));
    assert_en_pure(&en, &hen);

    let virtio = [mock_gpu("1af4", "virtio-pci", "VirtIO GPU", true)];
    let (sev, _zh, en, _hzh, hen) = evaluate_gpu_vaapi_layer(
        &virtio,
        &["virtio_gpu_drv_video.so".to_string()],
        false,
        false,
    );
    assert_eq!(sev, AuditSeverity::Ok);
    assert!(en.contains("VA-API VirtIO: ready"));
    assert_en_pure(&en, &hen);

    // Missing render node must always Warn even when VA-API driver exists
    let amd_no_rn = [mock_gpu("1002", "amdgpu", "AMD No Render", false)];
    let (sev, _zh, en, hzh, hen) = evaluate_gpu_vaapi_layer(&amd_no_rn, &radeonsi, false, false);
    assert_eq!(sev, AuditSeverity::Warn);
    assert!(en.contains("render node: missing"));
    assert!(!hzh.is_empty() && !hen.is_empty());
    assert_en_pure(&en, &hen);
}

#[tokio::test]
async fn join_niri_guard_validations_validates_four_plus_targets_without_dropping() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-join-guards-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    let labels: [&'static str; 5] = [
        "custom-window-rules.kdl",
        "custom-binds.kdl",
        "render-guard.kdl",
        "workspaces.kdl",
        "extra-guard.kdl",
    ];
    let mut targets = Vec::with_capacity(labels.len());
    for (idx, label) in labels.iter().enumerate() {
        let path = tmp.join(label);
        if idx == 3 {
            // Put a workspace block at index 3 (formerly silently dropped by futures_or_join_3!).
            fs::write(&path, "workspace \"dev\"\n").unwrap();
        } else {
            fs::write(&path, format!("// guard {idx}\n")).unwrap();
        }
        targets.push((*label, path));
    }

    let results = join_niri_guard_validations(targets).await;
    assert_eq!(
        results.len(),
        5,
        "all 5 guard validations must be returned (never truncated at 3)"
    );
    let returned_labels: Vec<&str> = results.iter().map(|(l, _)| *l).collect();
    assert_eq!(returned_labels, labels);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn evaluate_gpu_vaapi_layer_prefers_render_node_in_hybrid_gpu_and_omits_psr_on_i915() {
    let gpus = [
        mock_gpu("8086", "i915", "Headless Intel Stub", false),
        mock_gpu("1002", "amdgpu", "AMD Radeon RX Active", true),
    ];
    let radeonsi = vec!["radeonsi_drv_video.so".to_string()];
    let (sev, zh, en, _hzh, hen) = evaluate_gpu_vaapi_layer(&gpus, &radeonsi, false, false);
    assert_eq!(sev, AuditSeverity::Ok);
    assert!(en.contains("AMD Radeon RX Active"));
    assert!(en.contains("VA-API Mesa: ready"));
    assert!(en.contains(", 2 GPUs"));
    assert!(zh.contains("，共 2 张显卡"));
    assert!(!en.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)));
    assert!(!hen.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)));

    let intel_i915 = [mock_gpu("8086", "i915", "Intel HD Graphics", true)];
    let i965 = vec!["i965_drv_video.so".to_string()];
    let (_sev, zh_i915, en_i915, _, _) = evaluate_gpu_vaapi_layer(&intel_i915, &i965, false, true);
    assert!(en_i915.contains("VA-API i965: ready"));
    assert!(!en_i915.contains("PSR guard"));
    assert!(!zh_i915.contains("PSR"));

    let intel_xe = [mock_gpu("8086", "xe", "Intel Arc GPU", true)];
    let ihd = vec!["iHD_drv_video.so".to_string()];
    let (_sev, zh_xe, en_xe, _, _) = evaluate_gpu_vaapi_layer(&intel_xe, &ihd, false, true);
    assert!(en_xe.contains("PSR guard: active"));
    assert!(zh_xe.contains("PSR 防闪烁：已启用"));
}
