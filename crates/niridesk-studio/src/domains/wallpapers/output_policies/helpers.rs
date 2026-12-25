//! Shared pure helpers for per-output wallpaper assignment and smart policy status formatting.
//!
//! - **What this file owns**: `MAX_OUTPUT_DROPDOWN_ITEMS`, `DropdownChoice`, `to_wd_fit`,
//!   `resolve_playable_path_for_selection`, `sort_outputs_primary_first`,
//!   `format_output_hardware_summary`, `format_outputs_count_badge`, `format_topology_notice`,
//!   `multi_monitor_sync_tooltip`, `multi_monitor_shuffle_tooltip`,
//!   `build_dropdown_wallpaper_choices`, `push_unique_output_choice`, and `sync_policy_status_badge`,
//!   plus local Bidi/invisible/control sanitization for untrusted hardware and wallpaper labels.
//! - **Explicitly does NOT own**: Async IPC/wallpaperd writes or GTK card assembly.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    NiriOutput, WallpaperFitMode, WallpaperItem, WallpaperKind, WallpaperOutputOverride,
    WallpaperSelectionEntry, WallpaperdFitMode,
};

use crate::domains::{BadgeKind, set_badge_state};
use crate::i18n_helpers::localize_wallpaper_title;

pub(super) const MAX_OUTPUT_DROPDOWN_ITEMS: usize = 200;

/// Maximum displayed character count (including trailing `'…'`) for connector/make/model labels.
const OUTPUT_FIELD_MAX_CHARS: usize = 96;
/// Maximum displayed character count (including trailing `'…'`) for dropdown wallpaper titles.
const DROPDOWN_TITLE_MAX_CHARS: usize = 160;

pub(super) type DropdownChoice = (Option<String>, String, Option<WallpaperSelectionEntry>);

