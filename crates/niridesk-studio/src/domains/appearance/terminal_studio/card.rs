//! Card orchestrator for `"appearance-terminal"` wiring live preview sync, widget↔prefs
//! synchronization, background probing, and Apply/Reset actions.
//!
//! - **What this file owns**: `build_terminal_studio_card`.
//! - **Does NOT own**: Preview frame construction (`preview_and_helpers.rs`), control grid rows
//!   (`controls_grid.rs`), or switcher tile rendering (`snapshot_and_tiles.rs`).
//! - **Safety boundaries**: Breaks `refresh_hook` reference cycle inside `card.connect_destroy`;
//!   confirms override resets via `confirm_action` without deleting personal main configs.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    TerminalCursorBlink, TerminalCursorShape, TerminalDecorations, TerminalKind,
    TerminalStudioPrefs, TerminalStudioState, apply_terminal_studio_prefs, probe_font_catalog,
    probe_terminal_studio_state, reset_terminal_overrides,
};

use super::super::AppearanceSyncHooks;
use super::controls_grid::build_terminal_controls_grid;
use super::preview_and_helpers::{
    ProbedTerminalBundle, RefreshHook, apply_terminal_font_attrs, build_terminal_preview,
    cursor_glyph, format_opacity_badge, format_preview_meta_badge, format_terminal_preview_css,
    read_seg_idx,
};
use super::snapshot_and_tiles::{TerminalSnapshotCtx, apply_terminal_probe_snapshot};
use crate::domains::{
    DomainCoordinator, build_group_label, build_section_card, build_tile_grid, confirm_action,
    set_pointer,
};
use crate::runtime::StudioRuntime;

