//! Live Niri IPC output dispatch and 10-second safety auto-revert confirmation overlay.
//!
//! - **Owns**: `dispatch_niri_output_configs` and `show_10s_auto_revert_dialog`.
//! - **Safety invariants**: Validates and atomically saves `conf/display-settings.kdl` ONLY upon
//!   explicit user confirmation; automatically reverts via Niri IPC after 10 seconds otherwise.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DisplayOutputConfig, NiriClient, NiriOutput, NiriOutputAction, atomic_write_kdl_validated,
    render_display_settings_kdl,
};

use super::model::EditableMonitor;
use crate::domains::set_pointer;
use crate::runtime::StudioRuntime;

const MAX_ERROR_DISPLAY_CHARS: usize = 240;

/// Returns `true` for the canonical 17 Unicode Bidi overrides, isolates, directional marks,
/// zero-width format controls, and BOM (`U+FEFF`).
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

/// Sanitize untrusted external error strings before logging or returning them to UI toasts/labels:
/// collapse whitespace (incl. `\r`, `\n`, `\t`, `\u{0085}`) before filtering `is_control()`, strip
/// the canonical 17 Bidi/zero-width/BOM characters, trim edges, and bound scalar length with `'…'`.
pub(in crate::domains::display_input) fn sanitize_error_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut out_len, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in raw.chars() {
        if matches!(ch, '\r' | '\n' | '\t') || ch.is_whitespace() {
            if out_len > 0 {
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
        if max_chars == 1 {
            out.clear();
        } else {
            while out_len >= max_chars && out.pop().is_some() {
                out_len -= 1;
            }
            while out.ends_with(' ') {
                out.pop();
            }
        }
        out.push('…');
    }
    out
}

pub(super) fn format_ipc_err(err: impl std::fmt::Display) -> String {
    let cleaned = sanitize_error_text(&err.to_string(), MAX_ERROR_DISPLAY_CHARS);
    if cleaned.is_empty() {
        "compositor IPC error".to_string()
    } else {
        cleaned
    }
}

pub(super) fn sanitize_output_scale(scale: f64) -> f64 {
    if scale.is_finite() {
        scale.clamp(0.5, 4.0)
    } else {
        1.0
    }
}

pub(super) fn sanitize_refresh_hz(hz: f64) -> Option<f64> {
    (hz.is_finite() && hz > 0.0).then_some(hz)
}

/// Take and remove any pending `SourceId`, dropping the `RefMut` borrow before `remove()`.
fn cancel_timer(slot: &RefCell<Option<glib::SourceId>>) {
    let sid = slot.borrow_mut().take();
    if let Some(sid) = sid {
        sid.remove();
    }
}

pub(super) async fn dispatch_niri_output_configs(
    read_only_mode: bool,
    niri: Option<NiriClient>,
    configs: Vec<EditableMonitor>,
) -> Result<(), String> {
    if read_only_mode {
        return Err("read-only mode".to_string());
    }
    let Some(client_c) = niri else {
        return Err("niri compositor IPC unavailable".to_string());
    };
    for m in configs {
        if let Some(mode) = m.active_mode() {
            client_c
                .output_action(
                    &m.raw.name,
                    NiriOutputAction::Mode {
                        width: mode.width,
                        height: mode.height,
                        refresh: sanitize_refresh_hz(mode.refresh_hz()),
                    },
                )
                .await
                .map_err(format_ipc_err)?;
        }
        client_c
            .output_action(
                &m.raw.name,
                NiriOutputAction::Scale(sanitize_output_scale(m.scale)),
            )
            .await
            .map_err(format_ipc_err)?;
        client_c
            .output_action(&m.raw.name, NiriOutputAction::Transform(m.transform.clone()))
            .await
            .map_err(format_ipc_err)?;
        client_c
            .output_action(
                &m.raw.name,
                NiriOutputAction::Position {
                    x: m.pos_x,
                    y: m.pos_y,
                },
            )
            .await
            .map_err(format_ipc_err)?;
        if m.raw.vrr_supported {
            client_c
                .set_output_vrr(&m.raw.name, m.vrr_enabled, m.vrr_on_demand)
                .await
                .map_err(format_ipc_err)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn show_10s_auto_revert_dialog(
    overlay: &gtk4::Overlay,
    runtime: &StudioRuntime,
    loc: UiLocale,
    proposed: Vec<EditableMonitor>,
    previous: Vec<EditableMonitor>,
    live_monitors: Rc<RefCell<Vec<EditableMonitor>>>,
    baseline_monitors: Rc<RefCell<Vec<EditableMonitor>>>,
    status_lbl: gtk4::Label,
    sync_controls_ui: Rc<dyn Fn()>,
    active_revert_dialog: Rc<Cell<bool>>,
    apply_btn: gtk4::Button,
) {
    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nd-revert-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    dialog.add_css_class("nd-revert-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Center);
    dialog.set_size_request(440, -1);

    let title = gtk4::Label::new(Some(tr(
        loc,
        "确认保留当前显示配置？",
        "Keep Current Display Configuration?",
    )));
    title.add_css_class("nd-section-title");
    title.set_halign(gtk4::Align::Start);

    let countdown_lbl = gtk4::Label::new(Some(tr(
        loc,
        "若画面显示正常请点击保留；否则将在 10 秒后自动还原先前设置。",
        "Click Keep Changes if the display looks right; reverting automatically in 10 seconds.",
    )));
    countdown_lbl.add_css_class("nd-caption");
    countdown_lbl.add_css_class("nd-tabular");
    countdown_lbl.set_halign(gtk4::Align::Start);
    countdown_lbl.set_wrap(true);
    countdown_lbl.set_xalign(0.0);

    let bar = gtk4::ProgressBar::new();
    bar.add_css_class("nd-meter");
    bar.add_css_class("warn");
    bar.set_fraction(1.0);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    btn_row.set_halign(gtk4::Align::End);

    let revert_btn = gtk4::Button::with_label(tr(loc, "立即还原", "Revert Now"));
    revert_btn.add_css_class("nd-pill-btn");
    set_pointer(&revert_btn);

    let keep_btn = gtk4::Button::with_label(tr(loc, "保留当前配置", "Keep Changes"));
    keep_btn.add_css_class("nd-action-primary");
    set_pointer(&keep_btn);

    btn_row.append(&revert_btn);
    btn_row.append(&keep_btn);

    dialog.append(&title);
    dialog.append(&countdown_lbl);
    dialog.append(&bar);
    dialog.append(&btn_row);

    let center_wrap = gtk4::CenterBox::new();
    center_wrap.set_hexpand(true);
    center_wrap.set_vexpand(true);
    center_wrap.set_center_widget(Some(&dialog));
    scrim.append(&center_wrap);
    overlay.add_overlay(&scrim);

    let resolved_flag = Rc::new(Cell::new(false));
    let scrim_destroying = Rc::new(Cell::new(false));
    let remaining_secs = Rc::new(Cell::new(10_u8));
    let timer_slot: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let do_revert: Rc<dyn Fn()> = {
        let flag = Rc::clone(&resolved_flag);
        let destroying_c = Rc::clone(&scrim_destroying);
        let timer_c = Rc::clone(&timer_slot);
        let overlay_weak = overlay.downgrade();
        let scrim_weak = scrim.downgrade();
        let rt_c = runtime.clone();
        let prev_c = previous;
        let mons_c = Rc::clone(&live_monitors);
        let status_weak = status_lbl.downgrade();
        let sync_c = Rc::clone(&sync_controls_ui);
        let active_c = Rc::clone(&active_revert_dialog);
        let apply_weak = apply_btn.downgrade();

        Rc::new(move || {
            if flag.replace(true) {
                return;
            }
            cancel_timer(&timer_c);
            if !destroying_c.get()
                && let (Some(ov), Some(sc)) = (overlay_weak.upgrade(), scrim_weak.upgrade())
                && sc.parent().is_some()
            {
                ov.remove_overlay(&sc);
            }
            active_c.set(false);
            if let Some(btn) = apply_weak.upgrade() {
                btn.set_sensitive(false);
            }
            *mons_c.borrow_mut() = prev_c.clone();
            let ro_bg = rt_c.read_only_mode;
            let niri_bg = rt_c.niri.clone();
            let prev_bg = prev_c.clone();
            rt_c.tokio_rt.spawn(async move {
                if let Err(err) = dispatch_niri_output_configs(ro_bg, niri_bg, prev_bg).await {
                    tracing::warn!(%err, "failed dispatching reverted niri output configs");
                }
            });
            if let Some(status_c) = status_weak.upgrade() {
                sync_c();
                status_c.set_text(tr(
                    loc,
                    "已安全还原先前的显示器分辨率、缩放与刷新率设置。",
                    "Reverted safely to previous resolution, scale, and VRR settings.",
                ));
            }
        })
    };

    {
        let rev = Rc::clone(&do_revert);
        revert_btn.connect_clicked(move |_| rev());
    }

    {
        let key_ctrl = gtk4::EventControllerKey::new();
        let rev = Rc::clone(&do_revert);
        key_ctrl.connect_key_pressed(move |_, key, _, _| {
            if key == gtk4::gdk::Key::Escape {
                rev();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        scrim.add_controller(key_ctrl);
    }

    {
        let flag = Rc::clone(&resolved_flag);
        let destroying_c = Rc::clone(&scrim_destroying);
        let timer_c = Rc::clone(&timer_slot);
        let rev = Rc::clone(&do_revert);
        scrim.connect_destroy(move |_| {
            destroying_c.set(true);
            cancel_timer(&timer_c);
            if !flag.get() {
                rev();
            }
        });
    }

    {
        let flag = Rc::clone(&resolved_flag);
        let timer_c = Rc::clone(&timer_slot);
        // Use WeakRef so `keep_btn` never creates a strong cycle back to `scrim`
        // (`scrim -> center_wrap -> dialog -> btn_row -> keep_btn -> closure -> scrim`)
        // or retains detached parent/status/apply widgets past teardown.
        let overlay_weak = overlay.downgrade();
        let scrim_weak = scrim.downgrade();
        let rt_c = runtime.clone();
        let prop_c = proposed;
        let base_c = Rc::clone(&baseline_monitors);
        let status_weak = status_lbl.downgrade();
        let active_c = Rc::clone(&active_revert_dialog);
        let apply_weak = apply_btn.downgrade();

        keep_btn.connect_clicked(move |_| {
            if flag.replace(true) {
                return;
            }
            cancel_timer(&timer_c);
            if let (Some(ov), Some(sc)) = (overlay_weak.upgrade(), scrim_weak.upgrade())
                && sc.parent().is_some()
            {
                ov.remove_overlay(&sc);
            }
            active_c.set(false);
            if let Some(btn) = apply_weak.upgrade() {
                btn.set_sensitive(false);
            }

            let peer_outputs: Vec<&NiriOutput> = prop_c.iter().map(|m| &m.raw).collect();
            let typed_cfgs: Vec<DisplayOutputConfig> = prop_c
                .iter()
                .map(|m| {
                    let mut cfg = m.to_display_config(&peer_outputs);
                    cfg.scale = sanitize_output_scale(cfg.scale);
                    cfg
                })
                .collect();
            let kdl_text = render_display_settings_kdl(&typed_cfgs);

            if rt_c.read_only_mode {
                *base_c.borrow_mut() = prop_c.clone();
                if let Some(status_c) = status_weak.upgrade() {
                    status_c.set_text(tr(
                        loc,
                        "预览模式：已确认显示配置。",
                        "Preview mode: confirmed.",
                    ));
                }
                return;
            }

            let root_cfg = rt_c.niri_root_config.clone();
            let target_kdl = root_cfg
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."))
                .join("conf/display-settings.kdl");
            let status_done = status_weak.clone();
            let base_done = Rc::clone(&base_c);
            let prop_done = prop_c.clone();
            rt_c.spawn_on_main(
                async move { atomic_write_kdl_validated(&root_cfg, &target_kdl, &kdl_text).await },
                move |res| match res {
                    Ok(()) => {
                        *base_done.borrow_mut() = prop_done;
                        if let Some(status_c) = status_done.upgrade() {
                            status_c.set_text(tr(
                                loc,
                                "已通过语法校验并保存至 display-settings.kdl。",
                                "Validated and saved to display-settings.kdl.",
                            ));
                        }
                    }
                    Err(err) => {
                        let safe_err = format_ipc_err(err);
                        tracing::warn!(err = %safe_err, "failed saving validated display-settings.kdl");
                        if let Some(status_c) = status_done.upgrade() {
                            status_c.set_text(tr(
                                loc,
                                "语法校验未通过，已自动回滚原文件。",
                                "Validation failed; rolled back automatically.",
                            ));
                        }
                    }
                },
            );
        });
    }

    revert_btn.grab_focus();

    let flag_tick = Rc::clone(&resolved_flag);
    let secs_tick = Rc::clone(&remaining_secs);
    let rev_tick = Rc::clone(&do_revert);
    let timer_tick = Rc::clone(&timer_slot);
    let bar_weak = bar.downgrade();
    let countdown_weak = countdown_lbl.downgrade();
    let sid = glib::timeout_add_local(Duration::from_secs(1), move || {
        if flag_tick.get() {
            *timer_tick.borrow_mut() = None;
            return glib::ControlFlow::Break;
        }
        let (Some(bar_now), Some(lbl_now)) = (bar_weak.upgrade(), countdown_weak.upgrade()) else {
            *timer_tick.borrow_mut() = None;
            rev_tick();
            return glib::ControlFlow::Break;
        };
        let next = secs_tick.get().saturating_sub(1);
        secs_tick.set(next);
        bar_now.set_fraction(f64::from(next) / 10.0);
        lbl_now.set_text(&match loc {
            UiLocale::ZhCn => format!("将在 {next} 秒后自动还原先前显示配置…"),
            UiLocale::EnUs => format!("Reverting automatically in {next} seconds..."),
        });
        if next == 0 {
            *timer_tick.borrow_mut() = None;
            rev_tick();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
    if resolved_flag.get() {
        sid.remove();
    } else {
        *timer_slot.borrow_mut() = Some(sid);
    }
}