/// Returns `true` for Unicode Bidi overrides/isolates/marks, zero-width formatters, and BOM
/// that can spoof visual order or hide characters inside GTK labels and tooltips.
const fn is_bidi_or_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Whitespace-first bounded sanitizer for untrusted hardware descriptors and wallpaper titles.
///
/// - Collapses `\r`, `\n`, `\t`, and non-control whitespace runs into a single ASCII space
///   **before** stripping `is_control()` so line breaks never glue adjacent tokens together.
/// - Strips Unicode Bidi/zero-width/BOM formatters and remaining C0/C1 controls (incl. `\0`,
///   `\x1b`, `\x7f`, `\u{0085}`).
/// - Bounds output to `max_chars` scalar values ending with `'…'`, trimming any space directly
///   before `'…'`, without scanning or allocating beyond `max_chars`.
pub(super) fn sanitize_output_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_chars = 0usize;
    let mut pending_space = false;
    let mut truncated = false;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if out_chars > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_or_invisible_format(c) || c.is_control() {
            continue;
        }
        let needed = 1 + usize::from(pending_space);
        if out_chars + needed > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_chars += 1;
            pending_space = false;
        }
        out.push(c);
        out_chars += 1;
    }

    if !truncated {
        return out;
    }
    let keep = max_chars.saturating_sub(1);
    while out_chars > keep && out.pop().is_some() {
        out_chars -= 1;
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

pub(super) fn to_wd_fit(mode: WallpaperFitMode) -> WallpaperdFitMode {
    match mode {
        WallpaperFitMode::Auto => WallpaperdFitMode::Auto,
        WallpaperFitMode::Cover => WallpaperdFitMode::Cover,
        WallpaperFitMode::Contain => WallpaperdFitMode::Contain,
        WallpaperFitMode::Stretch => WallpaperdFitMode::Stretch,
        WallpaperFitMode::Center => WallpaperdFitMode::Center,
    }
}

pub(super) fn resolve_playable_path_for_selection(
    sel: &WallpaperSelectionEntry,
    items: &[WallpaperItem],
) -> Option<String> {
    if let Some(it) = items.iter().find(|i| {
        i.canonical_key == sel.path || i.media_path.to_string_lossy() == sel.path
    }) {
        if matches!(it.kind, WallpaperKind::Image | WallpaperKind::Video) && it.media_path.is_file() {
            return Some(it.media_path.to_string_lossy().into_owned());
        }
        if let Some(prev) = it.effective_preview_image() {
            return Some(prev.to_string_lossy().into_owned());
        }
    }
    let p = Path::new(&sel.path);
    if p.is_file() {
        return Some(sel.path.clone());
    }
    sel.fallback.clone().filter(|fb| Path::new(fb).is_file())
}

pub(super) fn sort_outputs_primary_first(
    outputs: &[NiriOutput],
    preferred_name: Option<&str>,
) -> Vec<NiriOutput> {
    let mut cloned = outputs.to_vec();
    cloned.sort_by(|a, b| {
        let a_prim = preferred_name.is_some_and(|p| p == a.name);
        let b_prim = preferred_name.is_some_and(|p| p == b.name);
        b_prim.cmp(&a_prim).then_with(|| a.name.cmp(&b.name))
    });
    cloned
}

pub(super) fn format_output_hardware_summary(out: &NiriOutput) -> String {
    let dims_txt = if let Some(idx) = out.current_mode
        && let Some(m) = out.modes.get(idx)
    {
        format!(
            "{}x{} @ {:.0}Hz",
            m.width,
            m.height,
            f64::from(m.refresh_rate) / 1000.0
        )
    } else if let Some(ref l) = out.logical {
        format!("{}x{}", l.width, l.height)
    } else {
        "Adaptive".to_string()
    };
    let scale_txt = out
        .logical
        .as_ref()
        .map_or_else(|| "1.00×".to_string(), |l| format!("{:.2}×", l.scale));
    let safe_name = sanitize_output_display_text(&out.name, OUTPUT_FIELD_MAX_CHARS);
    let name = if safe_name.is_empty() {
        "Display"
    } else {
        safe_name.as_str()
    };
    let make = sanitize_output_display_text(&out.make, OUTPUT_FIELD_MAX_CHARS);
    let model_part = sanitize_output_display_text(&out.model, OUTPUT_FIELD_MAX_CHARS);
    let model = match (make.is_empty(), model_part.is_empty()) {
        (true, true) => String::new(),
        (false, true) => make,
        (true, false) => model_part,
        (false, false) => format!("{make} {model_part}"),
    };
    if model.is_empty() {
        format!("{name} · {dims_txt} · {scale_txt}")
    } else {
        format!("{name} ({model}) · {dims_txt} · {scale_txt}")
    }
}

pub(super) fn format_outputs_count_badge(count: usize, locale: UiLocale) -> (BadgeKind, String) {
    match (count, locale) {
        (0, UiLocale::ZhCn) => (BadgeKind::Warn, "未检测到显示器".to_string()),
        (0, UiLocale::EnUs) => (BadgeKind::Warn, "No Displays".to_string()),
        (1, UiLocale::ZhCn) => (BadgeKind::Neutral, "单显示器模式".to_string()),
        (1, UiLocale::EnUs) => (BadgeKind::Neutral, "1 Display".to_string()),
        (n, UiLocale::ZhCn) => (BadgeKind::Ok, format!("已连接 {n} 台显示器")),
        (n, UiLocale::EnUs) => (BadgeKind::Ok, format!("{n} Displays Connected")),
    }
}

pub(super) fn format_topology_notice(count: usize, locale: UiLocale) -> (bool, &'static str) {
    match count {
        0 => (
            true,
            tr(
                locale,
                "当前未检测到活跃的 Niri 显示器输出，全局壁纸配置将在显示器连接后自动生效。",
                "No active Niri display outputs reported; global wallpaper configuration applies automatically once connected.",
            ),
        ),
        1 => (
            true,
            tr(
                locale,
                "单屏模式提示：当前仅连接 1 台显示器，全局壁纸自动应用到该屏幕；您仍可在下方独立锁定壁纸或适配模式，接入副屏后将自动扩展多屏控制。",
                "Single-display notice: 1 monitor is connected, so global wallpaper settings apply automatically. You can still pin an override below, and additional displays appear automatically when connected.",
            ),
        ),
        _ => (false, ""),
    }
}

pub(super) fn multi_monitor_sync_tooltip(output_count: usize, locale: UiLocale) -> &'static str {
    if output_count < 2 {
        tr(
            locale,
            "当前为单屏或无显示器模式，接入多台显示器后可一键同步全部屏幕",
            "Available when two or more displays are connected to sync the global wallpaper across all screens",
        )
    } else {
        tr(
            locale,
            "清除各显示器独立锁定，将全局壁纸同步到全部屏幕（保留每屏适配参数）",
            "Clear per-display wallpaper pins so every monitor follows the global wallpaper while preserving fit overrides",
        )
    }
}

