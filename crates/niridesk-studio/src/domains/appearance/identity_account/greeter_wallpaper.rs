//! Domain 1 Sub-tab 4 — `greetd` Greeter Wallpaper Resolution, Shell Labels & Sync Handlers.
//!
//! - **Owns**: `is_supported_greeter_image_file`, `resolve_active_greeter_wallpaper_image`,
//!   `format_shell_display_label`, `clear_box_children_flow`, and `wire_greeter_wallpaper_sync`.
//! - **Does NOT own**: User account card layout (`user_account_card.rs`) or OS timezone controls
//!   (`timezone_card.rs`, `timezone_controls.rs`).
//! - **Fault-isolation & safety boundaries**: Rejects path traversal in `project.json` `preview`
//!   fields and gates all Polkit writes behind `runtime.read_only_mode`.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, UserAccountInfo, WallpaperItem, WallpaperStateFile, probe_user_account_info,
    sync_wallpaper_to_greeter_via_polkit,
};

use crate::domains::DomainCoordinator;
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Maximum scalar count (including trailing `'…'`) for sanitized status/toast paths.
const MAX_STATUS_PATH_CHARS: usize = 240;

/// Maximum scalar count (including trailing `'…'`) for sanitized status/toast error strings.
const MAX_STATUS_ERROR_CHARS: usize = 240;

/// Returns `true` for the canonical 17 Unicode Bidi/zero-width format characters that can
/// reorder or conceal glyphs inside single-line GTK labels and toasts.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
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

/// Sanitize untrusted external paths or error strings for single-line GTK status labels:
/// collapse whitespace first (so `\r`/`\n`/`\t` never fuse adjacent tokens), then drop remaining
/// control chars and canonical 17-char Bidi/zero-width markers, capping length with `'…'`.
fn sanitize_status_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        // Collapse whitespace (including \r, \n, \t, NBSP, etc.) BEFORE is_control() so
        // line breaks and tabs separate tokens cleanly instead of concatenating them.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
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
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

fn format_greeter_synced_msg(target: &Path, loc: UiLocale) -> String {
    let raw = target.to_string_lossy();
    let safe_target = sanitize_status_text(&raw, MAX_STATUS_PATH_CHARS);
    let shown = if safe_target.is_empty() {
        "—"
    } else {
        safe_target.as_str()
    };
    match loc {
        UiLocale::ZhCn => format!("已成功将壁纸同步至 {shown}"),
        UiLocale::EnUs => format!("Synced greeter wallpaper to {shown}"),
    }
}

fn format_greeter_sync_failed_msg(err: &str, loc: UiLocale) -> String {
    let safe_err = sanitize_status_text(err, MAX_STATUS_ERROR_CHARS);
    match (loc, safe_err.is_empty()) {
        (UiLocale::ZhCn, true) => "同步登录壁纸失败：未知错误".to_string(),
        (UiLocale::ZhCn, false) => format!("同步登录壁纸失败：{safe_err}"),
        (UiLocale::EnUs, true) => "Failed syncing greeter wallpaper: unknown error".to_string(),
        (UiLocale::EnUs, false) => format!("Failed syncing greeter wallpaper: {safe_err}"),
    }
}

fn is_supported_greeter_image_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

