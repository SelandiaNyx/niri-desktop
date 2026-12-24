//! Flatseal-style selected-app sandbox permission inspector for `"pkg-flatpak-sandbox"`.
//!
//! ## Submodules
//! - `header_actions`: app summary card, override badge, and `Launch` / `Reset Overrides` /
//!   `Uninstall` buttons with `WeakRef` callbacks and complete `Update All` / selection recovery.
//! - `permissions_grid`: raw user overrides disclosure expander and 10 live sandbox `Switch`
//!   toggles with scope-aware stale-selection guards and `WeakRef` groups.
//!
//! - **Explicitly does NOT touch**: Never renders the left application list (`app_list.rs`) or
//!   card shell chrome (`card_build.rs`).

mod header_actions;
mod permissions_grid;

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::helpers::FlatpakSandboxState;
use crate::domains::clear_box_children;
use header_actions::build_app_header_card;
use permissions_grid::{build_permissions_grid, build_raw_overrides_expander};

pub(super) fn build_render_inspector(state: &FlatpakSandboxState, loc: UiLocale) -> Rc<dyn Fn()> {
    let state_c = state.clone();
    let insp_slot = Rc::clone(&state.inspector_host);

    Rc::new(move || {
        let Some(insp_box) = insp_slot.borrow().as_ref().and_then(glib::WeakRef::upgrade) else {
            return;
        };
        clear_box_children(&insp_box);

        let sel_opt = state_c.selected_app.borrow().clone();
        let Some((sel_id, sel_scope)) = sel_opt else {
            let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            empty_box.add_css_class("nd-inset");
            let empty_lbl = gtk4::Label::new(Some(tr(
                loc,
                "请从左侧列表选择一款 Flatpak 应用以查看并调整其沙盒权限。",
                "Select a Flatpak app from the list to inspect and toggle its sandbox permissions.",
            )));
            empty_lbl.add_css_class("nd-caption");
            empty_lbl.set_halign(gtk4::Align::Start);
            empty_lbl.set_wrap(true);
            empty_lbl.set_xalign(0.0);
            empty_box.append(&empty_lbl);
            insp_box.append(&empty_box);
            return;
        };

        let app_info_opt = state_c
            .report_state
            .borrow()
            .apps
            .iter()
            .find(|a| a.app_id == sel_id && a.scope == sel_scope)
            .cloned();
        let Some(app_info) = app_info_opt else {
            return;
        };

        let perms_opt = state_c
            .selected_perms
            .borrow()
            .as_ref()
            .filter(|p| p.app_id == app_info.app_id)
            .cloned();

        let header = build_app_header_card(&state_c, &app_info, perms_opt.as_ref(), loc);
        insp_box.append(&header.card);

        let (raw_exp, raw_lbl) = build_raw_overrides_expander(perms_opt.as_ref(), loc);

        if let Some(perms) = perms_opt {
            let perm_grid = build_permissions_grid(
                &state_c,
                &app_info,
                &perms,
                &header.ovr_badge,
                &header.reset_btn,
                &header.uninstall_btn,
                &raw_lbl,
                loc,
            );
            insp_box.append(&perm_grid);
            insp_box.append(&raw_exp);
        }
    })
}
