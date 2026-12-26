//! Unit tests for `output_policies` copy purity, Bidi/control/whitespace sanitization,
//! output sorting/summary formatting, dropdown prioritization/capping, and playable-path fallback.
//!
//! - **What this file owns**: Deterministic offline pure-Rust unit tests requiring no compositor,
//!   display server, `env::set_var`, or hardcoded host paths.
//! - **Explicitly does NOT own**: GTK widget realization, live `wallpaperd` IPC, or duplicating
//!   baseline cases already covered in `helpers_tests.rs`.
//! - **Fault-isolation & safety boundaries**: Uses an RAII `TempTestDir` under
//!   `std::env::temp_dir()` for filesystem path resolution checks and cleans up on drop.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AspectCategory, NiriLogicalOutput, NiriOutput, NiriOutputMode, WallpaperFitMode, WallpaperItem,
    WallpaperKind, WallpaperOutputOverride, WallpaperResolution, WallpaperSelectionEntry,
    WallpaperSource, WallpaperdFitMode,
};

use super::helpers::{
    MAX_OUTPUT_DROPDOWN_ITEMS, build_dropdown_wallpaper_choices, format_output_hardware_summary,
    format_outputs_count_badge, format_topology_notice, multi_monitor_shuffle_tooltip,
    multi_monitor_sync_tooltip, push_unique_output_choice, resolve_playable_path_for_selection,
    sanitize_output_display_text, sort_outputs_primary_first, to_wd_fit,
};
use crate::domains::BadgeKind;

type LocalePair = (UiLocale, niridesk_design::UiLocale);
type FitPair = (WallpaperFitMode, WallpaperdFitMode);
type CopyPair = (&'static str, &'static str);
type BadgeCase = (usize, BadgeKind, bool);

const ALL_LOCALES: [LocalePair; 2] = [
    (UiLocale::ZhCn, niridesk_design::UiLocale::ZhCn),
    (UiLocale::EnUs, niridesk_design::UiLocale::EnUs),
];

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format code points.
const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control Unicode whitespace scalar values (`!c.is_control() && c.is_whitespace()`,
/// excluding ASCII space `' '`).
const NON_CONTROL_UNICODE_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Scoped temporary directory created beneath `std::env::temp_dir()` and removed on drop.
struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-output-policies-{label}-{}-{seq}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn write_file(&self, rel: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dir");
        }
        fs::write(&path, bytes).expect("write temp fixture file");
        path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mk_output(
    name: &str,
    make: &str,
    model: &str,
    modes: Vec<NiriOutputMode>,
    current_mode: Option<usize>,
    logical: Option<NiriLogicalOutput>,
) -> NiriOutput {
    NiriOutput {
        name: name.to_string(),
        make: make.to_string(),
        model: model.to_string(),
        serial: None,
        physical_size: None,
        modes,
        current_mode,
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical,
    }
}

fn mk_item(
    key: &str,
    title: &str,
    kind: WallpaperKind,
    media_path: PathBuf,
    preview_path: Option<PathBuf>,
    workshop_id: Option<&str>,
) -> WallpaperItem {
    WallpaperItem {
        id: key.to_string(),
        workshop_id: workshop_id.map(str::to_string),
        title: title.to_string(),
        kind,
        source: WallpaperSource::Local,
        canonical_key: key.to_string(),
        project_dir: None,
        media_path,
        preview_path,
        tags: Vec::new(),
        resolution: WallpaperResolution::Qhd2K,
        dimensions: Some((2560, 1440)),
        aspect: AspectCategory::Standard16x9,
        content_rating: String::new(),
        favorite: false,
        file_size_bytes: 0,
        modified_unix_secs: 0,
    }
}

fn mk_sel(path: &str, mode: &str, fallback: Option<&str>) -> WallpaperSelectionEntry {
    WallpaperSelectionEntry {
        path: path.to_string(),
        mode: mode.to_string(),
        fallback: fallback.map(str::to_string),
    }
}

#[test]
fn compile_time_invariants_and_fit_mode_bijection() {
    const { assert!(MAX_OUTPUT_DROPDOWN_ITEMS == 200) };
    const { assert!(ALL_LOCALES.len() == 2) };
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(NON_CONTROL_UNICODE_WHITESPACE.len() == 18) };
    const { assert!(UiLocale::ALL.len() == ALL_LOCALES.len()) };

    let mapping: [FitPair; 5] = [
        (WallpaperFitMode::Auto, WallpaperdFitMode::Auto),
        (WallpaperFitMode::Cover, WallpaperdFitMode::Cover),
        (WallpaperFitMode::Contain, WallpaperdFitMode::Contain),
        (WallpaperFitMode::Stretch, WallpaperdFitMode::Stretch),
        (WallpaperFitMode::Center, WallpaperdFitMode::Center),
    ];
    for (src, expected) in mapping {
        assert_eq!(to_wd_fit(src), expected, "mismatch for {src:?}");
    }
}

