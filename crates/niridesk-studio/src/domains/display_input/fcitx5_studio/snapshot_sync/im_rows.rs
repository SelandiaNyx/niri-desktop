//! Active input method list row rebuilder for `fcitx5_studio::snapshot_sync`.
//!
//! - **Owns**: Rebuilding `ims_rows_box` rows (order badge, friendly name, raw ID badge,
//!   default badge, Move Up/Down, Set Default, Remove) and wiring `save_fcitx5_profile_ims`.
//! - **Does NOT own**: Snapshot probing (`mod.rs`), Tier-2 settings (`apply.rs`), or
//!   profile persistence internals (`niridesk-sys`).
//! - **Safety**: Sanitizes visible labels via `sanitize_fcitx5_display_text` while keeping
//!   raw `im_id` / `configured_ims` / `default_layout` intact for backend writes. Holds only
//!   `WeakRefreshHook` inside button closures so row callbacks cannot retain a `refresh_hook` cycle.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{Fcitx5FullState, reload_or_restart_fcitx5, save_fcitx5_profile_ims};

use super::super::helpers::{friendly_im_name, promote_im_to_default};
use super::sanitize::{
    MAX_IM_ID_CHARS, MAX_IM_LABEL_CHARS, format_im_update_error, sanitize_fcitx5_display_text,
};
use super::weak_widgets::WeakRefreshHook;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list_row, clear_box_children, make_pill_button,
    set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) struct ImRowsContext<'a> {
    pub(super) runtime: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) busy: &'a Rc<Cell<bool>>,
    pub(super) refresh_slot: &'a WeakRefreshHook,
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
                "尚未配置任何输入法方案，请点击上方一键配好或从下方添加。",
                "No active input methods configured yet; quick-configure above or add one below.",
            ),
            None,
            false,
        );
        ims_rows.append(&empty_row.root);
        return;
    }

    let total_ims = configured_ims.len();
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
            set_badge_state(&def_badge, BadgeKind::Accent, tr(ctx.loc, "默认", "Default"));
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
        set_def_btn.set_sensitive(can_mutate && !is_primary);

        let remove_btn = gtk4::Button::with_label(tr(ctx.loc, "移除", "Remove"));
        remove_btn.add_css_class("nd-action-danger");
        remove_btn.set_sensitive(can_mutate && total_ims > 1);
        set_pointer(&remove_btn);

        {
            let mut moved = configured_ims.clone();
            if idx > 0 {
                moved.swap(idx, idx - 1);
            }
            let act = make_im_save_action(ctx, moved, &default_layout);
            up_btn.connect_clicked(move |_| act());
        }
        {
            let mut moved = configured_ims.clone();
            if idx + 1 < total_ims {
                moved.swap(idx, idx + 1);
            }
            let act = make_im_save_action(ctx, moved, &default_layout);
            down_btn.connect_clicked(move |_| act());
        }
        {
            let mut promoted = configured_ims.clone();
            promote_im_to_default(&mut promoted, im_id);
            let act = make_im_save_action(ctx, promoted, &default_layout);
            set_def_btn.connect_clicked(move |_| act());
        }
        {
            let mut pruned = configured_ims.clone();
            pruned.remove(idx);
            let act = make_im_save_action(ctx, pruned, &default_layout);
            remove_btn.connect_clicked(move |_| act());
        }

        row.trailing.append(&up_btn);
        row.trailing.append(&down_btn);
        row.trailing.append(&set_def_btn);
        row.trailing.append(&remove_btn);
        ims_rows.append(&row.root);
    }
}

fn make_im_save_action(
    ctx: &ImRowsContext<'_>,
    next_ims: Vec<String>,
    default_layout: &str,
) -> Box<dyn Fn()> {
    let rt_s = ctx.runtime.clone();
    let coord_s = ctx.coord.clone();
    let busy_s = Rc::clone(ctx.busy);
    let slot_w = ctx.refresh_slot.clone();
    let lay_s = default_layout.to_string();
    let loc = ctx.loc;

    Box::new(move || {
        if rt_s.read_only_mode || busy_s.replace(true) {
            return;
        }
        let ims_move = next_ims.clone();
        let lay_move = lay_s.clone();
        let busy_done = Rc::clone(&busy_s);
        let coord_done = coord_s.clone();
        let slot_done = slot_w.clone();

        coord_s.spawn_scoped(
            &rt_s,
            async move {
                tokio::task::spawn_blocking(move || save_fcitx5_profile_ims(&ims_move, &lay_move))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|e| e.to_string()))?;
                reload_or_restart_fcitx5().await.map_err(|e| e.to_string())
            },
            move |res| {
                busy_done.set(false);
                match res {
                    Ok(_) => {
                        coord_done.toast(tr(
                            loc,
                            "已更新输入法顺序并重载 Fcitx5。",
                            "Updated input method order and reloaded Fcitx5.",
                        ));
                    }
                    Err(err) => {
                        let msg = format_im_update_error(&err, loc);
                        coord_done.toast(&msg);
                    }
                }
                let rf = slot_done.upgrade().and_then(|s| s.borrow().clone());
                if let Some(rf) = rf {
                    rf();
                }
            },
        );
    })
}
