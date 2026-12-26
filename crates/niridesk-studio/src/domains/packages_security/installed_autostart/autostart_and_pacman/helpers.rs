//! Pure sanitization, filtering, sorting, and display-formatting helpers for
//! `autostart_and_pacman`.
//!
//! - **Owns**: Whitespace-first Unicode Bidi/control sanitization (`sanitize_display_text`),
//!   autostart/package filter-and-sort logic, tooltip/subtext/toast builders, and package origin
//!   badge descriptors (no GTK or filesystem dependency).
//! - **Does NOT own**: Widget construction, async runtime spawning, or backend persistence.
//! - **Safety invariant**: `sanitize_display_text` collapses `\r`/`\n`/`\t` and Unicode whitespace
//!   runs *before* `char::is_control()` so separators do not glue tokens together, strips Unicode
//!   Bidi format controls and remaining control chars, and trims trailing spaces before `'…'`.

use std::cmp::Ordering;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AutostartEntry, InstalledPackageInfo};

use super::super::super::shared::{PkgBrowserTab, PkgSortMode};
use crate::domains::score_search_match;

pub(super) const MAX_ENTRY_NAME_CHARS: usize = 128;
pub(super) const MAX_DESKTOP_ID_CHARS: usize = 128;
pub(super) const MAX_SUBTEXT_CHARS: usize = 192;
pub(super) const MAX_TOOLTIP_FIELD_CHARS: usize = 256;
pub(super) const MAX_ERROR_CHARS: usize = 200;
pub(super) const MAX_PKG_NAME_CHARS: usize = 128;
pub(super) const MAX_PKG_VERSION_CHARS: usize = 96;
pub(super) const MAX_PKG_DESC_CHARS: usize = 256;

fn is_bidi_format_char(c: char) -> bool {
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

/// Sanitize untrusted single-line UI text: collapse `\r`, `\n`, `\t`, and Unicode whitespace runs
/// to a single ASCII space *before* checking `char::is_control()`, strip Unicode Bidi format
/// controls and remaining control characters, trim leading/trailing spaces, and truncate to at
/// most `max_chars` Unicode scalar values (trimming any trailing space immediately before `'…'`).
pub(super) fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut out = String::new();
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse CR/LF/TAB and Unicode whitespace BEFORE `is_control()` so separators become
        // word boundaries rather than disappearing and gluing adjacent tokens together.
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if out_len > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(ch) || ch.is_control() {
            continue;
        }

        let need = usize::from(pending_space) + 1;
        if out_len + need > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }

    if truncated {
        if max_chars == 1 {
            out.clear();
            out.push('…');
        } else {
            while out_len >= max_chars && out.pop().is_some() {
                out_len -= 1;
            }
            while out.ends_with(' ') {
                out.pop();
            }
            out.push('…');
        }
    }

    out
}