#[test]
fn topology_notices_and_count_badges_pass_single_language_copy() {
    let cases: [BadgeCase; 6] = [
        (0, BadgeKind::Warn, true),
        (1, BadgeKind::Neutral, true),
        (2, BadgeKind::Ok, false),
        (3, BadgeKind::Ok, false),
        (12, BadgeKind::Ok, false),
        (usize::MAX, BadgeKind::Ok, false),
    ];
    for (loc, d_loc) in ALL_LOCALES {
        for (n, expected_kind, expected_shown) in cases {
            let (kind, badge_txt) = format_outputs_count_badge(n, loc);
            assert_eq!(kind, expected_kind, "badge kind for n={n} {loc:?}");
            assert!(!badge_txt.trim().is_empty());
            assert_eq!(niridesk_design::validate_single_language_copy(d_loc, &badge_txt), Ok(()));
            if n >= 2 {
                assert!(badge_txt.contains(&n.to_string()), "missing count {n}: {badge_txt}");
            }
            let (shown, notice_txt) = format_topology_notice(n, loc);
            assert_eq!(shown, expected_shown, "notice visibility for n={n}");
            if shown {
                assert_eq!(niridesk_design::validate_single_language_copy(d_loc, notice_txt), Ok(()));
            } else {
                assert!(notice_txt.is_empty());
            }
        }
        for manual_paused in [false, true] {
            for pause_fs in [false, true] {
                for auto_mute in [false, true] {
                    let lbl = if manual_paused {
                        tr(loc, "壁纸已手动暂停", "Paused Manually")
                    } else if pause_fs || auto_mute {
                        tr(loc, "智能节能与静音已启用", "Smart Policies Active")
                    } else {
                        tr(loc, "智能策略未启用", "Policies Disabled")
                    };
                    assert_eq!(niridesk_design::validate_single_language_copy(d_loc, lbl), Ok(()));
                }
            }
        }
    }
}

