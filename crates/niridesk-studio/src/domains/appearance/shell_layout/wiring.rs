//! Signal handlers, async Niri animation persistence, and weak-handle theme synchronization
//! for `shell_layout`.
//!
//! - **What this file owns**:
//!   1. `tele_island_switch`, `motion_switch`, and `frosted_switch` signal wiring with a shared
//!      re-entrancy guard (`updating_switches`).
//!   2. Async `conf/desktop-settings.kdl` save + `niri validate -c` + `LoadConfigFile` reload for
//!      `niri_anim_switch`.
//!   3. `hooks.register_theme_updater` callback syncing segmented controls, switches, frosted
//!      badge, and summary caption via downgraded weak handles.
//! - **Does NOT own**: Widget construction (`layout_rows.rs`), card chrome (`mod.rs`), or pure
//!   format/path helpers (`helpers.rs`).
//! - **Lifecycle & safety invariants**: Both async `spawn_scoped` completion closures and the
//!   registered theme updater capture only `glib::WeakRef` / `WeakSegmentedControl` handles so
//!   teardown never leaks or cycles destroyed GTK widgets.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopSettingsKdl, NiriAction};

use super::super::AppearanceSyncHooks;
use super::helpers::{
    desktop_settings_path, format_layout_summary, frosted_badge_label, is_frosted_opacity,
    niri_anim_error_message, niri_anim_result_message, resolve_frosted_opacity_override,
};
use super::layout_rows::{EffectsControls, LayoutControls};
use crate::domains::{BadgeKind, DomainCoordinator, set_badge_state};
use crate::runtime::StudioRuntime;

/// Maximum normalized diagnostic error characters displayed in the inline status label.
const MAX_ERROR_DISPLAY_CHARS: usize = 240;

/// Returns `true` for the canonical 17 Unicode Bidi, invisible format, ZWSP, and BOM chars.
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

