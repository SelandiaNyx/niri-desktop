//! Domain 2 Submodule (Sub-tab 4 `"outputs-policies"`) — Dynamic Per-Output Display Wallpaper &
//! Fit Assignment + Smart Fullscreen Occlusion Pause & Gaming/Audio Mute Policies
//! (`wallpapers-output-assign` + `wallpapers-smart-policies`).
//!
//! - **What this file owns**:
//!   - Card `"wallpapers-output-assign"`: Dynamically enumerates connected Niri outputs
//!     (`initial.niri_outputs`, refreshable live via `runtime.niri.outputs()`) with zero
//!     hardcoded connector names (`DP-*` / `eDP-*` / `HDMI-*`), clean single-monitor and headless
//!     graceful notices, per-monitor wallpaper pin dropdown (`Follow Global` or any library item),
//!     `Use Gallery Selection` quick button, and per-monitor `WallpaperFitMode` override pills.
//!   - Card `"wallpapers-smart-policies"`: Manual wallpaper pause/freeze toggle, fullscreen/maximized
//!     window occlusion auto-pause (`pause_fullscreen`), PipeWire other-app audio smart mute
//!     (`auto_mute`), and Gaming Mode wallpaper pause/mute toggles (`performance.json`).
//! - **Explicitly does NOT own**: Gallery grid (`gallery.rs`), scene `project.json` editor
//!   (`scene_controls.rs`), or playlist queue (`playlist_schedule.rs`).
//! - **Fault-isolation & safety boundaries**: Hardware make/model/connector names and DropDown
//!   wallpaper titles carry `.nyx-user-content` so strict single-language copy auditing remains 100%
//!   pure; `read_only_mode` skips disk writes, Niri queries, and IPC dispatches cleanly.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::{DaemonRequest, IpcClient, UiLocale};
use selandia_sys::apps_and_store::MigratedPerformanceState;
use selandia_sys::db::state_root_dir;
use selandia_sys::wallpaper_engine::{
    assign_distinct_shuffle_per_output, sync_active_wallpaper_to_all_outputs,
};
use selandia_sys::{
    NiriOutput, WallpaperFitMode, WallpaperItem, WallpaperKind, WallpaperOutputOverride,
    WallpaperSelectionEntry, WallpaperdClient, WallpaperdFitMode, WallpaperdLoadRequest,
    WallpaperdSetFitModeRequest,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_section_card, clear_box_children, configure_ellipsize,
    make_pill_button, safe_icon, set_badge_state, set_pill_active, set_pointer,
};
use crate::i18n_helpers::localize_wallpaper_title;
use crate::runtime::{StudioInitialData, StudioRuntime, write_json_atomic};

use super::{
    WallpaperDomainShared, build_toggle_subcard, fit_mode_label, set_flow_children_unfocusable,
};

const MAX_OUTPUT_DROPDOWN_ITEMS: usize = 200;