pub(in crate::domains::appearance) fn resolve_active_greeter_wallpaper_image(
    state: &WallpaperStateFile,
    library_items: &[WallpaperItem],
) -> Option<PathBuf> {
    let sel = state.selection.as_ref()?;
    let raw_path = sel.path.trim();
    if !raw_path.is_empty() {
        let direct = Path::new(raw_path);
        if is_supported_greeter_image_file(direct) {
            return Some(direct.to_path_buf());
        }
    }

    if let Some(item) = library_items.iter().find(|item| {
        (!raw_path.is_empty() && item.canonical_key == raw_path)
            || (!raw_path.is_empty() && item.media_path == Path::new(raw_path))
    }) && let Some(preview) = item.effective_preview_image()
        && is_supported_greeter_image_file(preview)
    {
        return Some(preview.to_path_buf());
    }

    if let Some(ref fb) = sel.fallback {
        let fb_path = Path::new(fb.trim());
        if is_supported_greeter_image_file(fb_path) {
            return Some(fb_path.to_path_buf());
        }
    }

    if !raw_path.is_empty() {
        let dir = Path::new(raw_path);
        if dir.is_dir() {
            let project_json = dir.join("project.json");
            if let Ok(raw_json) = niridesk_sys::fs_safe::read_string_bounded_strict(
                &project_json,
                512 * 1024,
                false,
            )
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(
                    raw_json.strip_prefix('\u{feff}').unwrap_or(&raw_json),
                )
                && let Some(prev_rel) = val.get("preview").and_then(|v| v.as_str())
            {
                let rel = Path::new(prev_rel.trim());
                if !rel.is_absolute()
                    && !rel
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    let cand = dir.join(rel);
                    if is_supported_greeter_image_file(&cand) {
                        return Some(cand);
                    }
                }
            }
            for fallback_name in ["preview.jpg", "preview.png", "preview.webp", "preview.jpeg"] {
                let cand = dir.join(fallback_name);
                if is_supported_greeter_image_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }

    None
}

pub(super) fn format_shell_display_label(shell_path: &str) -> String {
    let base = Path::new(shell_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(shell_path);
    match base {
        "fish" => format!("Fish ({shell_path})"),
        "bash" => format!("Bash ({shell_path})"),
        "zsh" => format!("Zsh ({shell_path})"),
        _ => shell_path.to_string(),
    }
}

pub(super) fn clear_box_children_flow(flow: &gtk4::FlowBox) {
    while let Some(child) = flow.first_child() {
        flow.remove(&child);
    }
}

/// Wire the "Sync Current Wallpaper" and "Choose Image" buttons to Polkit greeter sync.
#[allow(clippy::too_many_arguments)]
pub(super) fn wire_greeter_wallpaper_sync(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    sync_wp_btn: &gtk4::Button,
    pick_wp_btn: &gtk4::Button,
    status_lbl: &gtk4::Label,
    apply_account_info: &Rc<dyn Fn(&UserAccountInfo)>,
    loc: UiLocale,
) {
    let dispatch_greeter_sync: Rc<dyn Fn(PathBuf, gtk4::Button)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(apply_account_info);

        Rc::new(move |img_path: PathBuf, btn: gtk4::Button| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在请求 Polkit 鉴权并同步登录界面壁纸…",
                "Requesting Polkit authentication to sync greeter wallpaper...",
            ));

            let btn_done = btn.downgrade();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let applier_done = Rc::clone(&applier);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = sync_wallpaper_to_greeter_via_polkit(&img_path)
                        .await
                        .map_err(|e| {
                            (
                                matches!(e, SystemOpsError::PermissionDenied(_)),
                                e.to_string(),
                            )
                        });
                    let info = probe_user_account_info().await;
                    (res, info)
                },
                move |(res, info)| {
                    if let Some(btn_done) = btn_done.upgrade() {
                        btn_done.set_sensitive(!rt_done.read_only_mode);
                    }
                    applier_done(&info);
                    match res {
                        Ok(target) => {
                            st_done.remove_css_class("error");
                            let msg = format_greeter_synced_msg(&target, loc);
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err((true, _)) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，登录界面壁纸未更改。",
                                "Polkit authorization cancelled; greeter wallpaper unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            st_done.add_css_class("error");
                            let msg = format_greeter_sync_failed_msg(&err, loc);
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let lib_items = initial.wallpaper_library.items.clone();
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl.clone();
        let sync_fn = Rc::clone(&dispatch_greeter_sync);
        let ro = runtime.read_only_mode;

        sync_wp_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let items = lib_items.clone();
            let btn_w = btn.downgrade();
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            let sync_done = Rc::clone(&sync_fn);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let live_wp_state = WallpaperStateFile::load_default();
                        resolve_active_greeter_wallpaper_image(&live_wp_state, &items)
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |img_opt| {
                    if let Some(img_path) = img_opt {
                        if let Some(btn) = btn_w.upgrade() {
                            sync_done(img_path, btn);
                        }
                    } else {
                        st_done.remove_css_class("error");
                        let msg = tr(
                            loc,
                            "当前壁纸没有可用的 PNG / JPG / WEBP 静态图片或预览图，请点击右侧“选择图片作为登录壁纸”。",
                            "Active wallpaper has no static PNG / JPG / WEBP image or preview; please choose an image manually.",
                        );
                        st_done.set_text(msg);
                        coord_done.toast(msg);
                    }
                },
            );
        });
    }

    {
        let sync_fn = Rc::clone(&dispatch_greeter_sync);
        let ro = runtime.read_only_mode;

        pick_wp_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(
                loc,
                "登录壁纸图片 (PNG / JPG / WEBP)",
                "Greeter Wallpaper Images (PNG / JPG / WEBP)",
            )));
            for pat in [
                "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP",
            ] {
                filter.add_pattern(pat);
            }
            let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "选择图片作为登录壁纸",
                    "Choose Image for Login Screen",
                ))
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let btn_w = btn.downgrade();
            let sync_done = Rc::clone(&sync_fn);
            dialog.open(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                    && let Some(btn) = btn_w.upgrade()
                {
                    sync_done(path, btn);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use niridesk_design::validate_single_language_copy;

    use super::*;

    const BIDI_ALL_17: &str = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";

    #[test]
    fn sanitize_status_text_strips_17_bidi_and_collapses_whitespace_first() {
        let hostile = format!("  /var/lib/{BIDI_ALL_17}greetd\r\n\t\u{00A0}\u{3000}wall\x07\x1b.png  ");
        assert_eq!(sanitize_status_text(&hostile, 80), "/var/lib/greetd wall.png");
        assert_eq!(sanitize_status_text(&format!("\r\n\t{BIDI_ALL_17}\x00\x7f"), 80), "");
        assert_eq!(sanitize_status_text("abcdef", 0), "");
        assert_eq!(sanitize_status_text("abcdef", 1), "…");
        assert_eq!(sanitize_status_text("ab cdef", 4), "ab…");
        assert_eq!(sanitize_status_text("abcdef", 4), "abc…");
    }

    #[test]
    fn greeter_status_formatters_sanitize_paths_errors_and_fallbacks() {
        let hostile_path = Path::new("/var/cache/wp\n\u{202E}evil\x1b.jpg");
        assert_eq!(
            format_greeter_synced_msg(hostile_path, UiLocale::EnUs),
            "Synced greeter wallpaper to /var/cache/wp evil.jpg"
        );
        assert_eq!(
            format_greeter_synced_msg(Path::new("\u{202E}\r\n\x07"), UiLocale::ZhCn),
            "已成功将壁纸同步至 —"
        );
        let hostile_err = format!("denied\t{BIDI_ALL_17}\r\n\x1breason");
        assert_eq!(
            format_greeter_sync_failed_msg(&hostile_err, UiLocale::ZhCn),
            "同步登录壁纸失败：denied reason"
        );
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let empty_err = format_greeter_sync_failed_msg(&format!("\n{BIDI_ALL_17}\x00"), loc);
            assert_eq!(validate_single_language_copy(loc, &empty_err), Ok(()));
        }
    }
}
