//! Active input method list row rebuilder for `fcitx5_studio::snapshot_sync`.
//!
//! - **Owns**: Rebuilding `ims_rows_box` rows (order badge, friendly name, raw ID badge,
//!   default badge, Move Up/Down, Set Default, Remove) and generating a review.
//! - **Does NOT own**: Snapshot probing (`mod.rs`), Tier-2 settings (`apply.rs`), or
//!   profile persistence internals (`niridesk-sys`).
//! - **Safety**: Sanitizes visible labels via `sanitize_fcitx5_display_text` while keeping
//!   raw `im_id` / `configured_ims` / `default_layout` intact for backend writes. Holds only
//!   `WeakRefreshHook` inside button closures so row callbacks cannot retain a `refresh_hook` cycle.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{Fcitx5FullState, fcitx5_manager::Fcitx5Edit};

use super::super::helpers::{friendly_im_name, promote_im_to_default};
use super::super::review::Actions;
use super::sanitize::{
    MAX_IM_ID_CHARS, MAX_IM_LABEL_CHARS, format_im_update_error, sanitize_fcitx5_display_text,
};
use crate::domains::{
    BadgeKind, build_list_row, clear_box_children, make_pill_button, set_badge_state, set_pointer,
};

pub(super) struct ImRowsContext<'a> {
    pub(super) changes: &'a Actions,
    pub(super) ro: bool,
    pub(super) loc: UiLocale,
}