pub(super) fn build_output_assignment_card(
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
    banner_box.add_css_class("nyx-subcard");
    let banner_lbl = gtk4::Label::new(None);
    banner_lbl.add_css_class("nyx-caption");
    banner_lbl.set_halign(gtk4::Align::Start);
    banner_lbl.set_wrap(true);
    banner_lbl.set_xalign(0.0);
    banner_lbl.set_hexpand(true);
    banner_box.append(&banner_lbl);
    out_body.append(&banner_box);

    let outputs_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    outputs_list_box.set_hexpand(true);
    out_body.append(&outputs_list_box);

    let live_outputs: Rc<RefCell<Vec<NiriOutput>>> =
        Rc::new(RefCell::new(sort_outputs_primary_first(
            &initial.niri_outputs,
            initial.primary_output_name.as_deref(),
        )));
    let primary_name: Rc<RefCell<Option<String>>> =
        Rc::new(RefCell::new(initial.primary_output_name.clone()));

    let persist_outputs: Rc<dyn Fn(String, Option<WallpaperSelectionEntry>, bool)> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let prim_ref = Rc::clone(&primary_name);
        let coord_o = coord.clone();
        Rc::new(
            move |output_name: String, pinned_sel: Option<WallpaperSelectionEntry>, reload_all: bool| {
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

                        // Push live per-output update to `selandia-wallpaperd` if running.
                        let client =
                            WallpaperdClient::new(&wd_sock).with_timeout(Duration::from_millis(600));
                        if client.ping().await.is_ok() {
                            if let Some(sel) = pinned_sel {
                                let target_path = resolve_playable_path_for_selection(&sel, &lib_items);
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
                                let eff_sel =
                                    full_state_snap.effective_selection_for_output(Some(&output_name));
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
                                IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                            )
                            .await;
                        }
                        Ok(())
                    },
                    move |res| {
                        if let Err(err) = res {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("保存显示器壁纸配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed saving display wallpaper state: {err}"),
                            };
                            coord_p.toast(&msg);
                        }
                    },
                );
            },
        )
    };

    type RebuildSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let rebuild_slot: RebuildSlot = Rc::new(RefCell::new(None));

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

            for out in outs {
                let is_prim = prim.as_deref().is_some_and(|p| p == out.name);
                let ov: Option<&WallpaperOutputOverride> = wp_outputs.get(&out.name);
                let pinned_path = ov
                    .and_then(|o| o.selection.as_ref())
                    .map(|s| s.path.as_str())
                    .filter(|s| !s.trim().is_empty());
                let fit_override = ov.and_then(WallpaperOutputOverride::parsed_fit_mode);

                let card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
                card.add_css_class("nyx-subcard");
                card.set_hexpand(true);

                // Top header: Monitor connector, hardware resolution/scale, and assignment status
                let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let icon = safe_icon(Some("video-display-symbolic"), "preferences-desktop-display-symbolic");
                let hw_desc = format_output_hardware_summary(&out);
                let hw_lbl = gtk4::Label::new(Some(&hw_desc));
                hw_lbl.add_css_class("nyx-nav-title");
                hw_lbl.add_css_class("nyx-user-content");
                hw_lbl.set_halign(gtk4::Align::Start);
                hw_lbl.set_hexpand(true);
                configure_ellipsize(&hw_lbl, 46);
                hw_lbl.set_tooltip_text(Some(&hw_desc));

                hdr.append(&icon);
                hdr.append(&hw_lbl);

                if is_prim {
                    let prim_badge = gtk4::Label::new(None);
                    set_badge_state(&prim_badge, BadgeKind::Accent, tr(loc, "主屏幕", "Primary"));
                    hdr.append(&prim_badge);
                }

                let assign_badge = gtk4::Label::new(None);
                let (akind, atxt) = if pinned_path.is_some() {
                    (BadgeKind::Ok, tr(loc, "独立壁纸", "Pinned"))
                } else {
                    (BadgeKind::Neutral, tr(loc, "跟随全局", "Following Global"))
                };
                set_badge_state(&assign_badge, akind, atxt);
                hdr.append(&assign_badge);

                let fit_badge = gtk4::Label::new(None);
                let effective_fit_txt = match fit_override {
                    Some(m) => fit_mode_label(m, loc),
                    None => fit_mode_label(global_fit, loc),
                };
                set_badge_state(
                    &fit_badge,
                    if fit_override.is_some() {
                        BadgeKind::Accent
                    } else {
                        BadgeKind::Neutral
                    },
                    effective_fit_txt,
                );
                hdr.append(&fit_badge);
                card.append(&hdr);

                // Wallpaper assignment dropdown + quick buttons
                let assign_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let assign_lbl = gtk4::Label::new(Some(tr(loc, "分配壁纸", "Wallpaper")));
                assign_lbl.add_css_class("nyx-caption");

                let labels: Vec<&str> = catalog_choices.iter().map(|(_, lbl, _)| lbl.as_str()).collect();
                let str_list = gtk4::StringList::new(&labels);
                let dropdown = gtk4::DropDown::new(Some(str_list), gtk4::Expression::NONE);
                dropdown.add_css_class("nyx-user-content");
                dropdown.set_hexpand(true);
                let active_idx = pinned_path
                    .and_then(|pk| catalog_choices.iter().position(|(k, _, _)| k.as_deref() == Some(pk)))
                    .unwrap_or(0);
                dropdown.set_selected(active_idx as u32);
                set_pointer(&dropdown);

                let use_sel_btn =
                    gtk4::Button::with_label(tr(loc, "设为画廊选中", "Use Selected"));
                use_sel_btn.add_css_class("nyx-pill-btn");
                use_sel_btn.set_sensitive(cur_gal_sel.is_some());
                use_sel_btn.set_tooltip_text(Some(tr(
                    loc,
                    "将画廊当前选中的壁纸分配给此显示器",
                    "Pin the currently selected gallery wallpaper to this display",
                )));
                set_pointer(&use_sel_btn);

                let reset_out_btn = gtk4::Button::with_label(tr(loc, "恢复全局", "Follow Global"));
                reset_out_btn.add_css_class("nyx-pill-btn");
                reset_out_btn.set_sensitive(pinned_path.is_some() || fit_override.is_some());
                set_pointer(&reset_out_btn);

                assign_row.append(&assign_lbl);
                assign_row.append(&dropdown);
                assign_row.append(&use_sel_btn);
                assign_row.append(&reset_out_btn);
                card.append(&assign_row);

                // Per-display fit mode pills
                let fit_flow = gtk4::FlowBox::builder()
                    .selection_mode(gtk4::SelectionMode::None)
                    .min_children_per_line(1)
                    .max_children_per_line(7)
                    .column_spacing(6)
                    .row_spacing(6)
                    .homogeneous(false)
                    .hexpand(true)
                    .build();
                let fit_hdr = gtk4::Label::new(Some(tr(loc, "显示器适配", "Display Fit")));
                fit_hdr.add_css_class("nyx-caption");
                fit_flow.insert(&fit_hdr, -1);

                let fit_choices: [(Option<WallpaperFitMode>, &str); 6] = [
                    (None, tr(loc, "跟随全局", "Global")),
                    (
                        Some(WallpaperFitMode::Auto),
                        fit_mode_label(WallpaperFitMode::Auto, loc),
                    ),
                    (
                        Some(WallpaperFitMode::Contain),
                        fit_mode_label(WallpaperFitMode::Contain, loc),
                    ),
                    (
                        Some(WallpaperFitMode::Cover),
                        fit_mode_label(WallpaperFitMode::Cover, loc),
                    ),
                    (
                        Some(WallpaperFitMode::Stretch),
                        fit_mode_label(WallpaperFitMode::Stretch, loc),
                    ),
                    (
                        Some(WallpaperFitMode::Center),
                        fit_mode_label(WallpaperFitMode::Center, loc),
                    ),
                ];
                type FitModeButtons = Rc<RefCell<Vec<(Option<WallpaperFitMode>, gtk4::Button)>>>;
                let fit_btns: FitModeButtons = Rc::new(RefCell::new(Vec::new()));
                for (opt, lbl) in fit_choices {
                    let b = make_pill_button(lbl, opt == fit_override);
                    fit_flow.insert(&b, -1);
                    fit_btns.borrow_mut().push((opt, b));
                }
                set_flow_children_unfocusable(&fit_flow);
                card.append(&fit_flow);

                // Wire Dropdown change (`set_selected` already ran before connecting this signal)
                {
                    let sh_dd = sh.clone();
                    let rt_dd = rt.clone();
                    let coord_dd = coord_c.clone();
                    let out_name_dd = out.name.clone();
                    let choices_dd = catalog_choices.clone();
                    let persist_dd = Rc::clone(&persist_fn);
                    let slot_dd = slot_ref.clone();
                    dropdown.connect_selected_notify(move |dd| {
                        let sel_idx = dd.selected() as usize;
                        let Some((key_opt, _, entry_opt)) = choices_dd.get(sel_idx) else {
                            return;
                        };
                        sh_dd
                            .wp_state
                            .borrow_mut()
                            .set_output_wallpaper(&out_name_dd, entry_opt.clone());
                        if rt_dd.read_only_mode {
                            coord_dd.toast(tr(
                                loc,
                                "预览模式：已验证显示器独立壁纸分配。",
                                "Preview mode: display wallpaper assignment verified.",
                            ));
                        } else {
                            persist_dd(out_name_dd.clone(), entry_opt.clone(), key_opt.is_none());
                            coord_dd.toast(if key_opt.is_some() {
                                tr(loc, "已为该显示器指定独立壁纸。", "Pinned wallpaper to display.")
                            } else {
                                tr(loc, "已恢复该显示器跟随全局壁纸。", "Display now follows global wallpaper.")
                            });
                        }
                        if let Some(slot) = slot_dd.upgrade()
                            && let Some(ref f) = *slot.borrow()
                        {
                            f();
                        }
                    });
                }

                // Wire `Use Selected` quick button
                {
                    let sh_s = sh.clone();
                    let rt_s = rt.clone();
                    let coord_s = coord_c.clone();
                    let out_name_s = out.name.clone();
                    let persist_s = Rc::clone(&persist_fn);
                    let slot_s = slot_ref.clone();
                    use_sel_btn.connect_clicked(move |_| {
                        let Some(key) = sh_s.selected_key.borrow().clone() else {
                            return;
                        };
                        let item_opt = sh_s
                            .library_items
                            .borrow()
                            .iter()
                            .find(|i| i.canonical_key == key || i.media_path.to_string_lossy() == key)
                            .cloned();
                        let entry = WallpaperSelectionEntry {
                            path: key,
                            mode: if item_opt
                                .as_ref()
                                .is_some_and(|i| i.kind == WallpaperKind::Image)
                            {
                                "preview".to_string()
                            } else {
                                "live".to_string()
                            },
                            fallback: item_opt
                                .as_ref()
                                .and_then(|i| i.effective_preview_image())
                                .map(|p| p.display().to_string()),
                        };
                        sh_s.wp_state
                            .borrow_mut()
                            .set_output_wallpaper(&out_name_s, Some(entry.clone()));
                        if rt_s.read_only_mode {
                            coord_s.toast(tr(
                                loc,
                                "预览模式：已验证分配画廊选中壁纸。",
                                "Preview mode: gallery wallpaper assignment verified.",
                            ));
                        } else {
                            persist_s(out_name_s.clone(), Some(entry), false);
                            coord_s.toast(tr(
                                loc,
                                "已将画廊选中的壁纸分配给该显示器。",
                                "Assigned selected wallpaper to display.",
                            ));
                        }
                        if let Some(slot) = slot_s.upgrade()
                            && let Some(ref f) = *slot.borrow()
                        {
                            f();
                        }
                    });
                }

                // Wire `Reset to Global` button
                {
                    let sh_r = sh.clone();
                    let rt_r = rt.clone();
                    let coord_r = coord_c.clone();
                    let out_name_r = out.name.clone();
                    let persist_r = Rc::clone(&persist_fn);
                    let slot_r = slot_ref.clone();
                    reset_out_btn.connect_clicked(move |_| {
                        sh_r.wp_state.borrow_mut().clear_output_override(&out_name_r);
                        if !rt_r.read_only_mode {
                            persist_r(out_name_r.clone(), None, true);
                        }
                        coord_r.toast(tr(
                            loc,
                            "已重置该显示器为全局壁纸与全局适配。",
                            "Display reset to follow global wallpaper and fit.",
                        ));
                        if let Some(slot) = slot_r.upgrade()
                            && let Some(ref f) = *slot.borrow()
                        {
                            f();
                        }
                    });
                }

                // Wire Per-Display Fit pills
                for (mode_opt, btn) in fit_btns.borrow().iter() {
                    let target_opt = *mode_opt;
                    let all_f = Rc::clone(&fit_btns);
                    let sh_f = sh.clone();
                    let rt_f = rt.clone();
                    let out_name_f = out.name.clone();
                    let persist_f = Rc::clone(&persist_fn);
                    let fit_badge_c = fit_badge.clone();
                    let reset_btn_c = reset_out_btn.clone();
                    btn.connect_clicked(move |_| {
                        for (m, b) in all_f.borrow().iter() {
                            set_pill_active(b, *m == target_opt);
                        }
                        let (has_any_ov, g_fit) = {
                            let mut g = sh_f.wp_state.borrow_mut();
                            g.set_output_fit_mode(&out_name_f, target_opt);
                            (
                                g.output_override(&out_name_f).is_some(),
                                g.display.fit_mode(),
                            )
                        };
                        reset_btn_c.set_sensitive(has_any_ov);
                        let (bkind, btxt) = match target_opt {
                            Some(m) => (BadgeKind::Accent, fit_mode_label(m, loc)),
                            None => (BadgeKind::Neutral, fit_mode_label(g_fit, loc)),
                        };
                        set_badge_state(&fit_badge_c, bkind, btxt);
                        if !rt_f.read_only_mode {
                            persist_f(out_name_f.clone(), None, false);
                        }
                    });
                }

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

pub(super) fn build_smart_policies_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &WallpaperDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (pol_card, pol_actions, pol_body) = build_section_card(
        tr(
            loc,
            "智能遮挡暂停与游戏静音策略",
            "Smart Occlusion Pause & Gaming Mute Policies",
        ),
        Some(tr(
            loc,
            "配置手动暂停壁纸、全屏与最大化窗口遮挡自动冻结，以及媒体发声与游戏模式下的智能静音。",
            "Configure manual pause, fullscreen/maximized occlusion freeze, and PipeWire / gaming mode smart audio mute.",
        )),
    );

    let pause_badge = gtk4::Label::new(None);
    sync_policy_status_badge(
        &pause_badge,
        initial.wallpaper_state.manual_paused,
        initial.wallpaper_state.engine.pause_fullscreen,
        initial.wallpaper_state.engine.auto_mute,
        loc,
    );
    pol_actions.append(&pause_badge);

    let grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(10)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let (manual_card, manual_sw) = build_toggle_subcard(
        tr(loc, "手动暂停动态壁纸播放", "Pause Live Wallpaper Playback"),
        tr(
            loc,
            "立即冻结视频或动态场景渲染（场景引擎使用进程暂停信号），恢复后继续播放。",
            "Immediately pause video or live scene rendering (uses SIGSTOP/SIGCONT on scene engine) until resumed.",
        ),
        initial.wallpaper_state.manual_paused,
    );
    let (fs_card, fs_sw) = build_toggle_subcard(
        tr(
            loc,
            "全屏或最大化时自动暂停",
            "Auto-Pause on Fullscreen or Maximized",
        ),
        tr(
            loc,
            "窗口遮挡显示器且未打开概览时自动冻结动态壁纸渲染，释放显卡与电源开销。",
            "Automatically freeze video and scene wallpapers when occluded by fullscreen/maximized windows.",
        ),
        initial.wallpaper_state.engine.pause_fullscreen,
    );
    let (mute_card, mute_sw) = build_toggle_subcard(
        tr(
            loc,
            "其他应用播放音频时自动静音",
            "Auto-Mute When Other Apps Play Audio",
        ),
        tr(
            loc,
            "检测到音乐播放器、浏览器或视频通话发声时，自动静音动态壁纸音轨。",
            "Automatically mute wallpaper audio whenever another PipeWire stream is actively playing.",
        ),
        initial.wallpaper_state.engine.auto_mute,
    );
    let (gp_card, gp_sw) = build_toggle_subcard(
        tr(
            loc,
            "游戏模式遮挡自动冻结壁纸",
            "Pause Wallpaper in Gaming Mode",
        ),
        tr(
            loc,
            "切换至游戏性能档且游戏窗口全屏运行时自动冻结壁纸渲染，将显卡算力让给游戏。",
            "Pause dynamic wallpaper rendering when running fullscreen in Gaming performance mode.",
        ),
        initial.user_state.performance.gaming_pause_wallpaper,
    );
    let (gm_card, gm_sw) = build_toggle_subcard(
        tr(
            loc,
            "游戏模式自动静音壁纸音频",
            "Mute Wallpaper Audio in Gaming Mode",
        ),
        tr(
            loc,
            "进入游戏性能档时强制静音所有视频与动态场景壁纸音频，避免背景杂音干扰。",
            "Force wallpaper audio mute while Gaming performance mode is active.",
        ),
        initial.user_state.performance.gaming_mute_wallpaper,
    );

    grid.attach(&manual_card, 0, 0, 2, 1);
    grid.attach(&fs_card, 0, 1, 1, 1);
    grid.attach(&mute_card, 1, 1, 1, 1);
    grid.attach(&gp_card, 0, 2, 1, 1);
    grid.attach(&gm_card, 1, 2, 1, 1);
    pol_body.append(&grid);

    // Persister for `wallpaper.json` smart pause/mute fields
    let persist_wp_policies: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let sh = shared.clone();
        let p_badge = pause_badge;
        Rc::new(move || {
            let (manual_p, pause_fs, auto_m) = {
                let g = sh.wp_state.borrow();
                (
                    g.manual_paused,
                    g.engine.pause_fullscreen,
                    g.engine.auto_mute,
                )
            };
            sync_policy_status_badge(&p_badge, manual_p, pause_fs, auto_m, loc);
            if rt.read_only_mode {
                return;
            }
            let ctrl = Arc::clone(&rt.wallpaper_ctrl);
            let sock = rt.socket_path.clone();
            rt.tokio_rt.spawn(async move {
                let wd_sock = {
                    let mut guard = ctrl.lock().await;
                    guard.state_mut().manual_paused = manual_p;
                    guard.state_mut().engine.pause_fullscreen = pause_fs;
                    guard.state_mut().engine.auto_mute = auto_m;
                    if let Err(err) = guard.save_state() {
                        tracing::warn!(%err, "failed saving smart wallpaper policy state");
                    }
                    guard.wallpaperd_socket_path().to_path_buf()
                };
                let client =
                    WallpaperdClient::new(&wd_sock).with_timeout(Duration::from_millis(500));
                if client.ping().await.is_ok() {
                    let _ = client.set_paused(manual_p, None).await;
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::ReloadPerformancePolicy),
                )
                .await;
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                )
                .await;
            });
        })
    };

    // Persister for `performance.json` (`gaming_pause_wallpaper`, `gaming_mute_wallpaper`)
    let perf_policy_state = Rc::new(RefCell::new((
        initial.user_state.performance.gaming_pause_wallpaper,
        initial.user_state.performance.gaming_mute_wallpaper,
    )));
    let fallback_perf = initial.user_state.performance.clone();
    let persist_gaming_policies: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let p_ref = Rc::clone(&perf_policy_state);
        let fb_perf = fallback_perf;
        let coord_c = coord.clone();
        Rc::new(move || {
            if rt.read_only_mode {
                coord_c.toast(tr(
                    loc,
                    "预览模式：已验证游戏模式壁纸策略。",
                    "Preview mode: gaming wallpaper policy verified.",
                ));
                return;
            }
            let (g_pause, g_mute) = *p_ref.borrow();
            let lock = Arc::clone(&rt.perf_write_lock);
            let orch = Arc::clone(&rt.perf_orchestrator);
            let sock = rt.socket_path.clone();
            let fb = fb_perf.clone();
            rt.tokio_rt.spawn(async move {
                {
                    let _guard = lock.lock().await;
                    let perf_path = state_root_dir().join("performance.json");
                    let mut cfg: MigratedPerformanceState = std::fs::read_to_string(&perf_path)
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or(fb);
                    cfg.gaming_pause_wallpaper = g_pause;
                    cfg.gaming_mute_wallpaper = g_mute;
                    if let Err(err) = write_json_atomic(&perf_path, &cfg) {
                        tracing::warn!(%err, "failed saving gaming wallpaper policies");
                    }
                }
                {
                    let mut og = orch.lock().await;
                    og.policy.gaming_pause_wallpaper = g_pause;
                    og.policy.gaming_mute_wallpaper = g_mute;
                }
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::ReloadPerformancePolicy),
                )
                .await;
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    IpcClient::send_oneshot(&sock, DaemonRequest::WallpaperReloadDisplay),
                )
                .await;
            });
        })
    };

    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_wp_policies);
        manual_sw.connect_state_set(move |_, active| {
            st_ref.borrow_mut().manual_paused = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_wp_policies);
        fs_sw.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.pause_fullscreen = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let st_ref = Rc::clone(&shared.wp_state);
        let save = Rc::clone(&persist_wp_policies);
        mute_sw.connect_state_set(move |_, active| {
            st_ref.borrow_mut().engine.auto_mute = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let p_ref = Rc::clone(&perf_policy_state);
        let save = Rc::clone(&persist_gaming_policies);
        gp_sw.connect_state_set(move |_, active| {
            p_ref.borrow_mut().0 = active;
            save();
            glib::Propagation::Proceed
        });
    }
    {
        let p_ref = Rc::clone(&perf_policy_state);
        let save = Rc::clone(&persist_gaming_policies);
        gm_sw.connect_state_set(move |_, active| {
            p_ref.borrow_mut().1 = active;
            save();
            glib::Propagation::Proceed
        });
    }

    pol_card
}

fn to_wd_fit(mode: WallpaperFitMode) -> WallpaperdFitMode {
    match mode {
        WallpaperFitMode::Auto => WallpaperdFitMode::Auto,
        WallpaperFitMode::Cover => WallpaperdFitMode::Cover,
        WallpaperFitMode::Contain => WallpaperdFitMode::Contain,
        WallpaperFitMode::Stretch => WallpaperdFitMode::Stretch,
        WallpaperFitMode::Center => WallpaperdFitMode::Center,
    }
}

fn resolve_playable_path_for_selection(
    sel: &WallpaperSelectionEntry,
    items: &[WallpaperItem],
) -> Option<String> {
    if let Some(it) = items.iter().find(|i| {
        i.canonical_key == sel.path || i.media_path.to_string_lossy() == sel.path
    }) {
        if matches!(it.kind, WallpaperKind::Image | WallpaperKind::Video) && it.media_path.is_file() {
            return Some(it.media_path.to_string_lossy().into_owned());
        }
        if let Some(prev) = it.effective_preview_image() {
            return Some(prev.to_string_lossy().into_owned());
        }
    }
    let p = Path::new(&sel.path);
    if p.is_file() {
        return Some(sel.path.clone());
    }
    sel.fallback.clone().filter(|fb| Path::new(fb).is_file())
}

fn sort_outputs_primary_first(
    outputs: &[NiriOutput],
    preferred_name: Option<&str>,
) -> Vec<NiriOutput> {
    let mut cloned = outputs.to_vec();
    cloned.sort_by(|a, b| {
        let a_prim = preferred_name.is_some_and(|p| p == a.name);
        let b_prim = preferred_name.is_some_and(|p| p == b.name);
        b_prim.cmp(&a_prim).then_with(|| a.name.cmp(&b.name))
    });
    cloned
}

fn format_output_hardware_summary(out: &NiriOutput) -> String {
    let dims_txt = if let Some(idx) = out.current_mode
        && let Some(m) = out.modes.get(idx)
    {
        format!(
            "{}x{} @ {:.0}Hz",
            m.width,
            m.height,
            f64::from(m.refresh_rate) / 1000.0
        )
    } else if let Some(ref l) = out.logical {
        format!("{}x{}", l.width, l.height)
    } else {
        "Adaptive".to_string()
    };
    let scale_txt = out
        .logical
        .as_ref()
        .map_or_else(|| "1.00×".to_string(), |l| format!("{:.2}×", l.scale));
    let model = format!("{} {}", out.make.trim(), out.model.trim())
        .trim()
        .to_string();
    if model.is_empty() {
        format!("{} · {dims_txt} · {scale_txt}", out.name)
    } else {
        format!("{} ({model}) · {dims_txt} · {scale_txt}", out.name)
    }
}

fn format_outputs_count_badge(count: usize, locale: UiLocale) -> (BadgeKind, String) {
    match (count, locale) {
        (0, UiLocale::ZhCn) => (BadgeKind::Warn, "未检测到显示器".to_string()),
        (0, UiLocale::EnUs) => (BadgeKind::Warn, "No Displays".to_string()),
        (1, UiLocale::ZhCn) => (BadgeKind::Neutral, "单显示器模式".to_string()),
        (1, UiLocale::EnUs) => (BadgeKind::Neutral, "1 Display".to_string()),
        (n, UiLocale::ZhCn) => (BadgeKind::Ok, format!("已连接 {n} 台显示器")),
        (n, UiLocale::EnUs) => (BadgeKind::Ok, format!("{n} Displays Connected")),
    }
}

fn format_topology_notice(count: usize, locale: UiLocale) -> (bool, &'static str) {
    match count {
        0 => (
            true,
            tr(
                locale,
                "当前未检测到活跃的 Niri 显示器输出，全局壁纸配置将在显示器连接后自动生效。",
                "No active Niri display outputs reported; global wallpaper configuration applies automatically once connected.",
            ),
        ),
        1 => (
            true,
            tr(
                locale,
                "单屏模式提示：当前仅连接 1 台显示器，全局壁纸自动应用到该屏幕；您仍可在下方独立锁定壁纸或适配模式，接入副屏后将自动扩展多屏控制。",
                "Single-display notice: 1 monitor is connected, so global wallpaper settings apply automatically. You can still pin an override below, and additional displays appear automatically when connected.",
            ),
        ),
        _ => (false, ""),
    }
}

fn multi_monitor_sync_tooltip(output_count: usize, locale: UiLocale) -> &'static str {
    if output_count < 2 {
        tr(
            locale,
            "当前为单屏或无显示器模式，接入多台显示器后可一键同步全部屏幕",
            "Available when two or more displays are connected to sync the global wallpaper across all screens",
        )
    } else {
        tr(
            locale,
            "清除各显示器独立锁定，将全局壁纸同步到全部屏幕（保留每屏适配参数）",
            "Clear per-display wallpaper pins so every monitor follows the global wallpaper while preserving fit overrides",
        )
    }
}

