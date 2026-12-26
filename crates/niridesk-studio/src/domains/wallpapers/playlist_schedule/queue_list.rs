//! Curated wallpaper playlist queue renderer with reorder (`Move Up` / `Move Down`), `Apply Now`,
//! and Undo-capable `Remove` actions for Card `"wallpapers-playlist"`.
//!
//! - **What this file owns**: `build_queue_list_rebuilder`, using weak widget handles and a
//!   `Weak` self-reference slot cleared on `connect_destroy` so neither the list container nor
//!   row buttons form strong `Rc` reference cycles, and sanitizing displayed titles/paths against
//!   Bidi/control spoofing.
//! - **Explicitly does NOT own**: Schedule controls (`card.rs`) or badge formatting (`helpers.rs`).

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};

use crate::domains::{
    DomainCoordinator, clear_box_children, configure_ellipsize, safe_icon, set_pointer,
};
use crate::i18n_helpers::{localize_wallpaper_title, wallpaper_kind_label};
use crate::runtime::StudioRuntime;

use super::super::WallpaperDomainShared;
use super::helpers::sync_playlist_badges;

/// Maximum visible scalar values for playlist row titles.
const QUEUE_TITLE_MAX_CHARS: usize = 160;
/// Maximum visible scalar values for playlist row path tooltips.
const QUEUE_TOOLTIP_MAX_CHARS: usize = 512;

