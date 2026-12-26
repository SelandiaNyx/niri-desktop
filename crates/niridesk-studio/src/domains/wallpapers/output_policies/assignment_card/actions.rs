//! Toolbar action wiring (`Sync All Displays`, `Independent Shuffle`, `Refresh Displays`) for
//! `"wallpapers-output-assign"`.
//!
//! - **What this file owns**: `wire_sync_all_button`, `wire_independent_shuffle_button`, and
//!   `wire_refresh_displays_button`.
//! - **Explicitly does NOT own**: Section card layout (`mod.rs`), row widget assembly
//!   (`output_row.rs`), or low-level request building (`persist.rs`).
//! - **Fault-isolation boundary**: All button callbacks capture only weak rebuild slots and weak
//!   button references for async completion, avoiding GTK reference cycles and stale updates after
//!   destruction.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::wallpaper_engine::{
    assign_distinct_shuffle_per_output, sync_active_wallpaper_to_all_outputs,
};
use niridesk_sys::{NiriOutput, WallpaperdClient};

use super::super::super::WallpaperDomainShared;
use super::super::helpers::{resolve_playable_path_for_selection, sort_outputs_primary_first};
use super::super::output_row::WeakRebuildFnSlot;
use super::copy_and_sanitize::{
    ASSIGNMENT_LOG_TOKEN_MAX_CHARS, format_shuffle_displays_error, format_sync_displays_error,
    is_safe_output_name, sanitize_assignment_display_text,
};
use super::persist::{build_validated_load_request, notify_daemon_reload, save_outputs_state};
use super::weak_widgets::invoke_rebuild;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

/// Shared references bundled to keep button wiring signatures concise.
pub(super) struct ActionWiringContext<'a> {
    pub runtime: &'a StudioRuntime,
    pub shared: &'a WallpaperDomainShared,
    pub coord: &'a DomainCoordinator,
    pub live_outputs: &'a Rc<RefCell<Vec<NiriOutput>>>,
    pub primary_name: &'a Rc<RefCell<Option<String>>>,
    pub rebuild_slot: &'a WeakRebuildFnSlot,
    pub loc: UiLocale,
}

