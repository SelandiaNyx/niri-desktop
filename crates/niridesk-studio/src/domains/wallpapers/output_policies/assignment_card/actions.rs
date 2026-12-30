//! Operations on the visible wallpaper draft. Bulk actions only edit
//! enabled connectors and always leave offline rules and geometry intact.
//! The common editor commits the reviewed layout through the Shell.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::wallpaper_engine::{
    assign_distinct_shuffle_per_output, sync_active_wallpaper_to_all_outputs,
};
use niridesk_sys::{NiriOutput, WallpaperKind};

use super::super::super::{Change, WallpaperDomainShared};
use super::super::helpers::sort_outputs_primary_first;
use super::super::output_row::WeakRebuildFnSlot;
use super::copy_and_sanitize::{
    format_shuffle_displays_error, format_sync_displays_error, is_safe_output_name,
};
use super::persist::checked_outputs;
use super::weak_widgets::invoke_rebuild;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) struct ActionWiringContext<'a> {
    pub runtime: &'a StudioRuntime,
    pub shared: &'a WallpaperDomainShared,
    pub coord: &'a DomainCoordinator,
    pub live_outputs: &'a Rc<RefCell<Vec<NiriOutput>>>,
    pub primary_name: &'a Rc<RefCell<Option<String>>>,
    pub rebuild_slot: &'a WeakRebuildFnSlot,
    pub loc: UiLocale,
}


pub(super) fn wire_sync_all_button(btn: &gtk4::Button, ctx: &ActionWiringContext<'_>) {
    let sh = ctx.shared.clone();
    let coord = ctx.coord.clone();
    let outputs = Rc::clone(ctx.live_outputs);
    let slot = ctx.rebuild_slot.clone();
    let loc = ctx.loc;
    btn.connect_clicked(move |_| {
        if !sh.current_editor() { return; }
        let names: Vec<_> = outputs.borrow().iter().map(|o| o.name.clone()).collect();
        if names.is_empty() {return;}
        if sh.wp_state.borrow().selection.is_none() {
            coord.toast(&format_sync_displays_error(tr(loc,
                "请先在画廊选择全局壁纸。","Choose a global wallpaper in the gallery first."),loc));
            return;
        }
        let cleared = sync_active_wallpaper_to_all_outputs(&mut sh.wp_state.borrow_mut(), &names);
        if cleared > 0 {
            sh.changed(Change::Layout);
            invoke_rebuild(&slot);
        } else {
            coord.toast(tr(loc,"已连接的屏幕均跟随全局壁纸。","Connected displays already follow the global wallpaper."));
        }
    });
}

pub(super) fn wire_independent_shuffle_button(btn: &gtk4::Button, ctx: &ActionWiringContext<'_>) {
    let sh = ctx.shared.clone();
    let coord = ctx.coord.clone();
    let outputs = Rc::clone(ctx.live_outputs);
    let slot = ctx.rebuild_slot.clone();
    let loc = ctx.loc;
    btn.connect_clicked(move |_| {
        if !sh.current_editor() { return; }
        let names: Vec<_> = outputs.borrow().iter().map(|o| o.name.clone()).collect();
        if names.len() < 2 {return;}
        let items = sh.library_items.borrow().iter()
            .filter(|item| matches!(item.kind, WallpaperKind::Image|WallpaperKind::Video))
            .cloned().collect::<Vec<_>>();
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |time| time.as_nanos() as u64) | 1;
        let mut draft = sh.wp_state.borrow().clone();
        let assignments = assign_distinct_shuffle_per_output(&mut draft,&names,&items,seed);
        if assignments.len() != names.len() {
            coord.toast(&format_shuffle_displays_error(tr(loc,
                "没有足够的可用图片或视频。","Not enough usable images or videos."), loc));
            return;
        }
        *sh.wp_state.borrow_mut() = draft;
        sh.changed(Change::Layout);
        invoke_rebuild(&slot);
    });
}

pub(super) fn wire_refresh_displays_button(btn: &gtk4::Button, ctx: &ActionWiringContext<'_>) {
    let rt = ctx.runtime.clone();
    let coord_c = ctx.coord.clone();
    let outs_ref = Rc::clone(ctx.live_outputs);
    let prim_ref = Rc::clone(ctx.primary_name);
    let slot_ref = ctx.rebuild_slot.clone();
    let loc = ctx.loc;

    btn.connect_clicked(move |btn| {
        if rt.read_only_mode || rt.niri.is_none() {
            invoke_rebuild(&slot_ref);
            coord_c.toast(tr(
                loc,
                "已刷新当前显示器配置列表。",
                "Refreshed display output list.",
            ));
            return;
        }
        let Some(niri) = rt.niri.clone() else {
            return;
        };
        btn.set_sensitive(false);
        let btn_done = btn.downgrade();
        let outs_done = Rc::clone(&outs_ref);
        let prim_done = Rc::clone(&prim_ref);
        let slot_done = slot_ref.clone();
        let coord_done = coord_c.clone();

        coord_c.spawn_scoped(
            &rt,
            async move {
                let outs_map = tokio::time::timeout(Duration::from_millis(900), niri.outputs())
                    .await
                    .ok()
                    .and_then(Result::ok)?;
                let workspaces =
                    tokio::time::timeout(Duration::from_millis(500), niri.workspaces())
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .unwrap_or_default();
                let focused = workspaces
                    .iter()
                    .find(|ws| ws.is_focused)
                    .or_else(|| workspaces.iter().find(|ws| ws.is_active))
                    .and_then(|ws| ws.output.clone())
                    .filter(|name| is_safe_output_name(name));
                let outs = checked_outputs(outs_map.into_values())?;
                Some((outs, focused))
            },
            move |res| {
                if let Some(b) = btn_done.upgrade() {
                    b.set_sensitive(true);
                } else { return; }
                if let Some((outs, focused)) = res {
                    let p = focused.filter(|name| outs.iter().any(|o| &o.name == name));
                    *prim_done.borrow_mut() = p.clone();
                    *outs_done.borrow_mut() = sort_outputs_primary_first(&outs, p.as_deref());
                    invoke_rebuild(&slot_done);
                    coord_done.toast(tr(
                        loc,
                        "显示器列表已更新。",
                        "Display list updated.",
                    ));
                } else {
                    coord_done.toast(tr(
                        loc,
                        "未能连接 Niri 显示器接口，保留当前列表。",
                        "Could not query Niri outputs; kept existing list.",
                    ));
                }
            },
        );
    });
}
