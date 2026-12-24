//! Widget tree constructor (`build_center_zone`) for `rail::status_pills::center_zone`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{MediaCommand, ShellSurface, SurfaceAction};
use tokio::sync::mpsc::UnboundedSender;

use super::CenterZoneSection;
use crate::state::{ShellModel, UiEvent};
use crate::surfaces::quick_deck::focus_timer::FocusTimerRailBadge;
use crate::surfaces::{perf_mode_icon_name, resolve_first_available_icon};

/// Build the Center Zone (`clock_btn`, `record_pill_btn`, `activity_capsule`).
pub(in crate::surfaces::rail) fn build_center_zone(
    model: &ShellModel,
    ui_tx: &UnboundedSender<UiEvent>,
) -> CenterZoneSection {
    let loc = model.locale();

    let clock_btn = gtk4::Button::new();
    clock_btn.add_css_class("nd-icon-btn");
    clock_btn.set_cursor_from_name(Some("pointer"));

    let clock_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    clock_box.set_halign(gtk4::Align::Center);
    clock_box.set_valign(gtk4::Align::Center);

    let clock_hh_label = gtk4::Label::new(Some("09"));
    clock_hh_label.add_css_class("nd-clock");
    clock_hh_label.add_css_class("nd-clock-hour");
    let clock_mm_label = gtk4::Label::new(Some("42"));
    clock_mm_label.add_css_class("nd-clock");
    clock_mm_label.add_css_class("nd-clock-minute");
    let clock_day_label = gtk4::Label::new(Some(""));
    clock_day_label.add_css_class("nd-overline");

    let clock_inline_label = gtk4::Label::new(Some("09:42"));
    clock_inline_label.add_css_class("nd-clock");
    clock_inline_label.set_visible(false);

    clock_box.append(&clock_hh_label);
    clock_box.append(&clock_mm_label);
    clock_box.append(&clock_day_label);
    clock_box.append(&clock_inline_label);
    clock_btn.set_child(Some(&clock_box));
    {
        let tx = ui_tx.clone();
        clock_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::Notifications,
                action: SurfaceAction::Toggle,
            });
        });
    }

    let recording_state = Rc::new(Cell::new((
        model.snapshot.recording_active,
        model.recording_elapsed_ms,
    )));
    let record_pill_btn = gtk4::Button::with_label(tr(loc, "● 录制", "● REC"));
    record_pill_btn.add_css_class("nd-record-pill");
    record_pill_btn.set_cursor_from_name(Some("pointer"));
    record_pill_btn.set_visible(false);
    {
        let tx = ui_tx.clone();
        record_pill_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::ToggleScreenRecord);
        });
    }

    let cast_pill_btn = gtk4::Button::with_label(tr(loc, "投屏", "CAST"));
    cast_pill_btn.add_css_class("nd-pill");
    cast_pill_btn.set_cursor_from_name(Some("pointer"));
    cast_pill_btn.set_visible(false);
    {
        let tx = ui_tx.clone();
        cast_pill_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::OpenCastMenu);
        });
    }

    let activity_capsule = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    activity_capsule.add_css_class("nd-rail-capsule");
    activity_capsule.set_halign(gtk4::Align::Center);
    activity_capsule.set_valign(gtk4::Align::Center);

    let focus_timer_btn = gtk4::Button::new();
    focus_timer_btn.add_css_class("nd-pill");
    focus_timer_btn.add_css_class("nd-icon-btn");
    focus_timer_btn.add_css_class("nd-telemetry-cell");
    focus_timer_btn.set_cursor_from_name(Some("pointer"));
    focus_timer_btn.set_visible(false);
    let focus_timer_box = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
    focus_timer_box.set_halign(gtk4::Align::Center);
    focus_timer_box.set_valign(gtk4::Align::Center);
    let focus_timer_icon = gtk4::Image::from_icon_name(resolve_first_available_icon(&[
        "alarm-symbolic",
        "preferences-system-time-symbolic",
    ]));
    focus_timer_icon.set_pixel_size(12);
    let focus_timer_label = gtk4::Label::new(None);
    focus_timer_label.add_css_class("nd-tabular");
    focus_timer_label.add_css_class("nd-telemetry-val");
    focus_timer_box.append(&focus_timer_icon);
    focus_timer_box.append(&focus_timer_label);
    focus_timer_btn.set_child(Some(&focus_timer_box));
    {
        let tx = ui_tx.clone();
        focus_timer_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::Surface {
                surface: ShellSurface::QuickDeck,
                action: SurfaceAction::Toggle,
            });
        });
    }
    let focus_timer_badge: Rc<RefCell<Option<FocusTimerRailBadge>>> = Rc::new(RefCell::new(None));

    let mpris_btn = gtk4::Button::new();
    mpris_btn.add_css_class("nd-rail-media-pill");
    mpris_btn.set_cursor_from_name(Some("pointer"));
    mpris_btn.set_visible(false);
    let mpris_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 5);
    mpris_inner.set_halign(gtk4::Align::Center);
    mpris_inner.set_valign(gtk4::Align::Center);
    let mpris_icon = gtk4::Image::from_icon_name("audio-x-generic-symbolic");
    mpris_icon.set_pixel_size(14);
    let mpris_title_label = gtk4::Label::new(None);
    mpris_title_label.add_css_class("nd-caption");
    mpris_title_label.add_css_class("nd-user-content");
    mpris_title_label.set_ellipsize(pango::EllipsizeMode::End);
    mpris_title_label.set_single_line_mode(true);
    mpris_title_label.set_max_width_chars(14);
    mpris_title_label.set_visible(false);
    mpris_inner.append(&mpris_icon);
    mpris_inner.append(&mpris_title_label);
    mpris_btn.set_child(Some(&mpris_inner));
    {
        let tx = ui_tx.clone();
        mpris_btn.connect_clicked(move |_| {
            let _ = tx.send(UiEvent::DynamicIslandRailClick);
        });
    }
    {
        let tx = ui_tx.clone();
        let mid = gtk4::GestureClick::new();
        mid.set_button(2);
        mid.connect_released(move |_, _, _, _| {
            let _ = tx.send(UiEvent::MediaControl(MediaCommand::PlayPause));
        });
        mpris_btn.add_controller(mid);
    }
    {
        let motion = gtk4::EventControllerMotion::new();
        let tx_enter = ui_tx.clone();
        motion.connect_enter(move |_, _, _| {
            let _ = tx_enter.send(UiEvent::DynamicIslandRailHover(true));
        });
        let tx_leave = ui_tx.clone();
        motion.connect_leave(move |_| {
            let _ = tx_leave.send(UiEvent::DynamicIslandRailHover(false));
        });
        mpris_btn.add_controller(motion);
    }

    let perf_mode_badge = gtk4::Image::from_icon_name(perf_mode_icon_name(model.snapshot.perf_mode));
    perf_mode_badge.set_pixel_size(16);
    perf_mode_badge.set_visible(false);

    let dnd_dot = gtk4::Image::from_icon_name("notifications-disabled-symbolic");
    dnd_dot.add_css_class("nd-badge-warn");
    dnd_dot.set_pixel_size(12);
    dnd_dot.set_visible(false);

    let mic_muted_dot = gtk4::Image::from_icon_name("microphone-disabled-symbolic");
    mic_muted_dot.add_css_class("error");
    mic_muted_dot.set_pixel_size(12);
    mic_muted_dot.set_visible(false);

    let awake_dot = gtk4::Image::from_icon_name("weather-clear-symbolic");
    awake_dot.set_pixel_size(12);
    awake_dot.set_visible(false);

    let custom_capsules_box = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    custom_capsules_box.add_css_class("nd-rail-custom-capsules");
    custom_capsules_box.set_halign(gtk4::Align::Center);
    custom_capsules_box.set_valign(gtk4::Align::Center);
    custom_capsules_box.set_visible(false);

    activity_capsule.append(&focus_timer_btn);
    activity_capsule.append(&mpris_btn);
    activity_capsule.append(&perf_mode_badge);
    activity_capsule.append(&dnd_dot);
    activity_capsule.append(&mic_muted_dot);
    activity_capsule.append(&awake_dot);
    activity_capsule.append(&custom_capsules_box);
    activity_capsule.set_visible(false);

    CenterZoneSection {
        clock_btn,
        clock_box,
        clock_hh_label,
        clock_mm_label,
        clock_day_label,
        clock_inline_label,
        record_pill_btn,
        cast_pill_btn,
        recording_state,
        activity_capsule,
        focus_timer_btn,
        focus_timer_box,
        focus_timer_icon,
        focus_timer_label,
        focus_timer_badge,
        mpris_btn,
        mpris_icon,
        mpris_title_label,
        perf_mode_badge,
        dnd_dot,
        mic_muted_dot,
        awake_dot,
        custom_capsules_box,
        last_capsules: RefCell::new(Vec::new()),
        capsule_sig: Cell::new(None),
        last_dnd_visible: Rc::new(Cell::new(false)),
        last_mic_muted_visible: Rc::new(Cell::new(false)),
        last_awake_visible: Rc::new(Cell::new(false)),
        last_perf_visible: Rc::new(Cell::new(false)),
        last_mpris_visible: Rc::new(Cell::new(false)),
        last_focus_timer_visible: Rc::new(Cell::new(false)),
        last_custom_capsules_visible: Rc::new(Cell::new(false)),
    }
}