#[test]
fn sort_outputs_places_primary_first_without_hardcoding_connectors() {
    let empty: Vec<NiriOutput> = Vec::new();
    assert!(sort_outputs_primary_first(&empty, Some("DP-1")).is_empty());
    assert!(sort_outputs_primary_first(&empty, None).is_empty());

    let mk = |name: &str, make: &str| mk_output(name, make, "Panel", Vec::new(), None, None);
    let single = vec![mk("HEADLESS-1", "Virtual")];
    assert_eq!(sort_outputs_primary_first(&single, Some("HEADLESS-1"))[0].name, "HEADLESS-1");

    let outs = vec![
        mk("HDMI-A-1", "VendorA"),
        mk("eDP-1", "VendorB"),
        mk("DP-2", "VendorC"),
        mk("VGA-1", "VendorD"),
        mk("HEADLESS-1", "VendorE"),
    ];
    let sorted = sort_outputs_primary_first(&outs, Some("eDP-1"));
    assert_eq!(
        sorted.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
        vec!["eDP-1", "DP-2", "HDMI-A-1", "HEADLESS-1", "VGA-1"]
    );
    assert_eq!(outs[0].name, "HDMI-A-1");

    let expected_lex = vec!["DP-2", "HDMI-A-1", "HEADLESS-1", "VGA-1", "eDP-1"];
    for pref in [Some("NO-SUCH-OUTPUT"), None] {
        let sorted_lex = sort_outputs_primary_first(&outs, pref);
        let names: Vec<&str> = sorted_lex.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, expected_lex);
    }

    let dupes = vec![mk("DP-1", "First"), mk("DP-1", "Second"), mk("DP-2", "Third")];
    let sorted_dupes = sort_outputs_primary_first(&dupes, Some("DP-1"));
    assert_eq!(sorted_dupes[0].make, "First");
    assert_eq!(sorted_dupes[1].make, "Second");
    assert_eq!(sorted_dupes[2].name, "DP-2");
}

#[test]
fn multi_monitor_action_copy_and_tooltips_are_strictly_single_language() {
    for (loc, d_loc) in ALL_LOCALES {
        let sync_0 = multi_monitor_sync_tooltip(0, loc);
        let sync_1 = multi_monitor_sync_tooltip(1, loc);
        let sync_2 = multi_monitor_sync_tooltip(2, loc);
        assert_eq!(sync_0, sync_1);
        assert_eq!(sync_2, multi_monitor_sync_tooltip(usize::MAX, loc));
        assert_ne!(sync_1, sync_2);
        for tip in [sync_0, sync_2] {
            assert_eq!(niridesk_design::validate_single_language_copy(d_loc, tip), Ok(()));
        }

        let sh_single = multi_monitor_shuffle_tooltip(1, 5, loc);
        let sh_empty_lib = multi_monitor_shuffle_tooltip(2, 0, loc);
        let sh_ready = multi_monitor_shuffle_tooltip(2, 1, loc);
        assert_eq!(multi_monitor_shuffle_tooltip(0, 0, loc), sh_single);
        assert_eq!(multi_monitor_shuffle_tooltip(0, 99, loc), sh_single);
        assert_eq!(multi_monitor_shuffle_tooltip(usize::MAX, 0, loc), sh_empty_lib);
        assert_eq!(multi_monitor_shuffle_tooltip(usize::MAX, usize::MAX, loc), sh_ready);
        assert_ne!(sh_single, sh_empty_lib);
        assert_ne!(sh_empty_lib, sh_ready);
        assert_ne!(sh_single, sh_ready);
        for tip in [sh_single, sh_empty_lib, sh_ready] {
            assert_eq!(niridesk_design::validate_single_language_copy(d_loc, tip), Ok(()));
        }
    }

    let pairs: [CopyPair; 11] = [
        ("同步到全部屏幕", "Sync All Displays"),
        ("多屏独立随机", "Independent Shuffle"),
        ("刷新显示器", "Refresh Displays"),
        ("跟随全局默认壁纸", "Follow Global Default"),
        ("未命名壁纸", "Untitled Wallpaper"),
        ("主屏幕", "Primary"),
        ("独立壁纸", "Pinned"),
        ("跟随全局", "Following Global"),
        ("设为画廊选中", "Use Selected"),
        (
            "已将当前全局壁纸同步到全部屏幕。",
            "Synced active global wallpaper to all displays.",
        ),
        (
            "已为每台显示器独立随机分配壁纸。",
            "Assigned distinct random wallpapers to each display.",
        ),
    ];
    for (zh, en) in pairs {
        assert_eq!(
            niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::ZhCn, zh),
            Ok(())
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::EnUs, en),
            Ok(())
        );
    }
}