pub(super) fn multi_monitor_shuffle_tooltip(
    output_count: usize,
    library_count: usize,
    locale: UiLocale,
) -> &'static str {
    if output_count < 2 {
        tr(
            locale,
            "当前为单屏或无显示器模式，接入多台显示器后可为每屏独立随机分配壁纸",
            "Available when two or more displays are connected to assign distinct shuffled wallpapers per screen",
        )
    } else if library_count == 0 {
        tr(
            locale,
            "当前壁纸库为空，请先导入或扫描壁纸",
            "Add or scan wallpapers in the Gallery before shuffling displays",
        )
    } else {
        tr(
            locale,
            "使用防重洗牌袋为每台显示器独立随机分配不同壁纸",
            "Use the anti-repeat shuffle deck to assign distinct wallpapers independently to each display",
        )
    }
}

pub(super) fn build_dropdown_wallpaper_choices(
    items: &[WallpaperItem],
    wp_outputs: &BTreeMap<String, WallpaperOutputOverride>,
    global_sel: Option<&WallpaperSelectionEntry>,
    cur_gal_sel: Option<&str>,
    locale: UiLocale,
) -> Vec<DropdownChoice> {
    let mut choices = Vec::with_capacity(items.len().min(MAX_OUTPUT_DROPDOWN_ITEMS) + 1);
    choices.push((
        None,
        tr(locale, "跟随全局默认壁纸", "Follow Global Default").to_string(),
        None,
    ));

    let mut seen_keys = HashSet::new();

    // Always include any currently pinned paths, active global selection, and gallery selection first
    // so dropdown selection indices remain valid even in huge (>200) Workshop libraries.
    for ov in wp_outputs.values() {
        if let Some(ref sel) = ov.selection
            && let Some((idx, it)) = items
                .iter()
                .enumerate()
                .find(|(_, i)| i.canonical_key == sel.path)
        {
            push_unique_output_choice(&mut choices, &mut seen_keys, idx, it, locale);
        }
    }
    if let Some(gs) = global_sel
        && let Some((idx, it)) = items
            .iter()
            .enumerate()
            .find(|(_, i)| i.canonical_key == gs.path)
    {
        push_unique_output_choice(&mut choices, &mut seen_keys, idx, it, locale);
    }
    if let Some(cg) = cur_gal_sel
        && let Some((idx, it)) = items
            .iter()
            .enumerate()
            .find(|(_, i)| i.canonical_key == cg)
    {
        push_unique_output_choice(&mut choices, &mut seen_keys, idx, it, locale);
    }

    for (idx, it) in items.iter().enumerate() {
        if choices.len() > MAX_OUTPUT_DROPDOWN_ITEMS {
            break;
        }
        push_unique_output_choice(&mut choices, &mut seen_keys, idx, it, locale);
    }

    choices
}

pub(super) fn push_unique_output_choice(
    choices: &mut Vec<(Option<String>, String, Option<WallpaperSelectionEntry>)>,
    seen_keys: &mut HashSet<String>,
    idx: usize,
    it: &WallpaperItem,
    locale: UiLocale,
) {
    if !seen_keys.insert(it.canonical_key.clone()) {
        return;
    }
    let raw_title = localize_wallpaper_title(it, idx, locale);
    let safe_title = sanitize_output_display_text(&raw_title, DROPDOWN_TITLE_MAX_CHARS);
    let title = if safe_title.is_empty() {
        tr(locale, "未命名壁纸", "Untitled Wallpaper").to_string()
    } else {
        safe_title
    };
    let entry = WallpaperSelectionEntry {
        path: it.canonical_key.clone(),
        mode: if it.kind == WallpaperKind::Image {
            "preview".to_string()
        } else {
            "live".to_string()
        },
        fallback: it
            .effective_preview_image()
            .map(|p| p.to_string_lossy().into_owned()),
    };
    choices.push((Some(it.canonical_key.clone()), title, Some(entry)));
}

pub(super) fn sync_policy_status_badge(
    badge: &gtk4::Label,
    manual_paused: bool,
    pause_fullscreen: bool,
    auto_mute: bool,
    locale: UiLocale,
) {
    if manual_paused {
        set_badge_state(
            badge,
            BadgeKind::Warn,
            tr(locale, "壁纸已手动暂停", "Paused Manually"),
        );
    } else if pause_fullscreen || auto_mute {
        set_badge_state(
            badge,
            BadgeKind::Ok,
            tr(locale, "智能节能与静音已启用", "Smart Policies Active"),
        );
    } else {
        set_badge_state(
            badge,
            BadgeKind::Neutral,
            tr(locale, "智能策略未启用", "Policies Disabled"),
        );
    }
}
