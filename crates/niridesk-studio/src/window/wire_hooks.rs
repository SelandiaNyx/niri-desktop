//! Runtime hook wiring for Studio: locale switching, header quick toggles, async
//! hydration applier, periodic IPC heartbeat, and destroy cleanup.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use libadwaita::prelude::*;
use niridesk_design::ColorMode;
use niridesk_ipc::{DaemonRequest, DaemonResponse, IpcClient, StudioTab, UiLocale};

use super::nav_history::{CloseJumpFn, format_ipc_status_line, format_niri_version_badge};
use super::rebuild_ui::build_domain_page;
use crate::domains::DomainCoordinator;
use crate::i18n_helpers::localize_gtk_stock_chrome;
use crate::runtime::{StudioInitialData, StudioRuntime};
use crate::search_jump::{JumpItem, build_jump_catalog};

pub(super) struct WireHooksCtx<'a> {
    pub(super) window: &'a libadwaita::ApplicationWindow,
    pub(super) stack: &'a gtk4::Stack,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) runtime: &'a StudioRuntime,
    pub(super) data_state: &'a Rc<RefCell<StudioInitialData>>,
    pub(super) rebuild_all_fn: &'a Rc<dyn Fn()>,
    pub(super) activate_tab_only_fn: &'a Rc<dyn Fn(StudioTab)>,
    pub(super) sync_back_btn_fn: &'a Rc<dyn Fn()>,
    pub(super) jump_catalog: &'a Rc<RefCell<Vec<JumpItem>>>,
    pub(super) hydrated_once: &'a Rc<Cell<bool>>,
    pub(super) pending_post_hydrate_card: &'a Rc<RefCell<Option<(StudioTab, String)>>>,
    pub(super) close_jump_slot: &'a Rc<RefCell<Option<CloseJumpFn>>>,
    pub(super) niri_badge: &'a gtk4::Label,
    pub(super) footer_ipc_dot: &'a gtk4::Box,
    pub(super) footer_ipc_val: &'a gtk4::Label,
    pub(super) hdr_mode_btn: &'a gtk4::Button,
    pub(super) hdr_loc_btn: &'a gtk4::Button,
}

const MAX_NIRI_VERSION_CHARS: usize = 64;

