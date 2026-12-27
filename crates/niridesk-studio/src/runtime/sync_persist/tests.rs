//! Focused unit tests for `niridesk_studio::runtime::sync_persist`.
//!
//! - **Owns**: Isolated pure-Rust tests for `write_json_atomic` (nested dir creation, overwrite,
//!   overwrite storm, UTF-8/Bidi/control/whitespace JSON round-trip, directory/missing-parent/
//!   serialization errors, symlink & dangling-symlink refusal), `ThemePersistSnapshot` field
//!   mapping across enum matrices, and `read_only_mode` guards + single-language copy audit.
//! - **Does NOT own**: Concurrent-thread collision test (kept in `runtime/tests.rs`).

use std::cell::RefCell;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_design::{
    ColorMode, CornerProfile, EyeCareMode, StageUiResidencePolicy, UiGtkRendererPreference,
    validate_single_language_copy,
};
use niridesk_ipc::{DaemonRequest, DockEdge, RailStyle, UiLocale};
use niridesk_sys::{AppearanceConfigFile, LanguageConfigFile, UserDesktopState};

use super::atomic_json::write_json_atomic;
use super::locale_timezone::{build_clock_timezone_request, normalize_clock_timezone};
use super::theme_sync::ThemePersistSnapshot;
use crate::runtime::init_and_ipc::StudioRuntime;
use crate::runtime::theme_config::ActiveThemeConfig;

type AsyncTzResult = Rc<RefCell<Option<Result<String, String>>>>;
type ErrKind = ErrorKind;

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

const UNICODE_25_WHITESPACE: [char; 25] = [
    '\u{0009}', '\u{000A}', '\u{000B}', '\u{000C}', '\u{000D}', '\u{0020}', '\u{0085}',
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
    '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}',
    '\u{2029}', '\u{202F}', '\u{205F}', '\u{3000}',
];

/// Exact canonical set of 18 non-control, non-ASCII Unicode whitespace characters.
const NON_CONTROL_NON_ASCII_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// Exact set of 65 control characters: C0 (`0x00..=0x1F`), DEL (`0x7F`), and C1 (`0x80..=0x9F`).
const fn all_65_control_chars() -> [char; 65] {
    let mut out = ['\0'; 65];
    let mut idx = 0_usize;
    let mut code = 0_u32;
    while code <= 0x1F {
        out[idx] = match char::from_u32(code) {
            Some(c) => c,
            None => unreachable!(),
        };
        idx += 1;
        code += 1;
    }
    out[idx] = '\u{007F}';
    idx += 1;
    code = 0x80;
    while code <= 0x9F {
        out[idx] = match char::from_u32(code) {
            Some(c) => c,
            None => unreachable!(),
        };
        idx += 1;
        code += 1;
    }
    out
}

const _: () = {
    assert!(std::mem::size_of::<ThemePersistSnapshot>() > 0);
    assert!(DockEdge::ALL.len() == 4);
    assert!(RailStyle::ALL.len() == 2);
    assert!(EyeCareMode::ALL.len() == 3);
    assert!(CANONICAL_17_BIDI.len() == 17);
    assert!(UNICODE_25_WHITESPACE.len() == 25);
    assert!(NON_CONTROL_NON_ASCII_WS_18.len() == 18);
    assert!(all_65_control_chars().len() == 65);
};

static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temp directory removed automatically on drop (including assertion panics).
struct SandboxDir(PathBuf);

impl SandboxDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-sync-persist-{label}-{}-{nanos}-{seq}",
            std::process::id()
        ));
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SandboxDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_no_tmp_leftovers(parent: &Path) {
    let leftovers: Vec<_> = fs::read_dir(parent)
        .expect("read parent")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
}

struct FailingSerialize;

impl serde::Serialize for FailingSerialize {
    fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("intentional serialize failure"))
    }
}

#[test]
fn write_json_atomic_creates_nested_dirs_and_replaces_existing_file() {
    let sandbox = SandboxDir::new("nested");
    let target = sandbox.path().join("a").join("b").join("state.json");

    write_json_atomic(&target, &serde_json::json!({ "step": 1 })).expect("initial write ok");
    for step in 2..=8 {
        write_json_atomic(&target, &serde_json::json!({ "step": step })).expect("overwrite ok");
    }

    let raw = fs::read_to_string(&target).expect("read state.json");
    assert!(raw.contains('\n'), "expected pretty-printed JSON");
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("parse json");
    assert_eq!(parsed["step"], serde_json::json!(8));
    assert_no_tmp_leftovers(target.parent().expect("parent exists"));
}