#[test]
fn sanitize_output_display_text_strips_all_17_bidi_controls_and_unicode_whitespace() {
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(sanitize_output_display_text(&format!("left{ch}right"), 32), "leftright");
        assert_eq!(sanitize_output_display_text(&ch.to_string(), 32), "");
    }

    // All 65 C0/C1 controls must never leak into sanitized output, and all whitespace controls
    // (TAB, LF, VT, FF, CR, NEL) collapse to `' '` before `is_control()` so tokens never fuse.
    let controls = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}');
    let mut control_count = 0usize;
    for ch in controls {
        control_count += 1;
        let out = sanitize_output_display_text(&format!("a{ch}b"), 16);
        assert!(!out.chars().any(char::is_control), "leaked U+{:04X}: {out:?}", ch as u32);
        if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            assert_eq!(out, "a b", "separator failed for U+{:04X}", ch as u32);
        } else {
            assert_eq!(out, "ab", "strip failed for U+{:04X}", ch as u32);
        }
    }
    assert_eq!(control_count, 65);

    for ws in NON_CONTROL_UNICODE_WHITESPACE {
        let input = format!("{ws}alpha{ws}{ws}beta{ws}");
        assert_eq!(sanitize_output_display_text(&input, 32), "alpha beta", "U+{:04X}", ws as u32);
    }

    assert_eq!(sanitize_output_display_text("你好世界", 4), "你好世界");
    assert_eq!(sanitize_output_display_text("你好世界测试", 4), "你好世…");
    assert_eq!(sanitize_output_display_text("a bc", 3), "a…");
    assert_eq!(sanitize_output_display_text("a b", 2), "a…");
    assert_eq!(sanitize_output_display_text("a b", 3), "a b");
    assert_eq!(sanitize_output_display_text("a  ", 1), "a");
    assert_eq!(sanitize_output_display_text("🦀é你", 3), "🦀é你");
    assert_eq!(sanitize_output_display_text("🦀é你a", 3), "🦀é…");
    assert_eq!(sanitize_output_display_text("🦀", 1), "🦀");
    assert_eq!(sanitize_output_display_text("🦀a", 1), "…");
}

#[test]
fn format_output_hardware_summary_covers_mode_fallbacks_and_truncation() {
    let mode_59 = NiriOutputMode {
        width: 3840,
        height: 2160,
        refresh_rate: 59_950,
        is_preferred: true,
    };
    let logical_150 = NiriLogicalOutput {
        x: 0,
        y: 0,
        width: 2560,
        height: 1440,
        scale: 1.5,
        transform: "Normal".to_string(),
    };

    let oob = mk_output("DP-3", "Vendor", "", vec![mode_59.clone()], Some(99), Some(logical_150));
    assert_eq!(format_output_hardware_summary(&oob), "DP-3 (Vendor) · 2560x1440 · 1.50×");

    let adaptive = mk_output("DP-4", "", "ModelOnly", vec![mode_59.clone()], Some(5), None);
    assert_eq!(format_output_hardware_summary(&adaptive), "DP-4 (ModelOnly) · Adaptive · 1.00×");

    let bare_mode = mk_output("eDP-2", "\u{200B}", "\u{FEFF}", vec![mode_59], Some(0), None);
    assert_eq!(format_output_hardware_summary(&bare_mode), "eDP-2 · 3840x2160 @ 60Hz · 1.00×");

    let long_name = "显示".repeat(80);
    let summary = format_output_hardware_summary(&mk_output(&long_name, "", "", Vec::new(), None, None));
    let name_part = summary.split(" · ").next().expect("summary separator");
    assert_eq!(name_part.chars().count(), 96);
    assert!(name_part.ends_with('…'));
    assert!(!name_part.ends_with(" …"));
}

