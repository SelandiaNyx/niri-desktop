//! Role tables, pure single-language copy, and candidate filtering/label assembly for XDG core
//! and extended default application cards.
//!
//! - **Owns**: [`CORE_DEFAULT_APP_ROLES`], [`extended_mime_role_copy`],
//!   [`filter_apps_for_core_role`], [`build_initial_extended_candidates`], and
//!   [`assemble_extended_candidate_labels`].
//! - **Does NOT own**: GTK widgets, `xdg-mime` execution, or mutation state.
//! - **Safety**: `current_id` is validated (and trimmed) via [`validate_desktop_entry_id`] before
//!   entering `.0`; matched app `desktop_id` values remain untouched in `.0` for `xdg-mime`, while
//!   every `.1` display label passes through [`sanitize_display_text`].

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DefaultAppRole, DesktopAppEntry, ExtendedMimeRole, categories_match_extended_role,
    validate_desktop_entry_id,
};

use super::sanitize::{DISPLAY_LABEL_MAX_CHARS, sanitize_display_text};
use crate::i18n_helpers::format_desktop_app_label;

/// The 4 core XDG desktop roles surfaced in Card `"default-apps"`.
pub(in crate::domains::display_input::apps_peripherals) const CORE_DEFAULT_APP_ROLES: [DefaultAppRole; 4] = [
    DefaultAppRole::Browser,
    DefaultAppRole::FileManager,
    DefaultAppRole::Terminal,
    DefaultAppRole::Editor,
];

/// Pure single-language title, MIME hint caption, and symbolic icon for [`ExtendedMimeRole`].
pub(in crate::domains::display_input::apps_peripherals) fn extended_mime_role_copy(
    role: ExtendedMimeRole,
    loc: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match role {
        ExtendedMimeRole::ImageViewer => (
            tr(loc, "图片查看器", "Image Viewer"),
            tr(
                loc,
                "PNG / JPEG / WEBP 图片",
                "image/png · image/jpeg · image/webp · image/gif",
            ),
            "image-x-generic-symbolic",
        ),
        ExtendedMimeRole::VideoPlayer => (
            tr(loc, "视频播放器", "Video Player"),
            tr(
                loc,
                "MP4 / MKV / WEBM 视频",
                "video/mp4 · video/x-matroska · video/webm",
            ),
            "video-x-generic-symbolic",
        ),
        ExtendedMimeRole::AudioPlayer => (
            tr(loc, "音频播放器", "Audio Player"),
            tr(
                loc,
                "FLAC 无损与常见音频",
                "audio/mpeg · audio/flac · audio/ogg · audio/wav",
            ),
            "audio-x-generic-symbolic",
        ),
        ExtendedMimeRole::PdfViewer => (
            tr(loc, "PDF 阅读器", "PDF Viewer"),
            tr(loc, "PDF 电子文档", "application/pdf"),
            "x-office-document-symbolic",
        ),
        ExtendedMimeRole::ArchiveManager => (
            tr(loc, "压缩归档管理", "Archive Manager"),
            tr(
                loc,
                "ZIP 压缩归档包",
                "application/zip · application/x-tar · application/x-7z-compressed · application/gzip",
            ),
            "package-x-generic-symbolic",
        ),
    }
}

fn display_label_for_id(
    all_apps: &[DesktopAppEntry],
    id: &str,
    locale: UiLocale,
) -> String {
    let raw = if let Some(entry) = all_apps.iter().find(|a| a.desktop_id == id) {
        format_desktop_app_label(entry, locale)
    } else {
        id.to_string()
    };
    sanitize_display_text(&raw, DISPLAY_LABEL_MAX_CHARS)
}

/// Filter desktop apps matching `role` for the core card, keeping raw `.desktop` IDs untouched
/// and capping the candidate list at 12 entries.
pub(in crate::domains::display_input::apps_peripherals) fn filter_apps_for_core_role(
    all_apps: &[DesktopAppEntry],
    role: DefaultAppRole,
    current_id: Option<&str>,
    locale: UiLocale,
) -> Vec<(String, String)> {
    let cat_needle = match role {
        DefaultAppRole::Browser => "WebBrowser",
        DefaultAppRole::FileManager => "FileManager",
        DefaultAppRole::Terminal => "TerminalEmulator",
        DefaultAppRole::Editor => "TextEditor",
        DefaultAppRole::ImageViewer => "Viewer",
        DefaultAppRole::VideoPlayer => "Video",
    };

    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(valid_id) = current_id.and_then(|cur| validate_desktop_entry_id(cur).ok()) {
        let label = display_label_for_id(all_apps, &valid_id, locale);
        out.push((valid_id, label));
    }

    for app in all_apps {
        if app.categories.iter().any(|c| c.contains(cat_needle))
            && !out.iter().any(|(id, _)| id == &app.desktop_id)
        {
            let raw_label = format_desktop_app_label(app, locale);
            out.push((
                app.desktop_id.clone(),
                sanitize_display_text(&raw_label, DISPLAY_LABEL_MAX_CHARS),
            ));
            if out.len() >= 12 {
                break;
            }
        }
    }
    out
}

/// Seed extended-role dropdown candidates purely from preloaded categories before async MIME
/// inspection completes.
pub(super) fn build_initial_extended_candidates(
    all_apps: &[DesktopAppEntry],
    role: ExtendedMimeRole,
    current_id: Option<&str>,
    locale: UiLocale,
) -> Vec<(String, String)> {
    let matched_ids: Vec<String> = all_apps
        .iter()
        .filter(|app| categories_match_extended_role(&app.categories, role))
        .take(12)
        .map(|app| app.desktop_id.clone())
        .collect();
    assemble_extended_candidate_labels(all_apps, &matched_ids, current_id, locale)
}

/// Assemble deduplicated `(raw_desktop_id, sanitized_display_label)` pairs for an extended MIME
/// role, placing `current_id` first (when valid) and capping the list at 14 entries.
pub(in crate::domains::display_input::apps_peripherals) fn assemble_extended_candidate_labels(
    all_apps: &[DesktopAppEntry],
    matched_ids: &[String],
    current_id: Option<&str>,
    locale: UiLocale,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(valid_id) = current_id.and_then(|cur| validate_desktop_entry_id(cur).ok()) {
        let label = display_label_for_id(all_apps, &valid_id, locale);
        out.push((valid_id, label));
    }
    for id in matched_ids {
        if !out.iter().any(|(existing, _)| existing == id) {
            out.push((id.clone(), display_label_for_id(all_apps, id, locale)));
            if out.len() >= 14 {
                break;
            }
        }
    }
    out
}