#[test]
fn write_json_atomic_roundtrips_utf8_bidi_controls_and_unicode_whitespace() {
    let sandbox = SandboxDir::new("utf8");
    let target = sandbox.path().join("unicode.json");

    let mut payload = String::from("你好🦀é\u{FFFD}");
    payload.extend(CANONICAL_17_BIDI);
    payload.extend(UNICODE_25_WHITESPACE);
    payload.extend(NON_CONTROL_NON_ASCII_WS_18);
    payload.extend(all_65_control_chars());

    for ch in CANONICAL_17_BIDI {
        assert!(!ch.is_whitespace());
    }
    for ch in all_65_control_chars() {
        assert!(ch.is_control());
        assert!(!CANONICAL_17_BIDI.contains(&ch));
    }
    for ch in NON_CONTROL_NON_ASCII_WS_18 {
        assert!(ch.is_whitespace() && !ch.is_control() && !ch.is_ascii());
    }

    let mut map = serde_json::Map::new();
    map.insert(payload.clone(), serde_json::json!(payload));
    write_json_atomic(&target, &serde_json::Value::Object(map)).expect("write utf8 json");
    let raw = fs::read_to_string(&target).expect("read utf8 json");
    let parsed: serde_json::Value = serde_json::from_str(&raw).expect("parse utf8 json");
    assert_eq!(parsed[&payload].as_str(), Some(payload.as_str()));
    assert_no_tmp_leftovers(sandbox.path());
}

#[test]
fn write_json_atomic_handles_shrink_overwrite_quoted_unicode_dirs_and_file_parent() {
    let sandbox = SandboxDir::new("edges");
    let target = sandbox
        .path()
        .join("dir with 'quotes' & spaces")
        .join("你好")
        .join("state.json");

    // Large payload replaced by a much smaller one must leave zero trailing bytes.
    write_json_atomic(&target, &serde_json::json!({ "blob": "x".repeat(4096) }))
        .expect("large write");
    write_json_atomic(&target, &serde_json::json!({ "ok": 1 })).expect("small overwrite");
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&target).expect("read small")).expect("parse");
    assert_eq!(parsed, serde_json::json!({ "ok": 1 }));
    assert_no_tmp_leftovers(target.parent().expect("parent exists"));

    // Relative dot paths have no valid parent directory.
    assert_eq!(
        write_json_atomic(Path::new("."), &serde_json::json!({ "a": 1 }))
            .expect_err("dot path")
            .kind(),
        ErrKind::InvalidInput
    );
    assert_eq!(
        write_json_atomic(Path::new(".."), &serde_json::json!({ "a": 1 }))
            .expect_err("dotdot path")
            .kind(),
        ErrKind::InvalidInput
    );

    // Existing regular file used as parent directory must fail without clobbering it.
    let file_as_parent = sandbox.path().join("not-a-dir");
    fs::create_dir_all(sandbox.path()).expect("create sandbox");
    fs::write(&file_as_parent, "intact").expect("seed file");
    let child_target = file_as_parent.join("state.json");
    assert!(write_json_atomic(&child_target, &serde_json::json!({ "a": 1 })).is_err());
    assert_eq!(fs::read_to_string(&file_as_parent).expect("read file"), "intact");

    // NOTE: In `sync_persist/atomic_json.rs`, temp files are created via `OpenOptions::create_new`
    // without explicit `0o600` mode (inheriting process umask) and parent dir is not fsynced after
    // `rename`. Consider aligning mode with `niridesk_sys::fs_safe` for strict hardening.
}

#[cfg(unix)]
#[test]
fn write_json_atomic_handles_non_utf8_filename_via_fallback_tmp_name() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let sandbox = SandboxDir::new("nonutf8");
    let fname = OsString::from_vec(b"state-\xff.json".to_vec());
    let target = sandbox.path().join(fname);
    write_json_atomic(&target, &serde_json::json!({ "ok": true })).expect("non-utf8 write ok");
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&target).expect("read")).expect("parse");
    assert_eq!(parsed["ok"], serde_json::json!(true));
    assert_no_tmp_leftovers(sandbox.path());
}