/// Rebuild the active input method list rows while preserving exact widget hierarchy,
/// CSS classes (including `.nd-user-content`), tooltips, and raw backend IM IDs.
pub(super) fn rebuild_active_im_rows(
    ims_rows: &gtk4::Box,
    state: &Fcitx5FullState,
    ctx: &ImRowsContext<'_>,
) {
    clear_box_children(ims_rows);
    let configured_ims = &state.diagnostics.profile.configured_ims;
    let default_layout = state
        .diagnostics
        .profile
        .default_layout
        .clone()
        .unwrap_or_else(|| "us".to_string());
    let primary_im = state
        .diagnostics
        .profile
        .default_im
        .clone()
        .or_else(|| {
            configured_ims
                .iter()
                .find(|im| !im.starts_with("keyboard-"))
                .cloned()
        })
        .or_else(|| configured_ims.first().cloned());

    if configured_ims.is_empty() {
        let empty_row = build_list_row(
            None,
            tr(
                ctx.loc,
                "尚未配置输入法，可在上方核对方案或从下方添加。",
                "No input methods yet. Review a setup above or add one below.",
            ),
            None,
            false,
        );
        ims_rows.append(&empty_row.root);
        return;
    }

    let total_ims = configured_ims.len();
    if total_ims > 128 {
        let text = format_im_update_error(
            tr(
                ctx.loc,
                "条目过多，列表保持只读。",
                "Too many entries. The list is read-only.",
            ),
            ctx.loc,
        );
        let row = build_list_row(None, &text, None, false);
        ims_rows.append(&row.root);
        return;
    }
    // One immutable list per generation. Copy only on click, never once
    // per button for every input method.
    let shared = Rc::new(configured_ims.clone());
    let keyboards = configured_ims
        .iter()
        .filter(|s| s.starts_with("keyboard-"))
        .count();
    let can_mutate = state.diagnostics.binary_installed && !ctx.ro;

    for (idx, im_id) in configured_ims.iter().enumerate() {
        let friendly_raw = friendly_im_name(im_id, &state.available_ims, ctx.loc);
        let friendly = sanitize_fcitx5_display_text(&friendly_raw, MAX_IM_LABEL_CHARS);
        let row = build_list_row(None, &friendly, None, false);
        row.root.add_css_class("compact");
        row.title.add_css_class("nd-user-content");

        // Prepend numeric order badge before title.
        if let Some(hbox) = row.root.downcast_ref::<gtk4::Box>() {
            let order_lbl = gtk4::Label::new(Some(&format!("{}", idx + 1)));
            order_lbl.add_css_class("nd-badge");
            order_lbl.add_css_class("nd-tabular");
            order_lbl.set_valign(gtk4::Align::Center);
            hbox.prepend(&order_lbl);
        }

        let display_id = sanitize_fcitx5_display_text(im_id, MAX_IM_ID_CHARS);
        let id_badge = gtk4::Label::new(Some(&display_id));
        id_badge.add_css_class("nd-badge");
        id_badge.add_css_class("nd-user-content");
        row.trailing.append(&id_badge);

        let is_primary = primary_im.as_deref() == Some(im_id.as_str());
        if is_primary {
            let def_badge = gtk4::Label::new(Some(tr(ctx.loc, "默认", "Default")));
            set_badge_state(
                &def_badge,
                BadgeKind::Accent,
                tr(ctx.loc, "默认", "Default"),
            );
            row.trailing.append(&def_badge);
        }

        let up_btn = gtk4::Button::from_icon_name("go-up-symbolic");
        up_btn.add_css_class("nd-pill-btn");
        up_btn.add_css_class("icon-only");
        up_btn.set_sensitive(can_mutate && idx > 0);
        up_btn.set_tooltip_text(Some(tr(ctx.loc, "上移", "Move Up")));
        set_pointer(&up_btn);

        let down_btn = gtk4::Button::from_icon_name("go-down-symbolic");
        down_btn.add_css_class("nd-pill-btn");
        down_btn.add_css_class("icon-only");
        down_btn.set_sensitive(can_mutate && idx + 1 < total_ims);
        down_btn.set_tooltip_text(Some(tr(ctx.loc, "下移", "Move Down")));
        set_pointer(&down_btn);

        let set_def_btn = make_pill_button(tr(ctx.loc, "设为默认", "Set Default"), false);
        set_def_btn.set_sensitive(can_mutate && !is_primary && idx > 0);

        let remove_btn = gtk4::Button::with_label(tr(ctx.loc, "移除", "Remove"));
        remove_btn.add_css_class("nd-action-danger");
        let last_keyboard = keyboards == 1 && im_id.starts_with("keyboard-");
        remove_btn.set_sensitive(can_mutate && total_ims > 1 && !last_keyboard);
        set_pointer(&remove_btn);

        for (button, operation) in [
            (&up_btn, Move::Up),
            (&down_btn, Move::Down),
            (&set_def_btn, Move::Default),
            (&remove_btn, Move::Remove),
        ] {
            let changes = ctx.changes.clone();
            let generation = changes.generation();
            let layout = default_layout.clone();
            let source = shared.clone();
            button.connect_clicked(move |_| {
                if changes.generation() != generation {
                    return;
                }
                let mut ims = source.as_ref().clone();
                let mut default = None;
                match operation {
                    Move::Up if idx > 0 => ims.swap(idx, idx - 1),
                    Move::Down if idx + 1 < ims.len() => ims.swap(idx, idx + 1),
                    Move::Remove if !last_keyboard && ims.len() > 1 => {
                        ims.remove(idx);
                    }
                    Move::Default if idx > 0 => {
                        let name = ims[idx].clone();
                        // Retain the user's keyboard prefix. Never move a
                        // chosen IM into Fcitx's inactive first slot.
                        if !name.starts_with("keyboard-") && ims[0].starts_with("keyboard-") {
                            promote_im_to_default(&mut ims, &name);
                        }
                        default = Some(name);
                    }
                    _ => return,
                }
                changes.save(Fcitx5Edit::Profile {
                    ims,
                    layout: layout.clone(),
                    default,
                });
            });
            row.trailing.append(button);
        }
        ims_rows.append(&row.root);
    }
}

#[derive(Clone, Copy)]
enum Move {
    Up,
    Down,
    Default,
    Remove,
}