#[test]
fn build_dropdown_wallpaper_choices_prioritizes_pinned_dedupes_and_caps_catalog() {
    let total = MAX_OUTPUT_DROPDOWN_ITEMS + 10;
    let items: Vec<WallpaperItem> = (0..total)
        .map(|i| {
            let kind = match i % 4 {
                0 => WallpaperKind::Image,
                1 => WallpaperKind::Video,
                2 => WallpaperKind::Scene,
                _ => WallpaperKind::Web,
            };
            mk_item(
                &format!("wp://{i:03}"),
                &format!("Wallpaper {i:03}"),
                kind,
                PathBuf::from(format!("wall_{i:03}.dat")),
                Some(PathBuf::from(format!("prev_{i:03}.png"))),
                None,
            )
        })
        .collect();

    let mut wp_outputs = BTreeMap::new();
    for (out, key) in [("HDMI-A-1", "wp://207"), ("DP-1", "wp://205")] {
        wp_outputs.insert(
            out.to_string(),
            WallpaperOutputOverride {
                selection: Some(mk_sel(key, "live", None)),
                ..WallpaperOutputOverride::default()
            },
        );
    }
    let global_sel = mk_sel("wp://205", "live", None);
    let choices = build_dropdown_wallpaper_choices(
        &items,
        &wp_outputs,
        Some(&global_sel),
        Some("wp://209"),
        UiLocale::EnUs,
    );

    assert_eq!(choices.len(), MAX_OUTPUT_DROPDOWN_ITEMS + 1);
    assert_eq!(choices[0].0, None);
    assert_eq!(choices[0].2, None);
    assert_eq!(
        niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::EnUs, &choices[0].1),
        Ok(())
    );
    // Pinned outputs (sorted by BTreeMap connector) + gallery selection appear before catalog fill.
    assert_eq!(choices[1].0.as_deref(), Some("wp://205"));
    assert_eq!(choices[2].0.as_deref(), Some("wp://207"));
    assert_eq!(choices[3].0.as_deref(), Some("wp://209"));

    let unique_keys: HashSet<&str> = choices.iter().filter_map(|(k, _, _)| k.as_deref()).collect();
    assert_eq!(unique_keys.len(), MAX_OUTPUT_DROPDOWN_ITEMS);
    assert_eq!(choices[1].2.as_ref().map(|e| e.mode.as_str()), Some("live"));
    assert_eq!(choices[4].2.as_ref().map(|e| e.mode.as_str()), Some("preview"));

    // Bidi-only titles trigger the same `localize_wallpaper_title` fallback chain as empty titles.
    let mut manual = Vec::new();
    let mut seen = HashSet::new();
    let bidi_title = mk_item("k1", "\u{200B}\u{202E}", WallpaperKind::Video, PathBuf::new(), None, None);
    push_unique_output_choice(&mut manual, &mut seen, 0, &bidi_title, UiLocale::ZhCn);
    push_unique_output_choice(&mut manual, &mut seen, 1, &bidi_title, UiLocale::ZhCn);
    assert_eq!(manual.len(), 1);
    assert_eq!(manual[0].1, "本地壁纸 #01");
    assert_eq!(manual[0].2.as_ref().map(|e| e.mode.as_str()), Some("live"));
    assert_eq!(
        niridesk_design::validate_single_language_copy(niridesk_design::UiLocale::ZhCn, &manual[0].1),
        Ok(())
    );
    // Bidi-only title with an explicit media path falls back to its filename stem.
    let bidi_with_stem = mk_item(
        "k1b",
        "\u{200B}\u{202E}\x07",
        WallpaperKind::Image,
        PathBuf::from("/virtual/aurora.png"),
        None,
        None,
    );
    push_unique_output_choice(&mut manual, &mut seen, 1, &bidi_with_stem, UiLocale::EnUs);
    assert_eq!(manual[1].1, "aurora");
    // Truly empty title + path + no workshop_id uses localize_wallpaper_title numbered fallback.
    let empty_item = mk_item("k2", "", WallpaperKind::Scene, PathBuf::new(), None, None);
    push_unique_output_choice(&mut manual, &mut seen, 2, &empty_item, UiLocale::ZhCn);
    assert_eq!(manual[2].1, "本地壁纸 #03");
    // Bidi-only title + path + workshop_id uses Workshop fallback.
    let bidi_ws = mk_item("k3", "\u{2066}\u{2069}", WallpaperKind::Web, PathBuf::new(), None, Some("42"));
    push_unique_output_choice(&mut manual, &mut seen, 3, &bidi_ws, UiLocale::EnUs);
    assert_eq!(manual[3].1, "Workshop #42");
}