/// Build Card `"appearance-terminal"` in Domain 1 (`Appearance`) Sub-Tab 5 (`"terminal"`).
pub(in crate::domains::appearance) fn build_terminal_studio_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "终端与外壳控制中心", "Terminal & Shell Studio"),
        Some(tr(
            loc,
            "动态探测已安装终端并切换默认目标，实时预览字体、透明度与光标样式，统一写入隔离式覆盖配置。",
            "Switch your default terminal emulator, preview typography, opacity, and cursor shape in real time, and apply isolated overrides.",
        )),
    );

    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let active_term_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    active_term_badge.add_css_class("nd-badge");
    active_term_badge.add_css_class("nd-user-content");
    actions.append(&active_term_badge);

    let nerd_badge = gtk4::Label::new(Some(tr(loc, "探测字体…", "Fonts…")));
    nerd_badge.add_css_class("nd-badge");
    actions.append(&nerd_badge);

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新探测", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);
    actions.append(&refresh_btn);

    // Section 1: Universal Installed Terminal Switcher
    body.append(&build_group_label(tr(
        loc,
        "终端模拟器切换",
        "Installed Terminal Switcher",
    )));
    let terminal_grid = build_tile_grid(3);
    body.append(&terminal_grid);

    // Section 2: Live Miniature Terminal Preview (`.nd-terminal-preview`)
    body.append(&build_group_label(tr(
        loc,
        "实时终端效果预览",
        "Live Terminal Preview",
    )));
    let preview = build_terminal_preview(runtime, loc);
    body.append(&preview.frame);

    // Section 3: 2-Column `.nd-list` Control Grid
    let (grid, ctrl) = build_terminal_controls_grid(coord, loc, ro, ro_tip);
    body.append(&grid);

    // Shared State & Live Preview Synchronizer
    let updating_ui = Rc::new(Cell::new(false));
    let busy = Rc::new(Cell::new(false));
    let prefs_state = Rc::new(RefCell::new(TerminalStudioPrefs::default()));
    let mono_font_items: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let current_state: Rc<RefCell<Option<TerminalStudioState>>> = Rc::new(RefCell::new(None));
    let refresh_hook: RefreshHook = Rc::new(RefCell::new(None));

    let refresh_live_preview: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let prefs_p = Rc::clone(&prefs_state);
        let css_p = preview.css;
        let pad_p = preview.pad_box;
        let deco_b = preview.deco_badge;
        let meta_b = preview.meta_badge;
        let lines_p = preview.lines;

        Rc::new(move || {
            let prefs = prefs_p.borrow().clone();
            let show_bar = prefs.decorations == TerminalDecorations::Full;
            let theme = rt_p.theme_state.borrow().resolved.clone();
            css_p.load_from_string(&format_terminal_preview_css(&theme, prefs.opacity, show_bar));

            pad_p.set_margin_start(i32::from(prefs.padding_x));
            pad_p.set_margin_end(i32::from(prefs.padding_x));
            pad_p.set_margin_top(i32::from(prefs.padding_y));
            pad_p.set_margin_bottom(i32::from(prefs.padding_y));
            pad_p.set_spacing((i32::from(prefs.line_offset_y) + 2).max(0));

            deco_b.set_text(if show_bar {
                tr(loc, "标题栏", "Decorated")
            } else {
                tr(loc, "无边框", "Borderless")
            });
            meta_b.set_text(&format_preview_meta_badge(&prefs));

            for lbl in &lines_p {
                apply_terminal_font_attrs(lbl, &prefs.font_family, prefs.font_size_pt);
            }
            if let Some(last) = lines_p.last() {
                last.set_text(&format!(
                    "Finished dev [unoptimized] · 0 warnings  {}",
                    cursor_glyph(prefs.cursor_shape)
                ));
            }
        })
    };

    {
        let preview_cb = Rc::clone(&refresh_live_preview);
        hooks.register_theme_updater(move |_| {
            preview_cb();
        });
    }

    // Wire zero-latency preview & prefs mutations for every control
    let sync_prefs_from_widgets: Rc<dyn Fn()> = {
        let guard = Rc::clone(&updating_ui);
        let prefs_ref = Rc::clone(&prefs_state);
        let items_ref = Rc::clone(&mono_font_items);
        let dd_w = ctrl.font_dd.clone();
        let sz_w = ctrl.font_size_spin.clone();
        let off_w = ctrl.line_offset_spin.clone();
        let op_w = ctrl.opacity_scale.clone();
        let op_ro = ctrl.opacity_ro.clone();
        let px_w = ctrl.pad_x_spin.clone();
        let py_w = ctrl.pad_y_spin.clone();
        let dp_w = ctrl.dyn_pad_sw.clone();
        let sh_box = ctrl.shape_seg.container.clone();
        let bl_box = ctrl.blink_seg.container.clone();
        let hl_w = ctrl.hollow_sw.clone();
        let sc_w = ctrl.scrollback_spin.clone();
        let cp_w = ctrl.copy_sel_sw.clone();
        let vb_w = ctrl.visual_bell_sw.clone();
        let dc_box = ctrl.deco_seg.container.clone();
        let ft_w = ctrl.follow_theme_sw.clone();
        let preview_cb = Rc::clone(&refresh_live_preview);

        Rc::new(move || {
            if guard.get() {
                return;
            }
            let selected_font = items_ref
                .borrow()
                .get(dd_w.selected() as usize)
                .cloned()
                .unwrap_or_default();
            let op_val = ((op_w.value() * 50.0).round() / 50.0).clamp(0.40, 1.00) as f32;
            op_ro.set_text(&format_opacity_badge(op_val));

            let mut p = prefs_ref.borrow_mut();
            p.font_family = selected_font;
            p.font_size_pt = sz_w.value().clamp(8.0, 28.0) as f32;
            p.line_offset_y = off_w.value_as_int().clamp(-4, 12) as i8;
            p.opacity = op_val;
            p.padding_x = px_w.value_as_int().clamp(0, 32) as u16;
            p.padding_y = py_w.value_as_int().clamp(0, 32) as u16;
            p.dynamic_padding = dp_w.is_active();
            p.cursor_shape = match read_seg_idx(&sh_box) {
                1 => TerminalCursorShape::Block,
                2 => TerminalCursorShape::Underline,
                _ => TerminalCursorShape::Beam,
            };
            p.cursor_blinking = match read_seg_idx(&bl_box) {
                1 => TerminalCursorBlink::Off,
                2 => TerminalCursorBlink::Always,
                _ => TerminalCursorBlink::On,
            };
            p.unfocused_hollow = hl_w.is_active();
            p.scrollback_lines = sc_w.value_as_int().clamp(500, 100_000) as u32;
            p.copy_on_select = cp_w.is_active();
            p.visual_bell_ms = if vb_w.is_active() { 120 } else { 0 };
            p.decorations = if read_seg_idx(&dc_box) == 1 {
                TerminalDecorations::Full
            } else {
                TerminalDecorations::None
            };
            p.follow_niridesk_theme = ft_w.is_active();
            drop(p);
            preview_cb();
        })
    };

    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.font_dd.connect_selected_notify(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.font_size_spin.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.line_offset_spin.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.opacity_scale.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.pad_x_spin.connect_value_changed(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.pad_y_spin.connect_value_changed(move |_| sync());
    }
    for sw in [
        &ctrl.dyn_pad_sw,
        &ctrl.hollow_sw,
        &ctrl.copy_sel_sw,
        &ctrl.visual_bell_sw,
        &ctrl.follow_theme_sw,
    ] {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        sw.connect_active_notify(move |_| sync());
    }
    {
        let sync = Rc::clone(&sync_prefs_from_widgets);
        ctrl.scrollback_spin.connect_value_changed(move |_| sync());
    }
    for container in [
        &ctrl.shape_seg.container,
        &ctrl.blink_seg.container,
        &ctrl.deco_seg.container,
    ] {
        let mut child = container.first_child();
        while let Some(w) = child {
            if let Some(tb) = w.downcast_ref::<gtk4::ToggleButton>() {
                let sync = Rc::clone(&sync_prefs_from_widgets);
                tb.connect_toggled(move |b| {
                    if b.is_active() {
                        sync();
                    }
                });
            }
            child = w.next_sibling();
        }
    }

    // Helper to apply TerminalStudioPrefs into UI widgets safely
    let push_prefs_to_widgets: Rc<dyn Fn(&TerminalStudioPrefs)> = {
        let guard = Rc::clone(&updating_ui);
        let prefs_ref = Rc::clone(&prefs_state);
        let items_ref = Rc::clone(&mono_font_items);
        let dd_w = ctrl.font_dd.clone();
        let sz_w = ctrl.font_size_spin;
        let off_w = ctrl.line_offset_spin;
        let op_w = ctrl.opacity_scale;
        let op_ro = ctrl.opacity_ro;
        let px_w = ctrl.pad_x_spin;
        let py_w = ctrl.pad_y_spin;
        let dp_w = ctrl.dyn_pad_sw;
        let sh_seg = ctrl.shape_seg;
        let bl_seg = ctrl.blink_seg;
        let hl_w = ctrl.hollow_sw;
        let sc_w = ctrl.scrollback_spin;
        let cp_w = ctrl.copy_sel_sw;
        let vb_w = ctrl.visual_bell_sw;
        let dc_seg = ctrl.deco_seg;
        let ft_w = ctrl.follow_theme_sw;
        let preview_cb = Rc::clone(&refresh_live_preview);

        Rc::new(move |p: &TerminalStudioPrefs| {
            guard.set(true);
            *prefs_ref.borrow_mut() = p.clone();
            if let Some(pos) = items_ref.borrow().iter().position(|f| f == &p.font_family) {
                dd_w.set_selected(pos as u32);
            }
            sz_w.set_value(f64::from(p.font_size_pt));
            off_w.set_value(f64::from(p.line_offset_y));
            op_w.set_value(f64::from(p.opacity));
            op_ro.set_text(&format_opacity_badge(p.opacity));
            px_w.set_value(f64::from(p.padding_x));
            py_w.set_value(f64::from(p.padding_y));
            dp_w.set_active(p.dynamic_padding);
            sh_seg.set_active(p.cursor_shape);
            bl_seg.set_active(p.cursor_blinking);
            hl_w.set_active(p.unfocused_hollow);
            sc_w.set_value(f64::from(p.scrollback_lines));
            cp_w.set_active(p.copy_on_select);
            vb_w.set_active(p.visual_bell_ms > 0);
            dc_seg.set_active(p.decorations);
            ft_w.set_active(p.follow_niridesk_theme);
            guard.set(false);
            preview_cb();
        })
    };

    let snapshot_ctx = Rc::new(TerminalSnapshotCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        terminal_grid,
        active_term_badge,
        nerd_badge,
        shell_badge: ctrl.shell_badge,
        starship_badge: ctrl.starship_status_badge,
        font_dd: ctrl.font_dd,
        mono_font_items,
        current_state: Rc::clone(&current_state),
        busy: Rc::clone(&busy),
        refresh_hook: Rc::clone(&refresh_hook),
        push_prefs: Rc::clone(&push_prefs_to_widgets),
        title_lbl: preview.title_lbl,
        loc,
        ro,
        ro_tip,
    });

    let trigger_probe: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let ctx_c = Rc::clone(&snapshot_ctx);
        let r_btn = refresh_btn.clone();
        let probing = Rc::new(Cell::new(false));

        Rc::new(move || {
            if probing.replace(true) {
                return;
            }
            r_btn.set_sensitive(false);
            let probing_done = Rc::clone(&probing);
            let r_done = r_btn.clone();
            let ctx_done = Rc::clone(&ctx_c);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let (state_res, fonts) = tokio::join!(
                        tokio::task::spawn_blocking(probe_terminal_studio_state),
                        probe_font_catalog()
                    );
                    let state = state_res.unwrap_or_else(|_| probe_terminal_studio_state());
                    ProbedTerminalBundle { state, fonts }
                },
                move |bundle| {
                    probing_done.set(false);
                    r_done.set_sensitive(true);
                    apply_terminal_probe_snapshot(&ctx_done, bundle);
                },
            );
        })
    };
    *refresh_hook.borrow_mut() = Some(Rc::clone(&trigger_probe));
    {
        let slot_clear = Rc::clone(&refresh_hook);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }

    {
        let probe = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| probe());
    }

    // Apply Terminal Config
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let prefs_ref = Rc::clone(&prefs_state);
        let busy_c = Rc::clone(&busy);
        let slot = Rc::clone(&refresh_hook);

        ctrl.apply_btn.connect_clicked(move |btn| {
            if rt.read_only_mode || busy_c.replace(true) {
                return;
            }
            btn.set_sensitive(false);
            let snap = prefs_ref.borrow().clone();
            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_c);
            let coord_done = coord_c.clone();
            let slot_done = Rc::clone(&slot);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || apply_terminal_studio_prefs(&snap))
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok(outcome) => {
                            let names: Vec<&str> = outcome
                                .applied_terminals
                                .iter()
                                .map(|k| k.display_name())
                                .collect();
                            let msg = if names.is_empty() {
                                tr(
                                    loc,
                                    "已保存终端偏好（未检测到支持覆盖写入的已安装终端）。",
                                    "Saved terminal preferences (no override-capable terminals installed).",
                                )
                                .to_string()
                            } else {
                                let joined = names.join(", ");
                                match loc {
                                    UiLocale::ZhCn => {
                                        format!("已写入终端覆盖配置（{joined}）。")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Applied terminal overrides ({joined}).")
                                    }
                                }
                            };
                            coord_done.toast(&msg);
                        }
                        Err(err) => coord_done.toast(&match loc {
                            UiLocale::ZhCn => format!("应用终端配置失败：{err}"),
                            UiLocale::EnUs => format!("Failed applying terminal config: {err}"),
                        }),
                    }
                    if let Some(ref rf) = *slot_done.borrow() {
                        rf();
                    }
                },
            );
        });
    }

    // Reset Terminal Overrides
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let state_ref = current_state;
        let push_prefs = push_prefs_to_widgets;
        let busy_c = busy;
        let slot = refresh_hook;

        ctrl.reset_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let heading = tr(
                loc,
                "恢复终端默认覆盖设置",
                "Reset Terminal Override Files",
            );
            let body_txt = tr(
                loc,
                "将备份并移除 NiriDesk 管理的独立终端覆盖片段，并恢复控件默认参数（不会删除您的个人主配置文件）。",
                "Back up and remove NiriDesk-managed terminal override drop-ins and restore default Studio settings (your personal main config stays intact).",
            );
            let accept = tr(loc, "恢复默认", "Reset Defaults");

            let rt_r = rt.clone();
            let coord_r = coord_c.clone();
            let state_r = Rc::clone(&state_ref);
            let push_r = Rc::clone(&push_prefs);
            let busy_r = Rc::clone(&busy_c);
            let slot_r = Rc::clone(&slot);
            let btn_r = btn.clone();

            confirm_action(Some(btn), heading, body_txt, accept, move || {
                if busy_r.replace(true) {
                    return;
                }
                btn_r.set_sensitive(false);
                let targets: Vec<TerminalKind> = state_r
                    .borrow()
                    .as_ref()
                    .map(|s| {
                        s.terminals
                            .iter()
                            .filter(|t| t.supports_overrides)
                            .map(|t| t.kind)
                            .collect()
                    })
                    .unwrap_or_else(|| {
                        vec![
                            TerminalKind::Alacritty,
                            TerminalKind::Foot,
                            TerminalKind::Kitty,
                            TerminalKind::Ghostty,
                        ]
                    });

                let btn_done = btn_r.clone();
                let busy_done = Rc::clone(&busy_r);
                let coord_done = coord_r.clone();
                let slot_done = Rc::clone(&slot_r);
                let push_done = Rc::clone(&push_r);

                coord_r.spawn_scoped(
                    &rt_r,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            for kind in targets {
                                reset_terminal_overrides(kind)?;
                            }
                            Ok::<(), niridesk_sys::SystemOpsError>(())
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                    },
                    move |res| {
                        busy_done.set(false);
                        btn_done.set_sensitive(true);
                        match res {
                            Ok(()) => {
                                push_done(&TerminalStudioPrefs::default());
                                coord_done.toast(tr(
                                    loc,
                                    "已备份并清除终端覆盖配置，控件已恢复默认。",
                                    "Backed up and cleared terminal overrides; restored defaults.",
                                ));
                            }
                            Err(err) => coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("重置终端配置失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed resetting terminal overrides: {err}")
                                }
                            }),
                        }
                        if let Some(ref rf) = *slot_done.borrow() {
                            rf();
                        }
                    },
                );
            });
        });
    }

    trigger_probe();
    card
}
