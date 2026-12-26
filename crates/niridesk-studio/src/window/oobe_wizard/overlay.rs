//! Modal overlay chrome, step navigation, keyboard dismissal, and lifecycle wiring for the
//! `niridesk-studio` First-Run OOBE Welcome Wizard.
//!
//! - **Owns**: `OobeHandles`, `step_badge_text`, `next_button_label`, `sync_step_chrome`,
//!   `populate_oobe_pages`, and `install_oobe_wizard_overlay`.
//! - **Does NOT own**: Individual step contents (`steps_identity_look`, `steps_readiness_keys`),
//!   shared constants (`mod.rs`), or `oobe.json` eligibility/persistence (`niridesk_sys::oobe`).
//! - **Fault-isolation & safety boundaries**:
//!   - Holds only `WeakRef` widget handles inside closures to prevent `Rc` cycles.
//!   - Skippable via top-right "Skip", `Esc`, or window close; persists `oobe.json` off-thread
//!     only when `!runtime.read_only_mode`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{mark_oobe_completed, mark_oobe_skipped};

use super::super::nav_history::{CloseJumpFn, NavigateCardFn};
use super::{OOBE_STEP_COUNT, steps_identity_look, steps_readiness_keys};
use crate::domains::{DomainCoordinator, make_pill_button, set_pointer};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Returned handles connecting the OOBE overlay to `StudioShell`, `RebuildUiCtx`, and `Ctrl+K`.
pub(in crate::window) struct OobeHandles {
    pub open_fn: Rc<dyn Fn(usize)>,
    pub close_fn: Rc<dyn Fn()>,
    pub is_open_fn: Rc<dyn Fn() -> bool>,
    pub refresh_locale_fn: Rc<dyn Fn(UiLocale)>,
}

pub(super) fn step_badge_text(step: usize, loc: UiLocale) -> String {
    let display_step = (step + 1).min(OOBE_STEP_COUNT);
    match loc {
        UiLocale::ZhCn => format!("步骤 {display_step} / {OOBE_STEP_COUNT}"),
        UiLocale::EnUs => format!("Step {display_step} of {OOBE_STEP_COUNT}"),
    }
}

pub(super) fn next_button_label(step: usize, loc: UiLocale) -> &'static str {
    if step + 1 >= OOBE_STEP_COUNT {
        tr(loc, "开始使用 NiriDesk", "Get Started")
    } else {
        tr(loc, "下一步", "Next")
    }
}

fn sync_step_chrome(
    step: usize,
    loc: UiLocale,
    stack: &gtk4::Stack,
    badge: &gtk4::Label,
    dots: &[gtk4::Box],
    back_btn: &gtk4::Button,
    next_btn: &gtk4::Button,
) {
    let page_name = format!("step-{step}");
    if stack.child_by_name(&page_name).is_some() {
        stack.set_visible_child_name(&page_name);
    }
    badge.set_text(&step_badge_text(step, loc));
    for (idx, dot) in dots.iter().enumerate() {
        dot.remove_css_class("active");
        dot.remove_css_class("done");
        if idx < step {
            dot.add_css_class("done");
        } else if idx == step {
            dot.add_css_class("active");
        }
    }
    back_btn.set_sensitive(step > 0);
    next_btn.set_label(next_button_label(step, loc));
}

