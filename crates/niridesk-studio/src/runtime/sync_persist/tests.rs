//! Focused unit tests for `niridesk_studio::runtime::sync_persist`.
//!
//! - **Owns**: Isolated tests for `write_json_atomic` (nested dir creation, overwrite,
//!   symlink refusal), `ThemePersistSnapshot` mapping, and `read_only_mode` guards.
//! - **Does NOT own**: Concurrent-thread collision test (kept in `runtime/tests.rs`).

use std::cell::RefCell;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, StageUiResidencePolicy, UiGtkRendererPreference,
};
use niridesk_ipc::{DockEdge, RailStyle, UiLocale};
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, UserDesktopState};

use super::atomic_json::write_json_atomic;
use super::theme_sync::ThemePersistSnapshot;
use crate::runtime::init_and_ipc::StudioRuntime;
use crate::runtime::theme_config::ActiveThemeConfig;

fn make_sandbox(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    std::env::temp_dir().join(format!(
        "niridesk-sync-persist-{label}-{}-{nanos}",
        std::process::id()
    ))
}

#[test]
fn write_json_atomic_creates_nested_dirs_and_replaces_existing_file() {
    let sandbox = make_sandbox("nested");
    let target = sandbox.join("a").join("b").join("state.json");

    write_json_atomic(&target, &serde_json::json!({ "step": 1 })).expect("initial write ok");
    write_json_atomic(&target, &serde_json::json!({ "step": 2 })).expect("overwrite ok");

    let raw = fs::read_to_string(&target).expect("read state.json");
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("parse json");
    assert_eq!(parsed["step"], serde_json::json!(2));

    let parent = target.parent().expect("parent exists");
    let leftovers: Vec<_> = fs::read_dir(parent)
        .expect("read parent")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
    let _ = fs::remove_dir_all(&sandbox);
}

#[cfg(unix)]
#[test]
fn write_json_atomic_refuses_to_overwrite_symlink_target() {
    let sandbox = make_sandbox("symlink");
    fs::create_dir_all(&sandbox).expect("create sandbox");
    let victim = sandbox.join("victim.json");
    fs::write(&victim, "{\"safe\":true}\n").expect("write victim");
    let link = sandbox.join("redirect.json");
    std::os::unix::fs::symlink(&victim, &link).expect("create symlink");

    let err = write_json_atomic(&link, &serde_json::json!({ "safe": false }))
        .expect_err("symlink overwrite must fail");
    assert_eq!(err.kind(), ErrorKind::PermissionDenied);
    assert_eq!(
        fs::read_to_string(&victim).expect("read victim"),
        "{\"safe\":true}\n"
    );
    let _ = fs::remove_dir_all(&sandbox);
}

#[test]
fn theme_persist_snapshot_transfers_fields_and_preserves_empty_dynamic_seeds() {
    let user_state = UserDesktopState::default();
    let lang_file = LanguageConfigFile::default();
    let app_file = AppearanceConfigFile {
        color_mode: "light".into(),
        eye_care: EyeCareMode::NightWarm.as_str().into(),
        corner_profile: Some(CornerProfile::ArchitecturalCrisp.as_str().into()),
        reduced_motion: true,
        opacity: 0.84,
        custom_opacity: Some(true),
        font_scale: 1.15,
        rail_edge: DockEdge::Right,
        rail_style: RailStyle::default(),
        rail_show_telemetry: false,
        dynamic_palette_active: true,
        wallpaper_seed: Some("#39c5bb".into()),
        dynamic_variant: Some("tonal_spot".into()),
        dynamic_seeds: Vec::new(),
        optical_frost_ring: Some(true),
        hue_nudge_deg: Some(12.0),
        chroma_scale: Some(1.1),
        ..AppearanceConfigFile::default()
    };

    let cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.25);
    let mut dst = AppearanceConfigFile {
        dynamic_seeds: vec!["#112233".into(), "#445566".into()],
        ..AppearanceConfigFile::default()
    };
    ThemePersistSnapshot::from_config(&cfg).apply_to(&mut dst);

    assert_eq!(dst.color_mode, "light");
    assert_eq!(dst.eye_care, EyeCareMode::NightWarm.as_str());
    assert_eq!(
        dst.corner_profile.as_deref(),
        Some(CornerProfile::ArchitecturalCrisp.as_str())
    );
    assert!(dst.reduced_motion);
    assert_eq!(dst.rail_edge, DockEdge::Right);
    assert!(!dst.rail_show_telemetry);
    assert_eq!(dst.custom_opacity, Some(true));
    assert!((dst.opacity - 0.84).abs() < 0.001);
    assert!((dst.font_scale - 1.15).abs() < 0.001);
    assert!(dst.dynamic_palette_active);
    assert!(dst.wallpaper_colors);
    assert_eq!(dst.wallpaper_seed.as_deref(), Some("#39c5bb"));
    assert_eq!(dst.dynamic_variant.as_deref(), Some("tonal_spot"));
    // Empty incoming seeds must leave existing seeds intact.
    assert_eq!(dst.dynamic_seeds, vec!["#112233", "#445566"]);
    assert_eq!(dst.optical_frost_ring, Some(true));
    assert_eq!(dst.hue_nudge_deg, Some(12.0));
    assert_eq!(dst.chroma_scale, Some(1.1));

    // Non-empty incoming seeds overwrite existing seeds and dark mode maps to "dark".
    let mut dark_cfg = cfg;
    dark_cfg.mode = ColorMode::Dark;
    dark_cfg.dynamic_seeds = vec!["#abcdef".into()];
    dark_cfg.opacity_override = None;
    dark_cfg.recompute();
    ThemePersistSnapshot::from_config(&dark_cfg).apply_to(&mut dst);
    assert_eq!(dst.color_mode, "dark");
    assert_eq!(dst.custom_opacity, Some(false));
    assert!(!dst.dynamic_seeds.is_empty());
    assert_eq!(dst.dynamic_seeds, vec!["#abcdef"]);
}

#[test]
fn read_only_mode_skips_timezone_change_with_localized_message_and_noops_writes() {
    let (rt, _) = StudioRuntime::initialize_fast(true);
    let cfg = rt.theme_state.borrow().clone();

    // All fire-and-forget persistence entry points must be instant no-ops in preview mode.
    rt.persist_and_broadcast_theme(&cfg);
    rt.persist_and_broadcast_dock_edge(&cfg);
    rt.persist_and_broadcast_rail_style(&cfg);
    rt.persist_stage_policy_and_reload(
        StageUiResidencePolicy::default(),
        UiGtkRendererPreference::default(),
    );
    rt.persist_and_broadcast_locale(&cfg);
    rt.persist_and_broadcast_clock_timezone(true, None);

    for (locale, needle) in [
        (UiLocale::ZhCn, "预览模式"),
        (UiLocale::EnUs, "Preview mode"),
    ] {
        rt.theme_state.borrow_mut().locale = locale;
        let result: Rc<RefCell<Option<Result<String, String>>>> = Rc::new(RefCell::new(None));
        let slot = Rc::clone(&result);
        rt.apply_system_timezone_async("UTC".into(), true, None, move |res| {
            *slot.borrow_mut() = Some(res);
        });
        let err = result
            .borrow_mut()
            .take()
            .expect("callback invoked synchronously")
            .expect_err("preview mode returns Err");
        assert!(err.contains(needle), "unexpected message: {err}");
    }
}