#[test]
fn write_json_atomic_rejects_missing_parent_directory_target_and_serialize_error() {
    let empty_err = write_json_atomic(Path::new(""), &serde_json::json!({ "a": 1 }))
        .expect_err("empty path has no parent");
    assert_eq!(empty_err.kind(), ErrKind::InvalidInput);

    let root_err = write_json_atomic(Path::new("/"), &serde_json::json!({ "a": 1 }))
        .expect_err("root path has no parent");
    assert_eq!(root_err.kind(), ErrKind::InvalidInput);

    let sandbox = SandboxDir::new("errors");
    let dir_target = sandbox.path().join("existing-dir");
    fs::create_dir_all(&dir_target).expect("create dir target");
    let dir_err = write_json_atomic(&dir_target, &serde_json::json!({ "a": 1 }))
        .expect_err("rename over directory must fail");
    assert_ne!(dir_err.kind(), ErrKind::WouldBlock);
    assert!(dir_target.is_dir());
    assert_no_tmp_leftovers(sandbox.path());

    // Serialization failure must not clobber an existing file or leave temp files behind.
    let existing = sandbox.path().join("keep.json");
    write_json_atomic(&existing, &serde_json::json!({ "kept": true })).expect("seed file");
    let ser_err = write_json_atomic(&existing, &FailingSerialize)
        .expect_err("failing serializer must return Err");
    assert_eq!(ser_err.kind(), ErrKind::Other);
    let kept: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&existing).expect("read kept")).expect("parse");
    assert_eq!(kept["kept"], serde_json::json!(true));
    assert_no_tmp_leftovers(sandbox.path());
}

#[cfg(unix)]
#[test]
fn write_json_atomic_refuses_to_overwrite_symlink_and_dangling_symlink() {
    let sandbox = SandboxDir::new("symlink");
    fs::create_dir_all(sandbox.path()).expect("create sandbox");

    let victim = sandbox.path().join("victim.json");
    fs::write(&victim, "{\"safe\":true}\n").expect("write victim");
    let link = sandbox.path().join("redirect.json");
    std::os::unix::fs::symlink(&victim, &link).expect("create symlink");

    let err = write_json_atomic(&link, &serde_json::json!({ "safe": false }))
        .expect_err("symlink overwrite must fail");
    assert_eq!(err.kind(), ErrKind::PermissionDenied);
    assert_eq!(
        fs::read_to_string(&victim).expect("read victim"),
        "{\"safe\":true}\n"
    );

    // Dangling symlink must also be refused without creating the target.
    let missing_target = sandbox.path().join("never-created.json");
    let dangling = sandbox.path().join("dangling.json");
    std::os::unix::fs::symlink(&missing_target, &dangling).expect("create dangling symlink");
    let dangling_err = write_json_atomic(&dangling, &serde_json::json!({ "bad": true }))
        .expect_err("dangling symlink overwrite must fail");
    assert_eq!(dangling_err.kind(), ErrKind::PermissionDenied);
    assert!(!missing_target.exists());
    assert_no_tmp_leftovers(sandbox.path());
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
        rail_style: RailStyle::UnifiedSpine,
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

    assert_eq!(dst.preset, cfg.preset_id);
    assert_eq!(dst.color_mode, "light");
    assert_eq!(dst.eye_care, EyeCareMode::NightWarm.as_str());
    assert_eq!(
        dst.corner_profile.as_deref(),
        Some(CornerProfile::ArchitecturalCrisp.as_str())
    );
    assert!(dst.reduced_motion);
    assert_eq!(dst.rail_edge, DockEdge::Right);
    assert_eq!(dst.rail_style, RailStyle::UnifiedSpine);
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
    dark_cfg.wallpaper_seed = None;
    dark_cfg.dynamic_palette_active = false;
    dark_cfg.optical_frost_ring = None;
    dark_cfg.hue_nudge_deg = None;
    dark_cfg.chroma_scale = None;
    dark_cfg.corner_override = None;
    dark_cfg.recompute();
    ThemePersistSnapshot::from_config(&dark_cfg).apply_to(&mut dst);
    assert_eq!(dst.color_mode, "dark");
    assert_eq!(dst.custom_opacity, Some(false));
    assert!((dst.opacity - f64::from(dark_cfg.resolved.elevation.studio_opacity)).abs() < 0.001);
    assert_eq!(dst.wallpaper_seed, None);
    assert!(!dst.dynamic_palette_active);
    assert!(!dst.wallpaper_colors);
    assert_eq!(dst.corner_profile, None);
    assert_eq!(dst.optical_frost_ring, None);
    assert_eq!(dst.hue_nudge_deg, None);
    assert_eq!(dst.chroma_scale, None);
    assert_eq!(dst.dynamic_seeds, vec!["#abcdef"]);
}