fn multi_monitor_shuffle_tooltip(
    output_count: usize,
    library_count: usize,
    locale: UiLocale,
) -> &'static str {
    if output_count < 2 {
        tr(
            locale,
            "当前为单屏或无显示器模式，接入多台显示器后可为每屏独立随机分配壁纸",
            "Available when two or more displays are connected to assign distinct shuffled wallpapers per screen",
        )
    } else if library_count == 0 {
        tr(
            locale,
            "当前壁纸库为空，请先导入或扫描壁纸",
            "Add or scan wallpapers in the Gallery before shuffling displays",
        )
    } else {
        tr(
            locale,
            "使用防重洗牌袋为每台显示器独立随机分配不同壁纸",
            "Use the anti-repeat shuffle deck to assign distinct wallpapers independently to each display",
        )
    }
}

type DropdownChoice = (Option<String>, String, Option<WallpaperSelectionEntry>);

fn build_dropdown_wallpaper_choices(
    items: &[WallpaperItem],
    wp_outputs: &BTreeMap<String, WallpaperOutputOverride>,
    global_sel: Option<&WallpaperSelectionEntry>,
    cur_gal_sel: Option<&str>,
    locale: UiLocale,
) -> Vec<DropdownChoice> {
    let mut choices = Vec::with_capacity(items.len().min(MAX_OUTPUT_DROPDOWN_ITEMS) + 1);
    choices.push((
        None,
        tr(locale, "跟随全局默认壁纸", "Follow Global Default").to_string(),
        None,
    ));

    let mut seen_keys = HashSet::new();

    // Always include any currently pinned paths, active global selection, and gallery selection first
    // so dropdown selection indices remain valid even in huge (>200) Workshop libraries.
    for ov in wp_outputs.values() {
        if let Some(ref sel) = ov.selection
            && let Some((idx, it)) = items
                .iter()
                .enumerate()
                .find(|(_, i)| i.canonical_key == sel.path)
        {
            push_unique_output_choice(&mut choices, &mut seen_keys, idx, it, locale);
        }
    }
    if let Some(gs) = global_sel
        && let Some((idx, it)) = items
            .iter()
            .enumerate()
            .find(|(_, i)| i.canonical_key == gs.path)
    {
        push_unique_output_choice(&mut choices, &mut seen_keys, idx, it, locale);
    }
    if let Some(cg) = cur_gal_sel
        && let Some((idx, it)) = items
            .iter()
            .enumerate()
            .find(|(_, i)| i.canonical_key == cg)
    {
        push_unique_output_choice(&mut choices, &mut seen_keys, idx, it, locale);
    }

    for (idx, it) in items.iter().enumerate() {
        if choices.len() > MAX_OUTPUT_DROPDOWN_ITEMS {
            break;
        }
        push_unique_output_choice(&mut choices, &mut seen_keys, idx, it, locale);
    }

    choices
}