#[test]
fn resolve_playable_path_for_selection_handles_existing_files_and_fallbacks() {
    let tmp = TempTestDir::new("resolve");
    let img = tmp.write_file("wall.png", b"png");
    let vid = tmp.write_file("loop.mp4", b"mp4");
    let prev = tmp.write_file("preview.jpg", b"jpg");
    let fb = tmp.write_file("fallback.png", b"fb");
    let scene_missing_media = tmp.0.join("scene_missing.bin");
    let web_missing_media = tmp.0.join("web_missing.html");
    let unmatched_missing = tmp.0.join("unmatched_missing.png");
    let dir_path = tmp.0.join("folder");
    fs::create_dir_all(&dir_path).expect("create subdir");

    let missing_prev = tmp.0.join("missing_preview.jpg");
    let items = vec![
        mk_item("key://image", "Img", WallpaperKind::Image, img.clone(), None, None),
        mk_item("key://video", "Vid", WallpaperKind::Video, vid.clone(), Some(prev.clone()), None),
        mk_item(
            "key://scene",
            "Scene",
            WallpaperKind::Scene,
            scene_missing_media,
            Some(prev.clone()),
            None,
        ),
        // Non-existent `preview_path` must not short-circuit `sel.fallback` or `None`.
        mk_item(
            "key://web-missing-prev",
            "Web",
            WallpaperKind::Web,
            web_missing_media,
            Some(missing_prev.clone()),
            None,
        ),
        mk_item("key://web-no-prev", "Web2", WallpaperKind::Web, missing_prev, None, None),
    ];

    assert_eq!(items[3].effective_preview_image(), None);
    assert_eq!(
        resolve_playable_path_for_selection(&mk_sel("key://image", "preview", None), &items),
        Some(img.to_string_lossy().into_owned())
    );
    assert_eq!(
        resolve_playable_path_for_selection(&mk_sel(&vid.to_string_lossy(), "live", None), &items),
        Some(vid.to_string_lossy().into_owned())
    );
    assert_eq!(
        resolve_playable_path_for_selection(&mk_sel("key://scene", "live", None), &items),
        Some(prev.to_string_lossy().into_owned())
    );
    assert_eq!(
        resolve_playable_path_for_selection(
            &mk_sel("key://web-missing-prev", "live", Some(&fb.to_string_lossy())),
            &items
        ),
        Some(fb.to_string_lossy().into_owned())
    );
    assert_eq!(
        resolve_playable_path_for_selection(&mk_sel("key://web-missing-prev", "live", None), &items),
        None
    );
    assert_eq!(
        resolve_playable_path_for_selection(
            &mk_sel("key://web-no-prev", "live", Some(&fb.to_string_lossy())),
            &items
        ),
        Some(fb.to_string_lossy().into_owned())
    );
    assert_eq!(
        resolve_playable_path_for_selection(&mk_sel(&img.to_string_lossy(), "preview", None), &items),
        Some(img.to_string_lossy().into_owned())
    );
    assert_eq!(
        resolve_playable_path_for_selection(
            &mk_sel(&dir_path.to_string_lossy(), "preview", Some(&dir_path.to_string_lossy())),
            &items
        ),
        None
    );
    assert_eq!(
        resolve_playable_path_for_selection(
            &mk_sel(&unmatched_missing.to_string_lossy(), "preview", Some(&fb.to_string_lossy())),
            &items
        ),
        Some(fb.to_string_lossy().into_owned())
    );
}