/// Whitespace-first Bidi/control sanitization for inline error text rendered in `status_lbl`.
fn sanitize_error_display(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_ERROR_DISPLAY_CHARS.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            pending_space = !out.is_empty();
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space && ch != '…') + 1;
        if out_len.saturating_add(need) > MAX_ERROR_DISPLAY_CHARS {
            truncated = true;
            break;
        }
        if pending_space && ch != '…' {
            out.push(' ');
            out_len += 1;
        }
        pending_space = false;
        out.push(ch);
        out_len += 1;
    }
    if truncated {
        while out_len >= MAX_ERROR_DISPLAY_CHARS && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Wire telemetry island, reduced motion, and frosted blur switches with bidirectional feedback
/// suppression via `updating_switches`.
pub(super) fn wire_effects_switches(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    effects: &EffectsControls,
    updating_switches: &Rc<Cell<bool>>,
) {
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(updating_switches);
        effects.tele_island_switch.connect_state_set(move |_, show| {
            if !guard_ref.get() {
                rt.theme_state.borrow_mut().rail_show_telemetry = show;
                hooks_c.sync_rail_style_change(&rt, &coord_c);
            }
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(updating_switches);
        effects.motion_switch.connect_state_set(move |_, active| {
            if !guard_ref.get() {
                rt.theme_state.borrow_mut().reduced_motion = active;
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let guard_ref = Rc::clone(updating_switches);
        effects.frosted_switch.connect_state_set(move |_, frosted| {
            if !guard_ref.get() {
                let mut st = rt.theme_state.borrow_mut();
                st.opacity_override = resolve_frosted_opacity_override(&st.preset_id, frosted);
                drop(st);
                hooks_c.sync_theme_change(&rt, &coord_c, false);
            }
            glib::Propagation::Proceed
        });
    }
}

/// Wire the Niri compositor animations switch to persist and validate `conf/desktop-settings.kdl`
/// asynchronously via `coord.spawn_scoped` and trigger a live `LoadConfigFile` reload.
pub(super) fn wire_niri_animations_switch(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    niri_anim_switch: &gtk4::Switch,
    status_lbl: &gtk4::Label,
    loc: UiLocale,
) {
    let updating_niri_anim = Rc::new(Cell::new(false));
    let rt = runtime.clone();
    let coord_c = coord.clone();
    let st_lbl_w = status_lbl.downgrade();
    let guard_ref = Rc::clone(&updating_niri_anim);

    niri_anim_switch.connect_state_set(move |sw, want| {
        if guard_ref.get() {
            return glib::Propagation::Proceed;
        }
        if rt.read_only_mode {
            return glib::Propagation::Stop;
        }
        sw.set_sensitive(false);
        let root = rt.niri_root_config.clone();
        let target = desktop_settings_path(&root);
        let niri_c = rt.niri.clone();
        let sw_done_w = sw.downgrade();
        let guard_done = Rc::clone(&guard_ref);
        let coord_done = coord_c.clone();
        let st_done_w = st_lbl_w.clone();

        coord_c.spawn_scoped(
            &rt,
            async move {
                let load_target = target.clone();
                let mut cfg =
                    tokio::task::spawn_blocking(move || DesktopSettingsKdl::load_from(&load_target))
                        .await
                        .map_err(|e| {
                            niridesk_sys::SystemOpsError::Io(std::io::Error::other(e.to_string()))
                        })??;
                cfg.animations_enabled = want;
                cfg.save_validated(&root, &target).await?;
                if let Some(client) = niri_c
                    && let Err(err) = client
                        .action(NiriAction::LoadConfigFile { path: None })
                        .await
                {
                    tracing::warn!(%err, "niri LoadConfigFile after animations toggle failed");
                }
                Ok::<bool, niridesk_sys::SystemOpsError>(want)
            },
            move |res| {
                if let Some(sw_done) = sw_done_w.upgrade() {
                    sw_done.set_sensitive(true);
                    let next_state = match &res {
                        Ok(enabled) => *enabled,
                        Err(_) => !want,
                    };
                    guard_done.set(true);
                    sw_done.set_active(next_state);
                    sw_done.set_state(next_state);
                    guard_done.set(false);
                }
                match res {
                    Ok(enabled) => {
                        let msg = niri_anim_result_message(loc, enabled);
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.remove_css_class("nd-user-content");
                            st_done.set_text(msg);
                        }
                        coord_done.toast(msg);
                    }
                    Err(err) => {
                        let clean_err = sanitize_error_display(&err.to_string());
                        let msg = niri_anim_error_message(loc, &clean_err);
                        if let Some(st_done) = st_done_w.upgrade() {
                            st_done.add_css_class("nd-user-content");
                            st_done.set_text(&msg);
                        }
                        coord_done.toast(&msg);
                    }
                }
            },
        );
        glib::Propagation::Stop
    });
}

/// Register a cycle-safe theme updater on `hooks` using downgraded weak widget handles.
pub(super) fn register_shell_layout_updater(
    hooks: &AppearanceSyncHooks,
    layout: &LayoutControls,
    effects: &EffectsControls,
    blur_probe_badge: &gtk4::Label,
    status_lbl: &gtk4::Label,
    updating_switches: Rc<Cell<bool>>,
) {
    let style_seg_w = layout.style_seg.downgrade();
    let edge_seg_w = layout.edge_seg.downgrade();
    let corner_seg_w = layout.corner_seg.downgrade();
    let tele_w = effects.tele_island_switch.downgrade();
    let motion_w = effects.motion_switch.downgrade();
    let frosted_w = effects.frosted_switch.downgrade();
    let blur_badge_w = blur_probe_badge.downgrade();
    let st_w = status_lbl.downgrade();

    hooks.register_theme_updater(move |cfg| {
        style_seg_w.set_active(cfg.rail_style);
        edge_seg_w.set_active(cfg.rail_edge);
        corner_seg_w.set_active(cfg.resolved.corner_profile);

        let frosted = is_frosted_opacity(cfg);
        updating_switches.set(true);
        if let Some(tele) = tele_w.upgrade()
            && tele.is_active() != cfg.rail_show_telemetry
        {
            tele.set_active(cfg.rail_show_telemetry);
        }
        if let Some(motion) = motion_w.upgrade()
            && motion.is_active() != cfg.reduced_motion
        {
            motion.set_active(cfg.reduced_motion);
        }
        if let Some(frosted_sw) = frosted_w.upgrade()
            && frosted_sw.is_active() != frosted
        {
            frosted_sw.set_active(frosted);
        }
        updating_switches.set(false);

        if let Some(badge) = blur_badge_w.upgrade() {
            let kind = if frosted {
                BadgeKind::Ok
            } else {
                BadgeKind::Neutral
            };
            set_badge_state(&badge, kind, frosted_badge_label(cfg.locale, frosted));
        }

        if let Some(st) = st_w.upgrade() {
            st.remove_css_class("nd-user-content");
            st.set_text(&format_layout_summary(cfg));
        }
    });
}