#[test]
fn theme_persist_snapshot_roundtrips_all_dock_edges_rail_styles_and_eye_care_modes() {
    let user_state = UserDesktopState::default();
    let lang_file = LanguageConfigFile::default();
    let mut dst = AppearanceConfigFile::default();

    for edge in DockEdge::ALL {
        for style in RailStyle::ALL {
            for eye_care in EyeCareMode::ALL {
                let app_file = AppearanceConfigFile {
                    rail_edge: edge,
                    rail_style: style,
                    eye_care: eye_care.as_str().into(),
                    optical_frost_ring: Some(false),
                    ..AppearanceConfigFile::default()
                };
                let cfg = ActiveThemeConfig::from_files(&user_state, &app_file, &lang_file, 1.0);
                ThemePersistSnapshot::from_config(&cfg).apply_to(&mut dst);
                assert_eq!(dst.rail_edge, edge);
                assert_eq!(dst.rail_style, style);
                assert_eq!(dst.eye_care, eye_care.as_str());
                assert_eq!(dst.optical_frost_ring, Some(false));
            }
        }
    }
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
    rt.persist_and_broadcast_clock_timezone(false, Some("UTC".into()));

    assert_eq!(normalize_clock_timezone(None), None);
    assert_eq!(normalize_clock_timezone(Some("")), None);
    assert_eq!(normalize_clock_timezone(Some("  \t\r\n\u{00A0}\u{3000} ")), None);
    assert_eq!(
        normalize_clock_timezone(Some("  Asia/Shanghai \t")),
        Some("Asia/Shanghai".to_string())
    );
    assert!(matches!(
        build_clock_timezone_request(false, Some("  UTC \n")),
        DaemonRequest::SetClockTimezone {
            sync_with_system: false,
            timezone: Some(ref tz),
        } if tz == "UTC"
    ));
    assert!(matches!(
        build_clock_timezone_request(false, Some("   \u{3000} ")),
        DaemonRequest::SetClockTimezone {
            sync_with_system: false,
            timezone: None,
        }
    ));
    assert!(matches!(
        build_clock_timezone_request(true, Some("  Asia/Tokyo ")),
        DaemonRequest::SetClockTimezone {
            sync_with_system: true,
            timezone: None,
        }
    ));
    let hostile_bidi: String = CANONICAL_17_BIDI.into_iter().collect();
    let hostile_controls: String = all_65_control_chars().into_iter().collect();
    let hostile_ws: String = NON_CONTROL_NON_ASCII_WS_18.into_iter().collect();
    let hostile_tzs = [
        "",
        "UTC",
        "   ",
        "Asia/\u{202E}Shanghai\x00\x07",
        "时区\u{3000}测试",
        hostile_bidi.as_str(),
        hostile_controls.as_str(),
        hostile_ws.as_str(),
    ];
    for (locale, needle) in [
        (UiLocale::ZhCn, "预览模式"),
        (UiLocale::EnUs, "Preview mode"),
    ] {
        rt.theme_state.borrow_mut().locale = locale;
        for tz in hostile_tzs {
            let result: AsyncTzResult = Rc::new(RefCell::new(None));
            let slot = Rc::clone(&result);
            rt.apply_system_timezone_async(tz.into(), true, None, move |res| {
                *slot.borrow_mut() = Some(res);
            });
            let err = result
                .borrow_mut()
                .take()
                .expect("callback invoked synchronously")
                .expect_err("preview mode returns Err");
            assert!(err.contains(needle), "unexpected message: {err}");
            assert!(!err.contains('\u{202E}') && !err.contains('\x07'));
            assert_eq!(
                validate_single_language_copy(locale, &err),
                Ok(()),
                "preview-mode timezone error violates single-language copy: {err:?}"
            );
        }
    }
}