#[allow(clippy::too_many_arguments)]
fn populate_oobe_pages(
    stack: &gtk4::Stack,
    runtime: &StudioRuntime,
    data_state: &Rc<RefCell<StudioInitialData>>,
    coord: &DomainCoordinator,
    on_jump_card: &Rc<dyn Fn(StudioTab, &'static str)>,
    loc: UiLocale,
) {
    while let Some(child) = stack.first_child() {
        stack.remove(&child);
    }
    let data = data_state.borrow().clone();
    let step0 = steps_identity_look::build_step_language(coord, loc);
    let step1 = steps_identity_look::build_step_appearance(runtime, coord, loc);
    let step2 = steps_readiness_keys::build_step_readiness(runtime, &data, coord, on_jump_card, loc);
    let step3 = steps_readiness_keys::build_step_shortcuts(loc);

    stack.add_named(&step0, Some("step-0"));
    stack.add_named(&step1, Some("step-1"));
    stack.add_named(&step2, Some("step-2"));
    stack.add_named(&step3, Some("step-3"));
}

#[allow(clippy::too_many_arguments)]
pub(in crate::window) fn install_oobe_wizard_overlay(
    window: &libadwaita::ApplicationWindow,
    overlay_host: &gtk4::Overlay,
    runtime: &StudioRuntime,
    data_state: &Rc<RefCell<StudioInitialData>>,
    coord: &DomainCoordinator,
    navigate_card_fn: NavigateCardFn,
    close_jump_slot: &Rc<RefCell<Option<CloseJumpFn>>>,
) -> OobeHandles {
    let init_loc = runtime.theme_state.borrow().locale;
    let current_step = Rc::new(Cell::new(0_usize));
    let prev_focus: Rc<RefCell<Option<glib::WeakRef<gtk4::Widget>>>> = Rc::new(RefCell::new(None));

    let scrim = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    scrim.add_css_class("nd-jump-scrim");
    scrim.set_hexpand(true);
    scrim.set_vexpand(true);
    scrim.set_visible(false);

    let dialog = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    dialog.add_css_class("nd-oobe-dialog");
    dialog.set_halign(gtk4::Align::Center);
    dialog.set_valign(gtk4::Align::Center);
    dialog.set_size_request(680, -1);

    // Header row: welcome title, step badge, progress dots, and skip button
    let header_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let title_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    title_col.set_hexpand(true);

    let title_lbl = gtk4::Label::new(Some(tr(
        init_loc,
        "欢迎使用 NiriDesk",
        "Welcome to NiriDesk",
    )));
    title_lbl.add_css_class("nd-section-title");
    title_lbl.set_halign(gtk4::Align::Start);

    let subtitle_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let step_badge = gtk4::Label::new(Some(&step_badge_text(0, init_loc)));
    step_badge.add_css_class("nd-badge");
    step_badge.add_css_class("nd-badge-accent");
    step_badge.add_css_class("nd-tabular");

    let dots_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    dots_row.set_valign(gtk4::Align::Center);
    let mut dots: Vec<gtk4::Box> = Vec::with_capacity(OOBE_STEP_COUNT);
    for _ in 0..OOBE_STEP_COUNT {
        let dot = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        dot.add_css_class("nd-oobe-step-dot");
        dot.set_valign(gtk4::Align::Center);
        dots_row.append(&dot);
        dots.push(dot);
    }
    subtitle_row.append(&step_badge);
    subtitle_row.append(&dots_row);
    title_col.append(&title_lbl);
    title_col.append(&subtitle_row);

    let skip_btn = make_pill_button(tr(init_loc, "跳过引导", "Skip"), false);
    skip_btn.set_valign(gtk4::Align::Center);
    set_pointer(&skip_btn);

    header_row.append(&title_col);
    header_row.append(&skip_btn);

    // Non-homogeneous stack so each step fits cleanly without oversizing
    let body_stack = gtk4::Stack::builder()
        .transition_type(if runtime.theme_state.borrow().reduced_motion {
            gtk4::StackTransitionType::None
        } else {
            gtk4::StackTransitionType::Crossfade
        })
        .transition_duration(120)
        .hhomogeneous(false)
        .vhomogeneous(false)
        .hexpand(true)
        .build();

    // Footer row: Back, hint, Next / Get Started
    let footer_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let back_btn = make_pill_button(tr(init_loc, "上一步", "Back"), false);
    back_btn.set_valign(gtk4::Align::Center);
    set_pointer(&back_btn);

    let footer_hint = gtk4::Label::new(Some(tr(
        init_loc,
        "可随时在系统总览重新打开 · 按 Esc 跳过",
        "Reopen anytime from Overview · Press Esc to skip",
    )));
    footer_hint.add_css_class("nd-caption");
    footer_hint.set_halign(gtk4::Align::Center);
    footer_hint.set_hexpand(true);

    let next_btn = gtk4::Button::with_label(next_button_label(0, init_loc));
    next_btn.add_css_class("nd-action-primary");
    next_btn.set_valign(gtk4::Align::Center);
    set_pointer(&next_btn);

    footer_row.append(&back_btn);
    footer_row.append(&footer_hint);
    footer_row.append(&next_btn);

    let sep_top = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    let sep_bottom = gtk4::Separator::new(gtk4::Orientation::Horizontal);

    dialog.append(&header_row);
    dialog.append(&sep_top);
    dialog.append(&body_stack);
    dialog.append(&sep_bottom);
    dialog.append(&footer_row);

    let revealer = gtk4::Revealer::builder()
        .transition_type(if runtime.theme_state.borrow().reduced_motion {
            gtk4::RevealerTransitionType::None
        } else {
            gtk4::RevealerTransitionType::Crossfade
        })
        .transition_duration(if runtime.theme_state.borrow().reduced_motion {
            0
        } else {
            120
        })
        .reveal_child(false)
        .halign(gtk4::Align::Center)
        .valign(gtk4::Align::Center)
        .child(&dialog)
        .build();
    scrim.append(&revealer);
    overlay_host.add_overlay(&scrim);

    let close_fn: Rc<dyn Fn()> = {
        let scrim_w = scrim.downgrade();
        let rev_w = revealer.downgrade();
        let coord_c = coord.clone();
        let prev_c = Rc::clone(&prev_focus);
        Rc::new(move || {
            coord_c.active_oobe.set(false);
            if let Some(rev) = rev_w.upgrade() {
                rev.set_reveal_child(false);
            }
            if let Some(sc) = scrim_w.upgrade() {
                sc.set_visible(false);
            }
            if let Some(weak) = prev_c.borrow_mut().take()
                && let Some(w) = weak.upgrade()
                && w.is_mapped()
                && w.is_sensitive()
            {
                let _ = w.grab_focus();
            }
        })
    };

    let persist_oobe_outcome: Rc<dyn Fn(bool)> = {
        let rt_p = runtime.clone();
        Rc::new(move |skipped: bool| {
            if rt_p.read_only_mode {
                return;
            }
            rt_p.tokio_rt.spawn_blocking(move || {
                let res = if skipped {
                    mark_oobe_skipped()
                } else {
                    mark_oobe_completed()
                };
                if let Err(err) = res {
                    tracing::warn!(?err, skipped, "failed persisting oobe.json");
                }
            });
        })
    };

    let dismiss_with_outcome: Rc<dyn Fn(bool, bool)> = {
        let close_c = Rc::clone(&close_fn);
        let persist_c = Rc::clone(&persist_oobe_outcome);
        let coord_t = coord.clone();
        let rt_t = runtime.clone();
        Rc::new(move |skipped: bool, show_toast: bool| {
            persist_c(skipped);
            close_c();
            if show_toast && !skipped {
                let loc = rt_t.theme_state.borrow().locale;
                coord_t.toast(tr(
                    loc,
                    "欢迎进入 NiriDesk，随时可在系统总览再次打开向导。",
                    "Welcome to NiriDesk. You can reopen this guide from Overview anytime.",
                ));
            }
        })
    };

    let on_jump_card: Rc<dyn Fn(StudioTab, &'static str)> = {
        let persist_c = Rc::clone(&persist_oobe_outcome);
        let close_c = Rc::clone(&close_fn);
        let nav_c = Rc::clone(&navigate_card_fn);
        Rc::new(move |tab: StudioTab, card_id: &'static str| {
            persist_c(false);
            close_c();
            nav_c(tab, card_id, false);
        })
    };

    populate_oobe_pages(&body_stack, runtime, data_state, coord, &on_jump_card, init_loc);
    sync_step_chrome(0, init_loc, &body_stack, &step_badge, &dots, &back_btn, &next_btn);

    let is_open_fn: Rc<dyn Fn() -> bool> = {
        let scrim_w = scrim.downgrade();
        Rc::new(move || scrim_w.upgrade().is_some_and(|s| s.property::<bool>("visible")))
    };

    let open_fn: Rc<dyn Fn(usize)> = {
        let win_w = window.downgrade();
        let scrim_w = scrim.downgrade();
        let rev_w = revealer.downgrade();
        let stack_w = body_stack.downgrade();
        let badge_w = step_badge.downgrade();
        let dots_w: Vec<_> = dots.iter().map(|d| d.downgrade()).collect();
        let back_w = back_btn.downgrade();
        let next_w = next_btn.downgrade();
        let step_c = Rc::clone(&current_step);
        let prev_c = Rc::clone(&prev_focus);
        let coord_c = coord.clone();
        let rt_c = runtime.clone();
        let close_jump_c = Rc::clone(close_jump_slot);

        Rc::new(move |step: usize| {
            let close_jump = close_jump_c.borrow().clone();
            if let Some(close_jump) = close_jump {
                close_jump();
            }
            let (Some(win), Some(sc), Some(rev), Some(st), Some(bdg), Some(bk), Some(nx)) = (
                win_w.upgrade(),
                scrim_w.upgrade(),
                rev_w.upgrade(),
                stack_w.upgrade(),
                badge_w.upgrade(),
                back_w.upgrade(),
                next_w.upgrade(),
            ) else {
                return;
            };
            let target_step = step.min(OOBE_STEP_COUNT - 1);
            step_c.set(target_step);
            let loc = rt_c.theme_state.borrow().locale;
            let live_dots: Vec<gtk4::Box> = dots_w.iter().filter_map(|w| w.upgrade()).collect();
            sync_step_chrome(target_step, loc, &st, &bdg, &live_dots, &bk, &nx);
            let dur = if rt_c.theme_state.borrow().reduced_motion { 0 } else { 120 };
            rev.set_transition_duration(dur);
            if !sc.property::<bool>("visible") {
                *prev_c.borrow_mut() =
                    gtk4::prelude::GtkWindowExt::focus(&win).map(|w| w.downgrade());
            }
            coord_c.active_oobe.set(true);
            sc.set_visible(true);
            rev.set_reveal_child(true);
            let _ = nx.grab_focus();
        })
    };

    let refresh_locale_fn: Rc<dyn Fn(UiLocale)> = {
        let rt_r = runtime.clone();
        let data_r = Rc::clone(data_state);
        let coord_r = coord.clone();
        let jump_r = Rc::clone(&on_jump_card);
        let step_r = Rc::clone(&current_step);
        let title_w = title_lbl.downgrade();
        let skip_w = skip_btn.downgrade();
        let hint_w = footer_hint.downgrade();
        let back_w = back_btn.downgrade();
        let next_w = next_btn.downgrade();
        let badge_w = step_badge.downgrade();
        let stack_w = body_stack.downgrade();
        let dots_w: Vec<_> = dots.iter().map(|d| d.downgrade()).collect();

        Rc::new(move |loc: UiLocale| {
            let (Some(st), Some(bdg), Some(bk), Some(nx)) = (
                stack_w.upgrade(),
                badge_w.upgrade(),
                back_w.upgrade(),
                next_w.upgrade(),
            ) else {
                return;
            };
            if let Some(t) = title_w.upgrade() {
                t.set_text(tr(loc, "欢迎使用 NiriDesk", "Welcome to NiriDesk"));
            }
            if let Some(sk) = skip_w.upgrade() {
                sk.set_label(tr(loc, "跳过引导", "Skip"));
            }
            if let Some(h) = hint_w.upgrade() {
                h.set_text(tr(
                    loc,
                    "可随时在系统总览重新打开 · 按 Esc 跳过",
                    "Reopen anytime from Overview · Press Esc to skip",
                ));
            }
            bk.set_label(tr(loc, "上一步", "Back"));
            populate_oobe_pages(&st, &rt_r, &data_r, &coord_r, &jump_r, loc);
            let live_dots: Vec<gtk4::Box> = dots_w.iter().filter_map(|w| w.upgrade()).collect();
            sync_step_chrome(step_r.get(), loc, &st, &bdg, &live_dots, &bk, &nx);
        })
    };

    // Wire Skip, Back, Next buttons using weak refs
    {
        let dismiss_c = Rc::clone(&dismiss_with_outcome);
        skip_btn.connect_clicked(move |_| dismiss_c(true, false));
    }
    {
        let step_c = Rc::clone(&current_step);
        let rt_c = runtime.clone();
        let stack_w = body_stack.downgrade();
        let badge_w = step_badge.downgrade();
        let dots_w: Vec<_> = dots.iter().map(|d| d.downgrade()).collect();
        let back_w = back_btn.downgrade();
        let next_w = next_btn.downgrade();
        back_btn.connect_clicked(move |_| {
            let prev = step_c.get().saturating_sub(1);
            step_c.set(prev);
            let loc = rt_c.theme_state.borrow().locale;
            if let (Some(st), Some(bdg), Some(bk), Some(nx)) = (
                stack_w.upgrade(),
                badge_w.upgrade(),
                back_w.upgrade(),
                next_w.upgrade(),
            ) {
                let live_dots: Vec<gtk4::Box> = dots_w.iter().filter_map(|w| w.upgrade()).collect();
                sync_step_chrome(prev, loc, &st, &bdg, &live_dots, &bk, &nx);
            }
        });
    }
    {
        let step_c = Rc::clone(&current_step);
        let rt_c = runtime.clone();
        let dismiss_c = Rc::clone(&dismiss_with_outcome);
        let stack_w = body_stack.downgrade();
        let badge_w = step_badge.downgrade();
        let dots_w: Vec<_> = dots.iter().map(|d| d.downgrade()).collect();
        let back_w = back_btn.downgrade();
        let next_w = next_btn.downgrade();
        next_btn.connect_clicked(move |_| {
            let cur = step_c.get();
            if cur + 1 >= OOBE_STEP_COUNT {
                dismiss_c(false, true);
                return;
            }
            let next = cur + 1;
            step_c.set(next);
            let loc = rt_c.theme_state.borrow().locale;
            if let (Some(st), Some(bdg), Some(bk), Some(nx)) = (
                stack_w.upgrade(),
                badge_w.upgrade(),
                back_w.upgrade(),
                next_w.upgrade(),
            ) {
                let live_dots: Vec<gtk4::Box> = dots_w.iter().filter_map(|w| w.upgrade()).collect();
                sync_step_chrome(next, loc, &st, &bdg, &live_dots, &bk, &nx);
            }
        });
    }

    // Press Esc while OOBE is visible to skip cleanly
    {
        let esc_ctrl = gtk4::EventControllerKey::new();
        esc_ctrl.set_propagation_phase(gtk4::PropagationPhase::Capture);
        let is_open_c = Rc::clone(&is_open_fn);
        let dismiss_c = Rc::clone(&dismiss_with_outcome);
        esc_ctrl.connect_key_pressed(move |_, keyval, _, _| {
            if keyval == gdk4::Key::Escape && is_open_c() {
                dismiss_c(true, false);
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        window.add_controller(esc_ctrl);
    }

    // Closing the Studio window while OOBE is active marks skipped so next login stays quiet
    {
        let coord_c = coord.clone();
        let persist_c = Rc::clone(&persist_oobe_outcome);
        window.connect_close_request(move |_| {
            if coord_c.active_oobe.get() {
                persist_c(true);
            }
            glib::Propagation::Proceed
        });
    }

    OobeHandles {
        open_fn,
        close_fn,
        is_open_fn,
        refresh_locale_fn,
    }
}
