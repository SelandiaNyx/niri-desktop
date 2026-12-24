//! Per-display wallpaper & fit assignment card (`"wallpapers-output-assign"`).
//!
//! - **What this file owns**: `build_output_assignment_card`, async `wallpaper.json` +
//!   `niridesk-wallpaperd` persistence, `Sync All Displays`, `Independent Shuffle`, and live Niri
//!   `Refresh Displays` actions.
//! - **Explicitly does NOT own**: Single-row widget assembly (`output_row.rs`) or smart pause/mute
//!   policies (`smart_policies_card.rs`).
//! - **Fault-isolation boundary**: Headless / single-monitor environments display calm guidance
//!   banners; `read_only_mode` skips disk writes, Niri queries, and IPC dispatches cleanly.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, IpcClient, UiLocale};
use niridesk_sys::wallpaper_engine::{
    assign_distinct_shuffle_per_output, sync_active_wallpaper_to_all_outputs,
};
use niridesk_sys::{
    NiriOutput, WallpaperSelectionEntry, WallpaperdClient, WallpaperdLoadRequest,
    WallpaperdSetFitModeRequest,
};

use super::super::WallpaperDomainShared;
use super::helpers::{
    build_dropdown_wallpaper_choices, format_outputs_count_badge, format_topology_notice,
    multi_monitor_shuffle_tooltip, multi_monitor_sync_tooltip, resolve_playable_path_for_selection,
    sort_outputs_primary_first, to_wd_fit,
};
use super::output_row::{OutputRowContext, PersistOutputFn, RebuildFnSlot, build_single_output_row};
use crate::domains::{
    DomainCoordinator, build_list, build_section_card, clear_box_children, make_pill_button,
    set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::wallpapers) fn build_output_assignment_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (out_card, out_actions, out_body) = build_section_card(
        tr(
            loc,
            "多屏壁纸与适配分配",
            "Per-Display Wallpaper & Fit Assignment",
        ),
        Some(tr(
            loc,
            "动态探测当前已连接的 Niri 显示器，支持为每台显示器独立指定壁纸或缩放适配模式。",
            "Dynamically discovers connected Niri monitors so each display can override its wallpaper or fit mode.",
        )),
    );

    let count_badge = gtk4::Label::new(None);
    out_actions.append(&count_badge);

    let sync_all_btn = make_pill_button(tr(loc, "同步到全部屏幕", "Sync All Displays"), false);
    out_actions.append(&sync_all_btn);

    let indep_shuffle_btn =
        make_pill_button(tr(loc, "多屏独立随机", "Independent Shuffle"), false);
    out_actions.append(&indep_shuffle_btn);

    let refresh_btn = make_pill_button(tr(loc, "刷新显示器", "Refresh Displays"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新从 Niri 合成器读取已连接的显示器拓扑",
        "Reload connected monitors from the Niri compositor",
    )));
    out_actions.append(&refresh_btn);

    let banner_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    banner_box.add_css_class("nd-inset");
    let banner_lbl = gtk4::Label::new(None);
    banner_lbl.add_css_class("nd-caption");
    banner_lbl.set_halign(gtk4::Align::Start);
    banner_lbl.set_wrap(true);
    banner_lbl.set_xalign(0.0);
    banner_lbl.set_hexpand(true);
    banner_box.append(&banner_lbl);
    out_body.append(&banner_box);

    let outputs_list_box = build_list();
    out_body.append(&outputs_list_box);

    let live_outputs: Rc<RefCell<Vec<NiriOutput>>> =
        Rc::new(RefCell::new(sort_outputs_primary_first(
            &initial.niri_outputs,
            initial.primary_output_name.as_deref(),
        )));
    let primary_name: Rc<RefCell<Option<String>>> =
        Rc::new(RefCell::new(initial.primary_output_name.clone()));

    let persist_outputs: PersistOutputFn = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let prim_ref = Rc::clone(&primary_name);
        let coord_o = coord.clone();
        Rc::new(
            move |output_name: String,
                  pinned_sel: Option<WallpaperSelectionEntry>,
                  reload_all: bool| {
                if rt.read_only_mode {
                    return;
                }
                let (outputs_snap, full_state_snap, is_primary) = {
                    let g = sh.wp_state.borrow();
                    let is_p = prim_ref
                        .borrow()
                        .as_deref()
                        .is_none_or(|p| p == output_name);
                    (g.outputs.clone(), g.clone(), is_p)
                };
                let ctrl = Arc::clone(&rt.wallpaper_ctrl);
                let sock = rt.socket_path.clone();
                let lib_items = sh.library_items.borrow().clone();
                let coord_p = coord_o.clone();
                coord_o.spawn_scoped(
                    &rt,
                    async move {
                        let (wd_sock, save_err) = {
                            let mut guard = ctrl.lock().await;
                            guard.state_mut().outputs = outputs_snap;
                            let err = guard.save_state().err().map(|e| e.to_string());
                            (guard.wallpaperd_socket_path().to_path_buf(), err)
                        };
                        if let Some(err) = save_err {
                            return Err(err);
                        }

                        // Push live per-output update to `niridesk-wallpaperd` if running.
                        let client =
                            WallpaperdClient::new(&wd_sock).with_timeout(Duration::from_millis(600));
                        if client.ping().await.is_ok() {
                            if let Some(sel) = pinned_sel {
                                let target_path =
                                    resolve_playable_path_for_selection(&sel, &lib_items);
                                if let Some(path_str) = target_path {
                                    let eff = full_state_snap.effective_display_for_output(
                                        Some(&sel.path),
                                        Some(&output_name),
                                    );
                                    let mut req = WallpaperdLoadRequest::new(path_str);
                                    req.output = Some(output_name.clone());
                                    req.fit_mode = Some(to_wd_fit(eff.fit_mode()));
                                    req.align_x = Some(eff.clamped_align_x());
                                    req.align_y = Some(eff.clamped_align_y());
                                    req.zoom = Some(eff.clamped_zoom());
                                    req.bg_color = Some(eff.sanitized_bg_hex());
                                    req.blur_backdrop = Some(eff.blur_backdrop);
                                    req.finite_playback =
                                        Some(full_state_snap.playlist.is_finite_playback());
                                    req.volume = Some(full_state_snap.audio.volume.min(100));
                                    req.muted = Some(full_state_snap.audio.muted);
                                    if let Err(err) = client.load(req).await {
                                        tracing::warn!(%err, output = %output_name, "wallpaperd load failed");
                                    }
                                }
                            } else {
                                let eff_sel = full_state_snap
                                    .effective_selection_for_output(Some(&output_name));
                                let eff = full_state_snap.effective_display_for_output(
                                    eff_sel.map(|s| s.path.as_str()),
                                    Some(&output_name),
                                );
                                if let Err(err) = client
                                    .set_fit_mode(WallpaperdSetFitModeRequest {
                                        fit_mode: to_wd_fit(eff.fit_mode()),
                                        align_x: Some(eff.clamped_align_x()),
                                        align_y: Some(eff.clamped_align_y()),
                                        zoom: Some(eff.clamped_zoom()),
                                        bg_color: Some(eff.sanitized_bg_hex()),
                                        blur_backdrop: Some(eff.blur_backdrop),
                                        finite_playback: Some(
                                            full_state_snap.playlist.is_finite_playback(),
                                        ),
                                        output: Some(output_name.clone()),
                                    })
                                    .await
                                {
                                    tracing::warn!(%err, output = %output_name, "wallpaperd set_fit_mode failed");
                                }
                                if reload_all
                                    && let Some(global_sel) = full_state_snap.selection.as_ref()
                                    && let Some(path_str) =
                                        resolve_playable_path_for_selection(global_sel, &lib_items)
                                {
                                    let mut req = WallpaperdLoadRequest::new(path_str);
                                    req.output = Some(output_name.clone());
                                    req.fit_mode = Some(to_wd_fit(eff.fit_mode()));
                                    if let Err(err) = client.load(req).await {
                                        tracing::warn!(%err, output = %output_name, "wallpaperd reload load failed");
                                    }
                                }
                            }
                        }

                        if is_primary || reload_all {
                            let _ = tokio::time::timeout(
                                Duration::from_millis(800),
                                IpcClient::send_oneshot(
                                    &sock,
                                    DaemonRequest::WallpaperReloadDisplay,
                                ),
                            )
                            .await;
                        }
                        Ok(())
                    },
                    move |res| {
                        if let Err(err) = res {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存显示器壁纸配置失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed saving display wallpaper state: {err}")
                                }
                            };
                            coord_p.toast(&msg);
                        }
                    },
                );
            },
        )
    };

    let rebuild_slot: RebuildFnSlot = Rc::new(RefCell::new(None));

    let rebuild_outputs: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_c = coord.clone();
        let outs_ref = Rc::clone(&live_outputs);
        let prim_ref = Rc::clone(&primary_name);
        let c_badge = count_badge;
        let b_box = banner_box;
        let b_lbl = banner_lbl;
        let list_box = outputs_list_box.clone();
        let sync_btn_ref = sync_all_btn.clone();
        let shuf_btn_ref = indep_shuffle_btn.clone();
        let persist_fn = Rc::clone(&persist_outputs);
        let slot_ref = Rc::downgrade(&rebuild_slot);

        Rc::new(move || {
            clear_box_children(&list_box);

            let outs = outs_ref.borrow().clone();
            let prim = prim_ref.borrow().clone();
            let (lib_items, wp_outputs, global_sel, global_fit, cur_gal_sel) = {
                let items = sh.library_items.borrow().clone();
                let g = sh.wp_state.borrow();
                let gal_sel = sh.selected_key.borrow().clone();
                (
                    items,
                    g.outputs.clone(),
                    g.selection.clone(),
                    g.display.fit_mode(),
                    gal_sel,
                )
            };

            let has_multi_displays = outs.len() >= 2;
            sync_btn_ref.set_sensitive(has_multi_displays);
            sync_btn_ref.set_tooltip_text(Some(multi_monitor_sync_tooltip(outs.len(), loc)));
            shuf_btn_ref.set_sensitive(has_multi_displays && !lib_items.is_empty());
            shuf_btn_ref.set_tooltip_text(Some(multi_monitor_shuffle_tooltip(
                outs.len(),
                lib_items.len(),
                loc,
            )));

            let (badge_kind, badge_txt) = format_outputs_count_badge(outs.len(), loc);
            set_badge_state(&c_badge, badge_kind, &badge_txt);

            let (show_banner, banner_txt) = format_topology_notice(outs.len(), loc);
            b_box.set_visible(show_banner);
            if show_banner {
                b_lbl.set_text(banner_txt);
            }

            if outs.is_empty() {
                return;
            }

            let catalog_choices = build_dropdown_wallpaper_choices(
                &lib_items,
                &wp_outputs,
                global_sel.as_ref(),
                cur_gal_sel.as_deref(),
                loc,
            );

            let row_ctx = OutputRowContext {
                rt: &rt,
                sh: &sh,
                coord: &coord_c,
                loc,
                primary_name: prim.as_deref(),
                wp_outputs: &wp_outputs,
                global_fit,
                cur_gal_sel: cur_gal_sel.as_deref(),
                catalog_choices: &catalog_choices,
                persist_fn: &persist_fn,
                rebuild_slot: &slot_ref,
            };

            for out in &outs {
                let card = build_single_output_row(out, &row_ctx);
                list_box.append(&card);
            }
        })
    };
    *rebuild_slot.borrow_mut() = Some(Rc::clone(&rebuild_outputs));
    {
        let slot_clear = Rc::clone(&rebuild_slot);
        outputs_list_box.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    rebuild_outputs();

    // Refresh outputs list when gallery rescans, selection changes, or debounced fit settles.
    {
        let reb = Rc::clone(&rebuild_outputs);
        shared.set_outputs_refresh_hook(Rc::new(move || {
            reb();
        }));
    }
    {
        let reb = Rc::clone(&rebuild_outputs);
        shared.on_selection_changed(Rc::new(move || {
            reb();
        }));
    }
    {
        let reb = Rc::clone(&rebuild_outputs);
        shared.on_display_fit_changed(Rc::new(move || {
            reb();
        }));
    }

    // Wire `Sync All Displays` quick action
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_s = coord.clone();
        let outs_ref = Rc::clone(&live_outputs);
        let reb = Rc::clone(&rebuild_outputs);
        sync_all_btn.connect_clicked(move |btn| {
            let out_names: Vec<String> = outs_ref.borrow().iter().map(|o| o.name.clone()).collect();
            if out_names.len() < 2 {
                return;
            }
            let cleared = {
                let mut g = sh.wp_state.borrow_mut();
                sync_active_wallpaper_to_all_outputs(&mut g, &out_names)
            };
            reb();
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
            let btn_done = btn.clone();
            let outs_done = Rc::clone(&outs_ref);
            let coord_done = coord_s.clone();
            btn.set_sensitive(false);
            coord_s.spawn_scoped(
                &rt,
                async move {
                    let (wd_sock, save_err) = {
                        let mut guard = ctrl.lock().await;
                        guard.state_mut().outputs = outputs_snap;
                        let err = guard.save_state().err().map(|e| e.to_string());
                        (guard.wallpaperd_socket_path().to_path_buf(), err)
                    };
                    if let Some(err) = save_err {
                        return Err(err);
                    }
                    if let Some(global_sel) = full_state_snap.selection.as_ref()
                        && let Some(path_str) =
                            resolve_playable_path_for_selection(global_sel, &lib_items)
                    {
                        let client =
                            WallpaperdClient::new(&wd_sock).with_timeout(Duration::from_millis(600));
                        if client.ping().await.is_ok() {
                            for out_name in &out_names {
                                let eff = full_state_snap.effective_display_for_output(
                                    Some(&global_sel.path),
                                    Some(out_name),
                                );
                                let mut req = WallpaperdLoadRequest::new(path_str.clone());
                                req.output = Some(out_name.clone());
                                req.fit_mode = Some(to_wd_fit(eff.fit_mode()));
                                req.align_x = Some(eff.clamped_align_x());
                                req.align_y = Some(eff.clamped_align_y());
                                req.zoom = Some(eff.clamped_zoom());
                                req.bg_color = Some(eff.sanitized_bg_hex());
                                req.blur_backdrop = Some(eff.blur_backdrop);
                                if let Err(err) = client.load(req).await {
                                    tracing::warn!(%err, output = %out_name, "wallpaperd sync load failed");
                                }
                            }
                        }
                    }
                    let _ = tokio::time::timeout(
                        Duration::from_millis(800),
                        IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                    )
                    .await;
                    Ok::<usize, String>(cleared)
                },
                move |res| {
                    btn_done.set_sensitive(outs_done.borrow().len() >= 2);
                    match res {
                        Ok(_) => coord_done.toast(tr(
                            loc,
                            "已将当前全局壁纸同步到全部屏幕。",
                            "Synced active global wallpaper to all displays.",
                        )),
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("同步多屏壁纸失败：{err}"),
                                UiLocale::EnUs => format!("Failed syncing displays: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Wire `Independent Shuffle` quick action
    {
        let rt = runtime.clone();
        let sh = shared.clone();
        let coord_i = coord.clone();
        let outs_ref = Rc::clone(&live_outputs);
        let reb = Rc::clone(&rebuild_outputs);
        indep_shuffle_btn.connect_clicked(move |btn| {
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
            reb();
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
            let btn_done = btn.clone();
            let outs_done = Rc::clone(&outs_ref);
            let sh_done = sh.clone();
            let coord_done = coord_i.clone();
            btn.set_sensitive(false);
            coord_i.spawn_scoped(
                &rt,
                async move {
                    let (wd_sock, save_err) = {
                        let mut guard = ctrl.lock().await;
                        guard.state_mut().outputs = outputs_snap;
                        let err = guard.save_state().err().map(|e| e.to_string());
                        (guard.wallpaperd_socket_path().to_path_buf(), err)
                    };
                    if let Some(err) = save_err {
                        return Err(err);
                    }
                    let client =
                        WallpaperdClient::new(&wd_sock).with_timeout(Duration::from_millis(600));
                    if client.ping().await.is_ok() {
                        for (out_name, _) in &assigned {
                            if let Some(sel) = full_state_snap
                                .output_override(out_name)
                                .and_then(|o| o.selection.as_ref())
                                && let Some(path_str) =
                                    resolve_playable_path_for_selection(sel, &lib_items)
                            {
                                let eff = full_state_snap.effective_display_for_output(
                                    Some(&sel.path),
                                    Some(out_name),
                                );
                                let mut req = WallpaperdLoadRequest::new(path_str);
                                req.output = Some(out_name.clone());
                                req.fit_mode = Some(to_wd_fit(eff.fit_mode()));
                                req.align_x = Some(eff.clamped_align_x());
                                req.align_y = Some(eff.clamped_align_y());
                                req.zoom = Some(eff.clamped_zoom());
                                req.bg_color = Some(eff.sanitized_bg_hex());
                                req.blur_backdrop = Some(eff.blur_backdrop);
                                if let Err(err) = client.load(req).await {
                                    tracing::warn!(%err, output = %out_name, "wallpaperd independent shuffle load failed");
                                }
                            }
                        }
                    }
                    let _ = tokio::time::timeout(
                        Duration::from_millis(800),
                        IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                    )
                    .await;
                    Ok::<(), String>(())
                },
                move |res| {
                    btn_done.set_sensitive(
                        outs_done.borrow().len() >= 2 && !sh_done.library_items.borrow().is_empty(),
                    );
                    match res {
                        Ok(()) => coord_done.toast(tr(
                            loc,
                            "已为每台显示器独立随机分配壁纸。",
                            "Assigned distinct random wallpapers to each display.",
                        )),
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("多屏随机分配失败：{err}"),
                                UiLocale::EnUs => format!("Failed shuffling displays: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    // Wire `Refresh Displays` button (live Niri IPC query)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let outs_ref = Rc::clone(&live_outputs);
        let prim_ref = Rc::clone(&primary_name);
        let reb = Rc::clone(&rebuild_outputs);

        refresh_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || rt.niri.is_none() {
                reb();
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
            let btn_done = btn.clone();
            let outs_done = Rc::clone(&outs_ref);
            let prim_done = Rc::clone(&prim_ref);
            let reb_done = Rc::clone(&reb);
            let coord_done = coord_c.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let outs_map =
                        tokio::time::timeout(Duration::from_millis(900), niri.outputs())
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
                        .and_then(|ws| ws.output.clone());
                    let outs: Vec<NiriOutput> = outs_map.into_values().collect();
                    Some((outs, focused))
                },
                move |res| {
                    btn_done.set_sensitive(true);
                    if let Some((outs, focused)) = res {
                        let p = focused.or_else(|| outs.first().map(|o| o.name.clone()));
                        *prim_done.borrow_mut() = p.clone();
                        *outs_done.borrow_mut() = sort_outputs_primary_first(&outs, p.as_deref());
                        reb_done();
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

    out_card
}
