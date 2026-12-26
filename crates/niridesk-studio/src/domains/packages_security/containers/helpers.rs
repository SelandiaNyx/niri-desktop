//! Shared constants, slot aliases, display sanitizers, state formatters, and Waydroid search filter.
//!
//! - **What this file owns**: `CONTAINER_LOG_TAIL_LINES`, `MAX_CONTAINER_NAME_CHARS`, callback
//!   slot type aliases, `is_bidi_format_char`, `sanitize_single_line`, `format_short_container_id`,
//!   `#[cfg(test)] short_container_id`, `format_container_state_label`,
//!   `format_live_containers_badge`, `format_waydroid_count_badge`, and `filter_waydroid_apps`.
//! - **Explicitly does NOT touch**: Never spawns container CLI probes or constructs GTK widgets.

use std::borrow::Cow;
use std::cell::RefCell;
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ContainerState, LiveContainerInfo, WaydroidAppInfo, sanitize_terminal_text};

use crate::domains::{BadgeKind, score_search_match};

pub(super) const CONTAINER_LOG_TAIL_LINES: usize = 80;
/// Shared scalar cap on container display names across rows, confirmation dialogs, and popovers.
pub(super) const MAX_CONTAINER_NAME_CHARS: usize = 128;
/// Visible scalar cap on container short IDs (matches Docker/Podman's 12-char short ID).
const CONTAINER_SHORT_ID_CHARS: usize = 12;
/// Upper bound of kept scalars when sanitizing a raw container ID prior to short-ID slicing.
const MAX_CONTAINER_ID_RAW_CHARS: usize = 64;
/// Upper byte bound scanned from untrusted single-line metadata before truncation.
const MAX_SINGLE_LINE_SCAN_BYTES: usize = 64 * 1024;

pub(super) type RefreshContainersSlot = Rc<RefCell<Option<Rc<dyn Fn(bool)>>>>;
pub(super) type WeakRefreshContainersSlot = std::rc::Weak<RefCell<Option<Rc<dyn Fn(bool)>>>>;
pub(super) type RenderContainersSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type WeakRenderContainersSlot = std::rc::Weak<RefCell<Option<Rc<dyn Fn()>>>>;

/// Returns `true` for Unicode Bidi/invisible format controls and BOM that can spoof visual ordering.
pub(super) const fn is_bidi_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Strip ANSI escapes, Bidi format controls, BOM, and C0/C1 controls for single-line UI display.
///
/// Collapses whitespace (including `\r`, `\n`, `\t`, `\x0B`, `\x0C`, NBSP) into a single ASCII
/// `' '` *before* filtering `char::is_control()` so line breaks separate tokens instead of fusing
/// them, bounds scanning to `MAX_SINGLE_LINE_SCAN_BYTES` on a UTF-8 boundary, and performs
/// scalar-safe truncation reserving one slot for `'…'` when visible text exceeds `max_chars`.
///
/// **Never** pass the returned string to Docker/Podman/Waydroid CLI commands.
pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut end = raw.len().min(MAX_SINGLE_LINE_SCAN_BYTES);
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &raw[..end];
    let no_ansi: Cow<'_, str> = if slice.contains('\x1b') {
        // Preserve VT/FF/NEL as word separators before `sanitize_terminal_text` drops control chars.
        let normalized: Cow<'_, str> = if slice.contains(['\u{000B}', '\u{000C}', '\u{0085}']) {
            Cow::Owned(slice.replace(['\u{000B}', '\u{000C}', '\u{0085}'], " "))
        } else {
            Cow::Borrowed(slice)
        };
        Cow::Owned(sanitize_terminal_text(&normalized))
    } else {
        Cow::Borrowed(slice)
    };
    let mut out = String::with_capacity(no_ansi.len().min(max_chars.saturating_mul(4)));
    let (mut count, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in no_ansi.chars() {
        // Collapse whitespace BEFORE char::is_control() so CR/LF/TAB/VT/FF separate tokens.
        if ch.is_whitespace() {
            pending_space |= !out.is_empty();
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        // Reserve one scalar slot for the trailing ellipsis so output never exceeds `max_chars`.
        while count >= max_chars && out.pop().is_some() {
            count -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Sanitize a container ID first, then slice up to 12 Unicode scalar values without ellipsis.
pub(super) fn format_short_container_id(raw_id: &str) -> String {
    let clean = sanitize_single_line(raw_id, MAX_CONTAINER_ID_RAW_CHARS);
    match clean.char_indices().nth(CONTAINER_SHORT_ID_CHARS) {
        Some((idx, _)) => clean[..idx].trim_end().to_string(),
        None => clean.trim_end().to_string(),
    }
}

#[cfg(test)]
pub(in crate::domains::packages_security) fn short_container_id(id: &str) -> &str {
    if id.len() > 12 && id.is_char_boundary(12) {
        &id[..12]
    } else {
        id
    }
}

pub(in crate::domains::packages_security) fn format_container_state_label(
    state: ContainerState,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    match state {
        ContainerState::Running => (BadgeKind::Ok, tr(loc, "运行中", "Running")),
        ContainerState::Paused => (BadgeKind::Warn, tr(loc, "已暂停", "Paused")),
        ContainerState::Exited | ContainerState::Other => {
            (BadgeKind::Neutral, tr(loc, "已停止", "Exited"))
        }
    }
}

pub(in crate::domains::packages_security) fn format_live_containers_badge(
    containers: &[LiveContainerInfo],
    loc: UiLocale,
) -> String {
    if containers.is_empty() {
        return tr(loc, "暂无容器", "No Containers").to_string();
    }
    let running = containers
        .iter()
        .filter(|c| c.state == ContainerState::Running)
        .count();
    let total = containers.len();
    match loc {
        UiLocale::ZhCn => format!("{running} 运行中 · 共 {total} 个"),
        UiLocale::EnUs => format!("{running} Running · {total} Total"),
    }
}

pub(in crate::domains::packages_security) fn format_waydroid_count_badge(
    count: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("{count} 款应用"),
        UiLocale::EnUs => format!("{count} Apps"),
    }
}

pub(in crate::domains::packages_security) fn filter_waydroid_apps<'a>(
    apps: &'a [WaydroidAppInfo],
    query: &str,
) -> Vec<&'a WaydroidAppInfo> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return apps.iter().collect();
    }
    let mut scored: Vec<(u32, usize, &'a WaydroidAppInfo)> = apps
        .iter()
        .enumerate()
        .filter_map(|(idx, app)| {
            let score = score_search_match(trimmed, &[&app.name, &app.package_name], &[])?;
            Some((score, idx, app))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, app)| app).collect()
}