/// Returns `true` for the canonical 17 Unicode Bidi override/isolate/mark and zero-width
/// format characters that can reorder or conceal glyphs in single-line GTK labels.
fn is_bidi_or_invisible_format(ch: char) -> bool {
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

/// Normalize external `niri --version` output before badge formatting: collapse whitespace
/// (including `\r`, `\n`, `\t`, NBSP) to single ASCII `' '` *before* stripping control and
/// Bidi/zero-width format characters, bounded to `MAX_NIRI_VERSION_CHARS`.
fn sanitize_niri_version_badge_input(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_NIRI_VERSION_CHARS.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;

    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > MAX_NIRI_VERSION_CHARS {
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
        while out_len >= MAX_NIRI_VERSION_CHARS && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

pub(super) struct WiredHooks {
    pub(super) set_locale_fn: Rc<dyn Fn(UiLocale)>,
    pub(super) apply_hydrated_fn: Rc<dyn Fn(StudioInitialData)>,
}

pub(super) fn wire_studio_hooks(ctx: WireHooksCtx<'_>) -> WiredHooks {
    let window = ctx.window;
    let stack = ctx.stack;
    let coord = ctx.coord;
    let runtime = ctx.runtime;
    let data_state = ctx.data_state;
    let rebuild_all_fn = ctx.rebuild_all_fn;
    let activate_tab_only_fn = ctx.activate_tab_only_fn;
    let sync_back_btn_fn = ctx.sync_back_btn_fn;
    let jump_catalog = ctx.jump_catalog;
    let hydrated_once = ctx.hydrated_once;
    let pending_post_hydrate_card = ctx.pending_post_hydrate_card;
    let close_jump_slot = ctx.close_jump_slot;
    let niri_badge_h = ctx.niri_badge.downgrade();
    let footer_ipc_dot_h = ctx.footer_ipc_dot.downgrade();
    let footer_ipc_h = ctx.footer_ipc_val.downgrade();
    let hdr_mode_m = ctx.hdr_mode_btn.clone();
    let hdr_loc_m = ctx.hdr_loc_btn.clone();
    let footer_ipc_dot = ctx.footer_ipc_dot;
    let footer_ipc_val = ctx.footer_ipc_val;

    // Populate initial 11 pages & grouped rail immediately
    rebuild_all_fn();
    gtk4::prelude::GtkWindowExt::set_focus(window, gtk4::Widget::NONE);

    // Direct synchronous `set_locale_fn` (for external callers, self-test, and screenshot runner)
    let set_locale_fn: Rc<dyn Fn(UiLocale)> = {
        let rt_loc = runtime.clone();
        let rb_loc = Rc::clone(rebuild_all_fn);
        Rc::new(move |new_locale: UiLocale| {
            let changed = {
                let mut cfg = rt_loc.theme_state.borrow_mut();
                if cfg.locale == new_locale {
                    false
                } else {
                    cfg.locale = new_locale;
                    cfg.recompute();
                    true
                }
            };
            if changed {
                let snap = rt_loc.theme_state.borrow().clone();
                rt_loc.persist_and_broadcast_locale(&snap);
            }
            rb_loc();
        })
    };

    // Coalesce deferred locale switches and cancel any queued idle on window destroy so rapid
    // clicks do not stack duplicate rebuilds and destroyed windows are never rebuilt.
    let pending_locale_sid: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    let schedule_locale_switch: Rc<dyn Fn(UiLocale)> = {
        let set_loc = Rc::clone(&set_locale_fn);
        let sid_slot = Rc::clone(&pending_locale_sid);
        let win_w = window.downgrade();
        Rc::new(move |target_locale: UiLocale| {
            let prev = sid_slot.borrow_mut().take();
            if let Some(sid) = prev {
                sid.remove();
            }
            let sl = Rc::clone(&set_loc);
            let slot_cb = Rc::clone(&sid_slot);
            let win_cb = win_w.clone();
            let sid = glib::idle_add_local_once(move || {
                *slot_cb.borrow_mut() = None;
                if win_cb.upgrade().is_none() {
                    return;
                }
                sl(target_locale);
            });
            *sid_slot.borrow_mut() = Some(sid);
        })
    };

    // Wire `coord.locale_switch_hook` (invoked from Domain 1 `Appearance` language buttons;
    // deferred via `idle_add_local_once` so child button signal emission unwinds cleanly first!)
    *coord.locale_switch_hook.borrow_mut() = Some(Rc::clone(&schedule_locale_switch));

    // Wire Header Dark/Light & Locale quick toggles
    {
        let rt_mode = runtime.clone();
        let coord_mode = coord.clone();
        hdr_mode_m.connect_clicked(move |_| {
            let snap = {
                let mut cfg = rt_mode.theme_state.borrow_mut();
                cfg.mode = match cfg.mode {
                    ColorMode::Dark => ColorMode::Light,
                    ColorMode::Light => ColorMode::Dark,
                };
                cfg.recompute();
                cfg.clone()
            };
            coord_mode.notify_theme_changed(&snap);
            rt_mode.persist_and_broadcast_theme(&snap);
        });
    }
    {
        let rt_loc = runtime.clone();
        let sched = Rc::clone(&schedule_locale_switch);
        hdr_loc_m.connect_clicked(move |_| {
            let next_loc = match rt_loc.theme_state.borrow().locale {
                UiLocale::ZhCn => UiLocale::EnUs,
                UiLocale::EnUs => UiLocale::ZhCn,
            };
            sched(next_loc);
        });
    }

    // Hydrated async system data applier (invoked after `<60ms` fast window presentation)
    let apply_hydrated_fn: Rc<dyn Fn(StudioInitialData)> = {
        let rt_h = runtime.clone();
        let data_h = Rc::clone(data_state);
        let rb_h = Rc::clone(rebuild_all_fn);
        let coord_h = coord.clone();
        let win_h = window.downgrade();
        let stack_h = stack.downgrade();
        let jump_cat_h = Rc::clone(jump_catalog);
        let sw_h = Rc::clone(activate_tab_only_fn);
        let sync_back_h = Rc::clone(sync_back_btn_fn);
        let hydrated_h = Rc::clone(hydrated_once);
        let pending_card_h = Rc::clone(pending_post_hydrate_card);

        Rc::new(move |hydrated: StudioInitialData| {
            hydrated_h.set(true);
            coord_h.set_hydrated(true);
            let pending_jump = pending_card_h.borrow_mut().take();
            if let Some(scale) = crate::runtime::primary_niri_output(
                &hydrated.niri_outputs,
                hydrated.primary_output_name.as_deref(),
            )
            .and_then(|o| o.logical.as_ref().map(|l| l.scale))
            .filter(|s| s.is_finite() && (0.5..=4.0).contains(s))
            {
                rt_h.theme_state.borrow_mut().output_scale = scale;
            }
            let (Some(win_now), Some(stack_now)) = (win_h.upgrade(), stack_h.upgrade()) else {
                return;
            };
            let active_tab = *coord_h.active_tab.borrow();
            let focus_is_editing = gtk4::prelude::GtkWindowExt::focus(&win_now).is_some_and(|w| {
                w.is::<gtk4::TextView>()
                    || w.is::<gtk4::Entry>()
                    || w.is::<gtk4::SearchEntry>()
                    || w.is::<gtk4::PasswordEntry>()
                    || w.is::<gtk4::Text>()
            });
            let preserve_active = coord_h.editor_dirty.get()
                || coord_h.active_revert_dialog.get()
                || coord_h.active_oobe.get()
                || focus_is_editing;

            *jump_cat_h.borrow_mut() = build_jump_catalog(&hydrated.keybinds);
            *data_h.borrow_mut() = hydrated;

            if !preserve_active {
                rb_h();
                if let Some((jtab, jcard)) = pending_jump
                    && *coord_h.active_tab.borrow() == jtab
                {
                    coord_h.scroll_and_flash_card(&jcard);
                }
                return;
            }

            // Preserve the user's active tab/input/dialog while hydrating all other domains cleanly.
            // If Home stayed mounted (e.g. Ctrl+K open during cold start), fire its deferred
            // secondary probes in place without tearing down focused widgets.
            coord_h.fire_hydrated_callbacks();
            let data_snap = data_h.borrow().clone();
            let loc = rt_h.theme_state.borrow().locale;
            if let Some(nb) = niri_badge_h.upgrade() {
                let clean_ver = data_snap
                    .niri_version
                    .as_deref()
                    .map(sanitize_niri_version_badge_input);
                nb.set_text(&format_niri_version_badge(clean_ver.as_deref(), loc));
            }
            if let Some(dot) = footer_ipc_dot_h.upgrade() {
                if data_snap.daemon_online {
                    dot.add_css_class("ok");
                } else {
                    dot.remove_css_class("ok");
                }
            }
            if let Some(fi) = footer_ipc_h.upgrade() {
                let line = format_ipc_status_line(data_snap.daemon_online, data_snap.daemon_pid, loc);
                fi.set_text(&line);
                fi.set_tooltip_text(Some(&line));
            }
            let prev_transition = stack_now.transition_type();
            stack_now.set_transition_type(gtk4::StackTransitionType::None);
            for tab in StudioTab::ALL {
                if tab == active_tab
                    || (tab == StudioTab::ConfigsAudit && coord_h.editor_dirty.get())
                {
                    continue;
                }
                // Prune detached tab's card anchors, sub-tab routes, and theme listeners first
                // so orphaned widgets (e.g. QuickTile badges) never leak in memory.
                coord_h.prune_tab(tab);
                if let Some(old_child) = stack_now.child_by_name(tab.as_slug()) {
                    stack_now.remove(&old_child);
                }
                coord_h.set_building_tab(Some(tab));
                let new_child = build_domain_page(tab, &rt_h, &data_snap, &coord_h);
                coord_h.set_building_tab(None);
                stack_now.add_named(&new_child, Some(tab.as_slug()));
            }
            localize_gtk_stock_chrome(win_now.upcast_ref::<gtk4::Widget>(), loc);
            sw_h(active_tab);
            sync_back_h();
            stack_now.set_transition_type(prev_transition);
            if let Some((jtab, jcard)) = pending_jump
                && *coord_h.active_tab.borrow() == jtab
            {
                coord_h.scroll_and_flash_card(&jcard);
            }
        })
    };

    // Periodic lightweight daemon connection heartbeat when running interactively
    let heartbeat_src: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
    if !runtime.read_only_mode {
        let sock = runtime.socket_path.clone();
        let rt_hb = runtime.clone();
        let ipc_dot_weak = footer_ipc_dot.downgrade();
        let ipc_lbl_weak = footer_ipc_val.downgrade();
        let win_weak = window.downgrade();
        let hb_tick = Rc::clone(&heartbeat_src);

        let sid = glib::timeout_add_seconds_local(4, move || {
            let Some(win) = win_weak.upgrade() else {
                *hb_tick.borrow_mut() = None;
                return glib::ControlFlow::Break;
            };
            if !win.is_mapped() {
                return glib::ControlFlow::Continue;
            }
            let s_path = sock.clone();
            let dot_weak = ipc_dot_weak.clone();
            let lbl_weak = ipc_lbl_weak.clone();
            let win_done = win_weak.clone();
            let loc_now = rt_hb.theme_state.borrow().locale;
            rt_hb.spawn_on_main(
                async move {
                    tokio::time::timeout(
                        Duration::from_millis(200),
                        IpcClient::send_oneshot(&s_path, DaemonRequest::Ping),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                },
                move |resp_opt| {
                    let (Some(win_now), Some(lbl_done)) =
                        (win_done.upgrade(), lbl_weak.upgrade())
                    else {
                        return;
                    };
                    if !win_now.is_mapped() {
                        return;
                    }
                    match resp_opt {
                        Some(DaemonResponse::Pong { pid, .. }) => {
                            let line = format_ipc_status_line(true, Some(pid), loc_now);
                            lbl_done.set_text(&line);
                            lbl_done.set_tooltip_text(Some(&line));
                            if let Some(d) = dot_weak.upgrade() {
                                d.add_css_class("ok");
                            }
                        }
                        _ => {
                            let line = format_ipc_status_line(false, None, loc_now);
                            lbl_done.set_text(&line);
                            lbl_done.set_tooltip_text(Some(&line));
                            if let Some(d) = dot_weak.upgrade() {
                                d.remove_css_class("ok");
                            }
                        }
                    }
                },
            );
            glib::ControlFlow::Continue
        });
        *heartbeat_src.borrow_mut() = Some(sid);
    }

    {
        let coord_d = coord.clone();
        let close_d = Rc::clone(close_jump_slot);
        let hb_destroy = Rc::clone(&heartbeat_src);
        let loc_destroy = Rc::clone(&pending_locale_sid);
        window.connect_destroy(move |_| {
            let hb_sid = hb_destroy.borrow_mut().take();
            if let Some(sid) = hb_sid {
                sid.remove();
            }
            let loc_sid = loc_destroy.borrow_mut().take();
            if let Some(sid) = loc_sid {
                sid.remove();
            }
            coord_d.clear_for_rebuild();
            *coord_d.locale_switch_hook.borrow_mut() = None;
            *coord_d.navigate_card_hook.borrow_mut() = None;
            *close_d.borrow_mut() = None;
        });
    }

    WiredHooks {
        set_locale_fn,
        apply_hydrated_fn,
    }
}