/// Filter and sort XDG autostart entries for the browser query.
///
/// When `query` contains non-whitespace text, matches are ranked by descending search score first,
/// then case-insensitive entry name and `desktop_id`.
pub(super) fn filter_and_sort_autostart_entries<'a>(
    entries: &'a [AutostartEntry],
    query: &str,
) -> Vec<(u32, &'a AutostartEntry)> {
    let searching = !query.trim().is_empty();
    let mut matched: Vec<(u32, &'a AutostartEntry)> = entries
        .iter()
        .filter_map(|entry| {
            let score = score_search_match(
                query,
                &[&entry.name, &entry.desktop_id],
                &[&entry.comment, &entry.exec],
            )?;
            Some((score, entry))
        })
        .collect();

    matched.sort_by(|a, b| {
        let rel = if searching {
            b.0.cmp(&a.0)
        } else {
            Ordering::Equal
        };
        rel.then_with(|| {
            a.1.name
                .to_lowercase()
                .cmp(&b.1.name.to_lowercase())
                .then_with(|| a.1.desktop_id.cmp(&b.1.desktop_id))
        })
    });
    matched
}

/// Filter and sort installed Arch packages for the selected tab, sort mode, and search query.
pub(super) fn filter_and_sort_packages<'a>(
    packages: &'a [InstalledPackageInfo],
    tab: PkgBrowserTab,
    sort: PkgSortMode,
    query: &str,
) -> Vec<(u32, &'a InstalledPackageInfo)> {
    let searching = !query.trim().is_empty();
    let mut matched: Vec<(u32, &'a InstalledPackageInfo)> = packages
        .iter()
        .filter(|pkg| match tab {
            PkgBrowserTab::DesktopApps | PkgBrowserTab::Autostart => false,
            PkgBrowserTab::Explicit => pkg.explicit,
            PkgBrowserTab::Foreign => pkg.foreign,
            PkgBrowserTab::Orphans => pkg.orphan,
            PkgBrowserTab::AllPackages => true,
        })
        .filter_map(|pkg| {
            let score =
                score_search_match(query, &[&pkg.name], &[&pkg.description, &pkg.version])?;
            Some((score, pkg))
        })
        .collect();

    match sort {
        PkgSortMode::Name => matched.sort_by(|a, b| {
            let rel = if searching {
                b.0.cmp(&a.0)
            } else {
                Ordering::Equal
            };
            rel.then_with(|| a.1.name.cmp(&b.1.name))
        }),
        PkgSortMode::Size => matched.sort_by(|a, b| {
            let rel = if searching {
                b.0.cmp(&a.0)
            } else {
                Ordering::Equal
            };
            rel.then_with(|| b.1.installed_size_bytes.cmp(&a.1.installed_size_bytes))
                .then_with(|| a.1.name.cmp(&b.1.name))
        }),
    }
    matched
}

/// Build the sanitized secondary line for an autostart entry (comment if present, else `exec`).
pub(super) fn autostart_subtext(entry: &AutostartEntry) -> String {
    let did = sanitize_display_text(&entry.desktop_id, MAX_DESKTOP_ID_CHARS);
    let comment = sanitize_display_text(&entry.comment, MAX_SUBTEXT_CHARS);
    let primary = if !comment.is_empty() {
        comment
    } else {
        sanitize_display_text(&entry.exec, MAX_SUBTEXT_CHARS)
    };
    format!("{primary} · {did}")
}

/// Build the sanitized multi-line tooltip for an autostart entry.
pub(super) fn autostart_tooltip(entry: &AutostartEntry) -> String {
    let effective_path = entry
        .user_override_path
        .as_ref()
        .unwrap_or(&entry.source_path);
    let name = sanitize_display_text(&entry.name, MAX_ENTRY_NAME_CHARS);
    let comment = sanitize_display_text(&entry.comment, MAX_TOOLTIP_FIELD_CHARS);
    let did = sanitize_display_text(&entry.desktop_id, MAX_DESKTOP_ID_CHARS);
    let exec = sanitize_display_text(&entry.exec, MAX_TOOLTIP_FIELD_CHARS);
    let path_disp =
        sanitize_display_text(&effective_path.to_string_lossy(), MAX_TOOLTIP_FIELD_CHARS);

    if comment.is_empty() {
        format!("{name}\n{did} — {exec}\n{path_disp}")
    } else {
        format!("{name}\n{comment}\n{did} — {exec}\n{path_disp}")
    }
}

/// Format the localized toast message after an autostart toggle completes.
pub(super) fn autostart_toggle_toast(
    new_state: bool,
    display_name: &str,
    locale: UiLocale,
) -> String {
    match (new_state, locale) {
        (true, UiLocale::ZhCn) => format!("已开启开机自启：{display_name}"),
        (false, UiLocale::ZhCn) => format!("已关闭开机自启：{display_name}"),
        (true, UiLocale::EnUs) => format!("Enabled autostart for {display_name}"),
        (false, UiLocale::EnUs) => format!("Disabled autostart for {display_name}"),
    }
}

/// Build the sanitized multi-line tooltip for an installed Arch package row.
pub(super) fn package_tooltip(pkg: &InstalledPackageInfo) -> String {
    let name = sanitize_display_text(&pkg.name, MAX_PKG_NAME_CHARS);
    let version = sanitize_display_text(&pkg.version, MAX_PKG_VERSION_CHARS);
    let desc = sanitize_display_text(&pkg.description, MAX_PKG_DESC_CHARS);
    if desc.is_empty() {
        format!("{name} {version}")
    } else {
        format!("{name} {version}\n{desc}")
    }
}

/// Return the localized origin badge label and optional CSS variant class for a package.
pub(super) fn package_origin_badge_spec(
    pkg: &InstalledPackageInfo,
    locale: UiLocale,
) -> (&'static str, Option<&'static str>) {
    if pkg.foreign {
        (
            tr(locale, "外部 / AUR", "Foreign / AUR"),
            Some("nd-badge-accent"),
        )
    } else if pkg.orphan {
        (tr(locale, "孤立", "Orphan"), Some("nd-badge-warn"))
    } else if pkg.explicit {
        (tr(locale, "显式", "Explicit"), Some("nd-badge-ok"))
    } else {
        (tr(locale, "依赖", "Dep"), None)
    }
}