/// Returns `true` for the canonical 17 Unicode Bidi, zero-width, and BOM format characters
/// that can spoof visual order or hide characters.
const fn is_bidi_format_char(c: char) -> bool {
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

/// Whitespace-first bounded Bidi/control sanitizer for untrusted wallpaper titles and paths
/// rendered in GTK labels and tooltips.
pub(super) fn sanitize_queue_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_chars = 0usize;
    let mut pending_space = false;
    let mut truncated = false;

    for c in raw.chars() {
        // Collapse CR/LF/TAB and non-control whitespace before is_control() so words stay separated
        // while C1 control whitespace like U+0085 is stripped.
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if out_chars > 0 {
                pending_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn build_queue_list_rebuilder(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    queue_list_box: &gtk4::Box,
    pl_queue_badge: gtk4::Label,
    pl_status_badge: gtk4::Label,
    pl_clear_btn: gtk4::Button,
    persist_playlist_state: Rc<dyn Fn()>,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    // Queue list builder uses a Weak self-reference slot so move/remove buttons rebuild cleanly
    // without forming a strong `rebuild_slot -> rebuild_queue_list -> rebuild_slot` Rc cycle.
    type QueueBuilderSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let rebuild_slot: QueueBuilderSlot = Rc::new(RefCell::new(None));
    let rebuild_queue_list: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_c = coord.clone();
        let list_box_w = queue_list_box.downgrade();
        let q_badge_w = pl_queue_badge.downgrade();
        let s_badge_w = pl_status_badge.downgrade();
        let clr_btn_w = pl_clear_btn.downgrade();
        let persist_fn = persist_playlist_state;
        let slot_ref = Rc::downgrade(&rebuild_slot);

        Rc::new(move || {
            let (Some(list_box), Some(q_badge), Some(s_badge), Some(clr_btn)) = (
                list_box_w.upgrade(),
                q_badge_w.upgrade(),
                s_badge_w.upgrade(),
                clr_btn_w.upgrade(),
            ) else {
                return;
            };
            clear_box_children(&list_box);

            let (pl_snap, lib_snapshot) = {
                let g = sh.wp_state.borrow();
                let items = sh.library_items.borrow();
                (g.playlist.clone(), items.clone())
            };

            let queue_len = pl_snap.items.len();
            clr_btn.set_visible(queue_len > 0);
            clr_btn.set_sensitive(!rt.read_only_mode && queue_len > 0);
            sync_playlist_badges(
                &q_badge,
                &s_badge,
                queue_len,
                pl_snap.enabled,
                &pl_snap.trigger,
                pl_snap.minutes,
                &pl_snap.order,
                loc,
            );

            if queue_len == 0 {
                let empty_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                empty_row.add_css_class("nd-row");
                let icon = safe_icon(Some("view-list-symbolic"), "media-playlist-repeat-symbolic");
                icon.set_pixel_size(16);
                icon.add_css_class("nd-nav-icon");
                let msg = gtk4::Label::new(Some(tr(
                    loc,
                    "当前轮播队列为空。不指定队列时，开启轮播将按整个壁纸库自动切换；您也可以在画廊中勾选壁纸加入专属播放列表。",
                    "Your curated playlist queue is empty. Rotation cycles the whole library when empty, or pick favorites in the Gallery.",
                )));
                msg.add_css_class("nd-caption");
                msg.set_halign(gtk4::Align::Start);
                msg.set_wrap(true);
                msg.set_xalign(0.0);
                msg.set_hexpand(true);
                empty_row.append(&icon);
                empty_row.append(&msg);
                list_box.append(&empty_row);
                return;
            }

            for (idx, entry) in pl_snap.items.iter().enumerate() {
                let matched_item = lib_snapshot.iter().enumerate().find(|(_, it)| {
                    it.canonical_key == entry.path || it.media_path.to_string_lossy() == entry.path
                });

                let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row.add_css_class("nd-row");
                row.set_hexpand(true);

                let idx_badge = gtk4::Label::new(Some(&format!("#{}", idx + 1)));
                idx_badge.add_css_class("nd-badge");
                idx_badge.add_css_class("nd-tabular");

                let raw_title = match matched_item {
                    Some((lib_idx, it)) => localize_wallpaper_title(it, lib_idx, loc),
                    None => Path::new(&entry.path)
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or(&entry.path)
                        .to_string(),
                };
                let safe_title = sanitize_queue_display_text(&raw_title, QUEUE_TITLE_MAX_CHARS);
                let title_str = if safe_title.is_empty() {
                    tr(loc, "未命名壁纸", "Untitled Wallpaper").to_string()
                } else {
                    safe_title
                };
                let safe_tooltip =
                    sanitize_queue_display_text(&entry.path, QUEUE_TOOLTIP_MAX_CHARS);
                let title_lbl = gtk4::Label::new(Some(&title_str));
                title_lbl.add_css_class("nd-row-title");
                title_lbl.add_css_class("nd-user-content");
                title_lbl.set_halign(gtk4::Align::Fill);
                title_lbl.set_xalign(0.0);
                title_lbl.set_hexpand(true);
                title_lbl.set_width_chars(1);
                title_lbl
                    .set_tooltip_text((!safe_tooltip.is_empty()).then_some(safe_tooltip.as_str()));
                configure_ellipsize(&title_lbl, 34);

                let kind_badge = gtk4::Label::new(Some(match matched_item {
                    Some((_, it)) => wallpaper_kind_label(it.kind, loc),
                    None => tr(loc, "路径记录", "Saved Path"),
                }));
                kind_badge.add_css_class("nd-badge");

                let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
                up_btn.add_css_class("nd-pill-btn");
                up_btn.add_css_class("icon-only");
                up_btn.set_tooltip_text(Some(tr(loc, "上移一位", "Move up in queue")));
                up_btn.set_sensitive(idx > 0);
                set_pointer(&up_btn);

                let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
                down_btn.add_css_class("nd-pill-btn");
                down_btn.add_css_class("icon-only");
                down_btn.set_tooltip_text(Some(tr(loc, "下移一位", "Move down in queue")));
                down_btn.set_sensitive(idx + 1 < queue_len);
                set_pointer(&down_btn);

                let apply_btn = gtk4::Button::with_label(tr(loc, "立即应用", "Apply"));
                apply_btn.add_css_class("nd-pill-btn");
                set_pointer(&apply_btn);

                let remove_btn = gtk4::Button::with_label(tr(loc, "移出", "Remove"));
                remove_btn.add_css_class("nd-action-danger");
                set_pointer(&remove_btn);

                // Wire Move Up
                {
                    let sh_u = sh.clone();
                    let persist_u = Rc::clone(&persist_fn);
                    let slot_u = slot_ref.clone();
                    up_btn.connect_clicked(move |_| {
                        if idx == 0 {
                            return;
                        }
                        let moved = sh_u.wp_state.borrow_mut().move_playlist_item(idx, idx - 1);
                        if moved {
                            persist_u();
                            if let Some(slot) = slot_u.upgrade()
                                && let Some(f) = slot.borrow().clone()
                            {
                                f();
                            }
                        }
                    });
                }

                // Wire Move Down
                {
                    let sh_d = sh.clone();
                    let persist_d = Rc::clone(&persist_fn);
                    let slot_d = slot_ref.clone();
                    down_btn.connect_clicked(move |_| {
                        let moved = sh_d.wp_state.borrow_mut().move_playlist_item(idx, idx + 1);
                        if moved {
                            persist_d();
                            if let Some(slot) = slot_d.upgrade()
                                && let Some(f) = slot.borrow().clone()
                            {
                                f();
                            }
                        }
                    });
                }

                // Wire Apply Now
                {
                    let rt_a = rt.clone();
                    let sh_a = sh.clone();
                    let coord_a = coord_c.clone();
                    let path_a = entry.path.clone();
                    apply_btn.connect_clicked(move |btn| {
                        if rt_a.read_only_mode {
                            coord_a.toast(tr(
                                loc,
                                "预览模式：已验证播放列表应用操作。",
                                "Preview mode: playlist apply verified.",
                            ));
                            return;
                        }
                        btn.set_sensitive(false);
                        let btn_done = btn.downgrade();
                        let sock = rt_a.socket_path.clone();
                        let sh_done = sh_a.clone();
                        let coord_done = coord_a.clone();
                        let p_send = path_a.clone();
                        let p_mark = path_a.clone();
                        rt_a.spawn_on_main(
                            async move {
                                tokio::time::timeout(
                                    Duration::from_millis(1200),
                                    IpcClient::send_oneshot(
                                        &sock,
                                        DaemonRequest::WallpaperSet { path: p_send },
                                    ),
                                )
                                .await
                                .ok()
                                .and_then(Result::ok)
                            },
                            move |resp| {
                                if let Some(btn_done) = btn_done.upgrade() {
                                    btn_done.set_sensitive(true);
                                }
                                if resp.is_some() {
                                    *sh_done.active_applied_key.borrow_mut() = Some(p_mark);
                                    sh_done.trigger_gallery_refresh();
                                    coord_done.toast(tr(
                                        loc,
                                        "已切换至选中的播放列表壁纸。",
                                        "Applied queued wallpaper.",
                                    ));
                                } else {
                                    coord_done.toast(tr(
                                        loc,
                                        "桌面守护进程未响应，请确认会话已启动。",
                                        "Shell daemon unreachable.",
                                    ));
                                }
                            },
                        );
                    });
                }

                // Wire Remove from Queue (with Undo toast!)
                {
                    let sh_r = sh.clone();
                    let coord_r = coord_c.clone();
                    let persist_r = Rc::clone(&persist_fn);
                    let slot_r = slot_ref.clone();
                    let removed_entry = entry.clone();
                    remove_btn.connect_clicked(move |_| {
                        let removed = sh_r.wp_state.borrow_mut().remove_playlist_item_at(idx);
                        if removed {
                            persist_r();
                            if let Some(slot) = slot_r.upgrade()
                                && let Some(f) = slot.borrow().clone()
                            {
                                f();
                            }
                            sh_r.trigger_gallery_refresh();

                            let toast = libadwaita::Toast::builder()
                                .title(tr(
                                    loc,
                                    "已将该壁纸移出播放队列。",
                                    "Removed wallpaper from playlist queue.",
                                ))
                                .use_markup(false)
                                .button_label(tr(loc, "撤销", "Undo"))
                                .timeout(5)
                                .build();
                            let sh_undo = sh_r.clone();
                            let persist_undo = Rc::clone(&persist_r);
                            let slot_undo = slot_r.clone();
                            let entry_undo = removed_entry.clone();
                            toast.connect_button_clicked(move |_| {
                                {
                                    let mut st = sh_undo.wp_state.borrow_mut();
                                    let pos = idx.min(st.playlist.items.len());
                                    if !st.playlist.items.iter().any(|x| x.path == entry_undo.path) {
                                        st.playlist.items.insert(pos, entry_undo.clone());
                                    }
                                }
                                persist_undo();
                                if let Some(slot) = slot_undo.upgrade()
                                    && let Some(f) = slot.borrow().clone()
                                {
                                    f();
                                }
                                sh_undo.trigger_gallery_refresh();
                            });
                            coord_r.present_toast(toast);
                        }
                    });
                }

                row.append(&idx_badge);
                row.append(&title_lbl);
                row.append(&kind_badge);
                row.append(&up_btn);
                row.append(&down_btn);
                row.append(&apply_btn);
                row.append(&remove_btn);
                list_box.append(&row);
            }
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_queue_list));
    {
        let slot_clear = Rc::clone(&rebuild_slot);
        queue_list_box.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    rebuild_queue_list
}