/// Wires the `Sync All Displays` quick action button.
pub(super) fn wire_sync_all_button(btn: &gtk4::Button, ctx: &ActionWiringContext<'_>) {
    let rt = ctx.runtime.clone();
    let sh = ctx.shared.clone();
    let coord_s = ctx.coord.clone();
    let outs_ref = Rc::clone(ctx.live_outputs);
    let slot_ref = ctx.rebuild_slot.clone();
    let loc = ctx.loc;

    btn.connect_clicked(move |btn| {
        let out_names: Vec<String> = outs_ref.borrow().iter().map(|o| o.name.clone()).collect();
        if out_names.len() < 2 {
            return;
        }
        let cleared = {
            let mut g = sh.wp_state.borrow_mut();
            sync_active_wallpaper_to_all_outputs(&mut g, &out_names)
        };
        invoke_rebuild(&slot_ref);
        if rt.read_only_mode {
            coord_s.toast(tr(
                loc,
                "预览模式：已验证同步当前壁纸到全部屏幕。",
                "Preview mode: synced active wallpaper across all displays.",
            ));
            return;
        }
        let (outputs_snap, full_state_snap) = {
            let g = sh.wp_state.borrow();
            (g.outputs.clone(), g.clone())
        };
        let lib_items = sh.library_items.borrow().clone();
        let ctrl = Arc::clone(&rt.wallpaper_ctrl);
        let sock = rt.socket_path.clone();
        let btn_done = btn.downgrade();
        let outs_done = Rc::clone(&outs_ref);
        let coord_done = coord_s.clone();
        btn.set_sensitive(false);
        coord_s.spawn_scoped(
            &rt,
            async move {
                let wd_sock = save_outputs_state(&ctrl, outputs_snap).await?;
                if let Some(global_sel) = full_state_snap.selection.as_ref() {
                    let sel_bg = global_sel.clone();
                    let path_opt = tokio::task::spawn_blocking(move || {
                        resolve_playable_path_for_selection(&sel_bg, &lib_items)
                    })
                    .await
                    .unwrap_or_else(|err| {
                        tracing::warn!(%err, "wallpaper sync path resolve task failed");
                        None
                    });
                    if let Some(path_str) = path_opt {
                        let client = WallpaperdClient::new(&wd_sock)
                            .with_timeout(Duration::from_millis(600));
                        if client.ping().await.is_ok() {
                            for out_name in &out_names {
                                let safe_out = sanitize_assignment_display_text(
                                    out_name,
                                    ASSIGNMENT_LOG_TOKEN_MAX_CHARS,
                                );
                                let eff = full_state_snap.effective_display_for_output(
                                    Some(&global_sel.path),
                                    Some(out_name),
                                );
                                if let Some(req) = build_validated_load_request(
                                    out_name,
                                    path_str.clone(),
                                    &eff,
                                    None,
                                ) {
                                    if let Err(err) = client.load(req).await {
                                        tracing::warn!(%err, output = %safe_out, "wallpaperd sync load failed");
                                    }
                                } else {
                                    tracing::warn!(output = %safe_out, "skipped wallpaperd sync load due to invalid output or path");
                                }
                            }
                        }
                    }
                }
                notify_daemon_reload(&sock).await;
                Ok::<usize, String>(cleared)
            },
            move |res| {
                if let Some(b) = btn_done.upgrade() {
                    b.set_sensitive(outs_done.borrow().len() >= 2);
                }
                match res {
                    Ok(_) => coord_done.toast(tr(
                        loc,
                        "已将当前全局壁纸同步到全部屏幕。",
                        "Synced active global wallpaper to all displays.",
                    )),
                    Err(err) => {
                        let msg = format_sync_displays_error(&err, loc);
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}

/// Wires the `Independent Shuffle` quick action button.
pub(super) fn wire_independent_shuffle_button(btn: &gtk4::Button, ctx: &ActionWiringContext<'_>) {
    let rt = ctx.runtime.clone();
    let sh = ctx.shared.clone();
    let coord_i = ctx.coord.clone();
    let outs_ref = Rc::clone(ctx.live_outputs);
    let slot_ref = ctx.rebuild_slot.clone();
    let loc = ctx.loc;

    btn.connect_clicked(move |btn| {
        let out_names: Vec<String> = outs_ref.borrow().iter().map(|o| o.name.clone()).collect();
        let lib_items = sh.library_items.borrow().clone();
        if out_names.len() < 2 || lib_items.is_empty() {
            return;
        }
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
            | 1;
        let assigned = {
            let mut g = sh.wp_state.borrow_mut();
            assign_distinct_shuffle_per_output(&mut g, &out_names, &lib_items, seed)
        };
        if assigned.is_empty() {
            return;
        }
        invoke_rebuild(&slot_ref);
        if rt.read_only_mode {
            coord_i.toast(tr(
                loc,
                "预览模式：已验证为每台屏幕分配不同随机壁纸。",
                "Preview mode: verified distinct random wallpaper per display.",
            ));
            return;
        }
        let (outputs_snap, full_state_snap) = {
            let g = sh.wp_state.borrow();
            (g.outputs.clone(), g.clone())
        };
        let ctrl = Arc::clone(&rt.wallpaper_ctrl);
        let sock = rt.socket_path.clone();
        let btn_done = btn.downgrade();
        let outs_done = Rc::clone(&outs_ref);
        let sh_done = sh.clone();
        let coord_done = coord_i.clone();
        btn.set_sensitive(false);
        coord_i.spawn_scoped(
            &rt,
            async move {
                let wd_sock = save_outputs_state(&ctrl, outputs_snap).await?;
                let client =
                    WallpaperdClient::new(&wd_sock).with_timeout(Duration::from_millis(600));
                if client.ping().await.is_ok() {
                    let pending_sels: Vec<(String, niridesk_sys::WallpaperSelectionEntry)> =
                        assigned
                            .iter()
                            .filter_map(|(out_name, _)| {
                                full_state_snap
                                    .output_override(out_name)
                                    .and_then(|o| o.selection.as_ref())
                                    .map(|sel| (out_name.clone(), sel.clone()))
                            })
                            .collect();
                    let resolved_paths = tokio::task::spawn_blocking(move || {
                        pending_sels
                            .into_iter()
                            .filter_map(|(out_name, sel)| {
                                let path_str =
                                    resolve_playable_path_for_selection(&sel, &lib_items)?;
                                Some((out_name, sel.path, path_str))
                            })
                            .collect::<Vec<_>>()
                    })
                    .await
                    .unwrap_or_else(|err| {
                        tracing::warn!(%err, "wallpaper shuffle path resolve task failed");
                        Vec::new()
                    });
                    for (out_name, sel_path, path_str) in resolved_paths {
                        let safe_out = sanitize_assignment_display_text(
                            &out_name,
                            ASSIGNMENT_LOG_TOKEN_MAX_CHARS,
                        );
                        let eff = full_state_snap
                            .effective_display_for_output(Some(&sel_path), Some(&out_name));
                        if let Some(req) =
                            build_validated_load_request(&out_name, path_str, &eff, None)
                        {
                            if let Err(err) = client.load(req).await {
                                tracing::warn!(%err, output = %safe_out, "wallpaperd independent shuffle load failed");
                            }
                        } else {
                            tracing::warn!(output = %safe_out, "skipped wallpaperd shuffle load due to invalid output or path");
                        }
                    }
                }
                notify_daemon_reload(&sock).await;
                Ok::<(), String>(())
            },
            move |res| {
                if let Some(b) = btn_done.upgrade() {
                    b.set_sensitive(
                        outs_done.borrow().len() >= 2 && !sh_done.library_items.borrow().is_empty(),
                    );
                }
                match res {
                    Ok(()) => coord_done.toast(tr(
                        loc,
                        "已为每台显示器独立随机分配壁纸。",
                        "Assigned distinct random wallpapers to each display.",
                    )),
                    Err(err) => {
                        let msg = format_shuffle_displays_error(&err, loc);
                        coord_done.toast(&msg);
                    }
                }
            },
        );
    });
}

/// Wires the `Refresh Displays` button to query live Niri outputs and workspaces.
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
                let outs: Vec<NiriOutput> = outs_map
                    .into_values()
                    .filter(|o| is_safe_output_name(&o.name))
                    .collect();
                Some((outs, focused))
            },
            move |res| {
                if let Some(b) = btn_done.upgrade() {
                    b.set_sensitive(true);
                }
                if let Some((outs, focused)) = res {
                    let p = focused.or_else(|| outs.first().map(|o| o.name.clone()));
                    *prim_done.borrow_mut() = p.clone();
                    *outs_done.borrow_mut() = sort_outputs_primary_first(&outs, p.as_deref());
                    invoke_rebuild(&slot_done);
                    coord_done.toast(tr(
                        loc,
                        "已同步最新 Niri 显示器列表。",
                        "Synchronized live Niri monitor topology.",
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