fn push_unique_output_choice(
    choices: &mut Vec<(Option<String>, String, Option<WallpaperSelectionEntry>)>,
    seen_keys: &mut HashSet<String>,
    idx: usize,
    it: &WallpaperItem,
    locale: UiLocale,
) {
    if !seen_keys.insert(it.canonical_key.clone()) {
        return;
    }
    let title = localize_wallpaper_title(it, idx, locale);
    let entry = WallpaperSelectionEntry {
        path: it.canonical_key.clone(),
        mode: if it.kind == WallpaperKind::Image {
            "preview".to_string()
        } else {
            "live".to_string()
        },
        fallback: it
            .effective_preview_image()
            .map(|p| p.to_string_lossy().into_owned()),
    };
    choices.push((Some(it.canonical_key.clone()), title, Some(entry)));
}

fn sync_policy_status_badge(
    badge: &gtk4::Label,
    manual_paused: bool,
    pause_fullscreen: bool,
    auto_mute: bool,
    locale: UiLocale,
) {
    if manual_paused {
        set_badge_state(
            badge,
            BadgeKind::Warn,
            tr(locale, "壁纸已手动暂停", "Paused Manually"),
        );
    } else if pause_fullscreen || auto_mute {
        set_badge_state(
            badge,
            BadgeKind::Ok,
            tr(locale, "智能节能与静音已启用", "Smart Policies Active"),
        );
    } else {
        set_badge_state(
            badge,
            BadgeKind::Neutral,
            tr(locale, "智能策略未启用", "Policies Disabled"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_notices_and_count_badges_pass_single_language_copy() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };
            for n in [0, 1, 2, 3] {
                let (_, badge_txt) = format_outputs_count_badge(n, loc);
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, &badge_txt),
                    Ok(())
                );
                let (shown, notice_txt) = format_topology_notice(n, loc);
                if shown {
                    assert_eq!(
                        selandia_design::validate_single_language_copy(d_loc, notice_txt),
                        Ok(())
                    );
                }
            }
            for (mp, pf, am) in [(true, true, true), (false, true, false), (false, false, false)] {
                let lbl = if mp {
                    tr(loc, "壁纸已手动暂停", "Paused Manually")
                } else if pf || am {
                    tr(loc, "智能节能与静音已启用", "Smart Policies Active")
                } else {
                    tr(loc, "智能策略未启用", "Policies Disabled")
                };
                assert_eq!(
                    selandia_design::validate_single_language_copy(d_loc, lbl),
                    Ok(())
                );
            }
        }
    }

    #[test]
    fn sort_outputs_places_primary_first_without_hardcoding_connectors() {
        let mk = |name: &str| NiriOutput {
            name: name.to_string(),
            make: "Vendor".to_string(),
            model: "Panel".to_string(),
            serial: None,
            physical_size: None,
            modes: Vec::new(),
            current_mode: None,
            is_custom_mode: false,
            vrr_supported: false,
            vrr_enabled: false,
            logical: None,
        };
        let outs = vec![mk("HDMI-A-1"), mk("eDP-1"), mk("DP-2")];
        let sorted = sort_outputs_primary_first(&outs, Some("eDP-1"));
        assert_eq!(
            sorted.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
            vec!["eDP-1", "DP-2", "HDMI-A-1"]
        );
    }

    #[test]
    fn multi_monitor_action_copy_and_tooltips_are_strictly_single_language() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => selandia_design::UiLocale::ZhCn,
                UiLocale::EnUs => selandia_design::UiLocale::EnUs,
            };
            for count in [0, 1, 2] {
                assert_eq!(
                    selandia_design::validate_single_language_copy(
                        d_loc,
                        multi_monitor_sync_tooltip(count, loc),
                    ),
                    Ok(())
                );
                for lib_n in [0, 5] {
                    assert_eq!(
                        selandia_design::validate_single_language_copy(
                            d_loc,
                            multi_monitor_shuffle_tooltip(count, lib_n, loc),
                        ),
                        Ok(())
                    );
                }
            }
        }
        for (zh, en) in [
            ("同步到全部屏幕", "Sync All Displays"),
            ("多屏独立随机", "Independent Shuffle"),
            (
                "已将当前全局壁纸同步到全部屏幕。",
                "Synced active global wallpaper to all displays.",
            ),
            (
                "已为每台显示器独立随机分配壁纸。",
                "Assigned distinct random wallpapers to each display.",
            ),
        ] {
            assert_eq!(
                selandia_design::validate_single_language_copy(selandia_design::UiLocale::ZhCn, zh),
                Ok(())
            );
            assert_eq!(
                selandia_design::validate_single_language_copy(selandia_design::UiLocale::EnUs, en),
                Ok(())
            );
        }
    }
}
