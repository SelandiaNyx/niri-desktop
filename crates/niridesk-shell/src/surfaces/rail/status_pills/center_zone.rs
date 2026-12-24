//! Center-zone `Spatial Rail` widgets: tabular clock, recording pill, dynamic cast pill,
//! focus timer pill, MPRIS media pill, declarative custom capsules, and activity indicators.
//!
//! - **Owns**: `CenterZoneSection`, `build_center_zone`, and all `CenterZoneSection` sync methods.
//! - **Does NOT own**: End-zone Quick Controls / Actions pods (`controls_build`, `controls_sync`)
//!   or pure helpers (`helpers`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, MediaCommand, PerfMode, ShellSurface, SurfaceAction, UiLocale};
use niridesk_sys::{EvaluatedRailCapsule, MprisPlaybackStatus, RailClockFormat, format_rail_clock};
use tokio::sync::mpsc::UnboundedSender;

use super::super::islands::RailIslandHost;
use super::super::layout_reflow::RailCellDims;
use super::super::set_accessible_tooltip;
use super::helpers::{
    apply_focus_timer_badge_widgets, compute_activity_capsule_sig, render_recording_pill,
};
use crate::state::{ShellModel, UiEvent, local_clock_parts};
use crate::surfaces::quick_deck::focus_timer::{FocusTimerRailBadge, RailBadgeCallback};
use crate::surfaces::{perf_mode_icon_name, resolve_first_available_icon};

/// Center-zone clock, screen-recording pill, and activity capsule widgets.
pub(in crate::surfaces::rail) struct CenterZoneSection {
    pub clock_btn: gtk4::Button,
    pub clock_box: gtk4::Box,
    pub clock_hh_label: gtk4::Label,
    pub clock_mm_label: gtk4::Label,
    pub clock_day_label: gtk4::Label,
    pub clock_inline_label: gtk4::Label,
    pub record_pill_btn: gtk4::Button,
    pub cast_pill_btn: gtk4::Button,
    pub recording_state: Rc<Cell<(bool, u64)>>,
    pub activity_capsule: gtk4::Box,
    pub focus_timer_btn: gtk4::Button,
    pub focus_timer_box: gtk4::Box,
    pub focus_timer_icon: gtk4::Image,
    pub focus_timer_label: gtk4::Label,
    pub focus_timer_badge: Rc<RefCell<Option<FocusTimerRailBadge>>>,
    pub mpris_btn: gtk4::Button,
    pub mpris_icon: gtk4::Image,
    pub mpris_title_label: gtk4::Label,
    pub perf_mode_badge: gtk4::Image,
    pub dnd_dot: gtk4::Image,
    pub mic_muted_dot: gtk4::Image,
    pub awake_dot: gtk4::Image,
    pub custom_capsules_box: gtk4::Box,
    last_capsules: RefCell<Vec<EvaluatedRailCapsule>>,
    capsule_sig: Cell<u64>,
    last_dnd_visible: Rc<Cell<bool>>,
    last_mic_muted_visible: Rc<Cell<bool>>,
    last_awake_visible: Rc<Cell<bool>>,
    last_perf_visible: Rc<Cell<bool>>,
    last_mpris_visible: Rc<Cell<bool>>,
    last_focus_timer_visible: Rc<Cell<bool>>,
    last_custom_capsules_visible: Rc<Cell<bool>>,
}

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

    let perf_mode_badge =
        gtk4::Image::from_icon_name(perf_mode_icon_name(model.snapshot.perf_mode));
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
        capsule_sig: Cell::new(0),
        last_dnd_visible: Rc::new(Cell::new(false)),
        last_mic_muted_visible: Rc::new(Cell::new(false)),
        last_awake_visible: Rc::new(Cell::new(false)),
        last_perf_visible: Rc::new(Cell::new(false)),
        last_mpris_visible: Rc::new(Cell::new(false)),
        last_focus_timer_visible: Rc::new(Cell::new(false)),
        last_custom_capsules_visible: Rc::new(Cell::new(false)),
    }
}

impl CenterZoneSection {
    /// Refresh tabular clock using the user's configured [`RailClockFormat`] and lunar toggle.
    pub fn refresh_clock(
        &self,
        loc: UiLocale,
        horizontal: bool,
        clock_format: RailClockFormat,
        show_lunar: bool,
    ) {
        let (y, m, d, dow, hh, mm) = local_clock_parts();
        let formatted = format_rail_clock(y, m, d, dow, hh, mm, loc, clock_format, show_lunar);

        self.clock_hh_label.set_text(&formatted.stacked_hh);
        self.clock_mm_label.set_text(&formatted.stacked_mm);
        if let Some(ref sub) = formatted.stacked_sub {
            self.clock_day_label.set_text(sub);
            self.clock_day_label.set_visible(!horizontal);
        } else {
            self.clock_day_label.set_visible(false);
        }
        self.clock_inline_label.set_text(&formatted.inline_text);

        self.clock_hh_label.set_visible(!horizontal);
        self.clock_mm_label.set_visible(!horizontal);
        self.clock_inline_label.set_visible(horizontal);

        let clock_tip = match loc {
            UiLocale::ZhCn => format!("{} · 通知与日历 (Mod+N)", formatted.tooltip_date),
            UiLocale::EnUs => format!(
                "{} · Notifications & Calendar (Mod+N)",
                formatted.tooltip_date
            ),
        };
        self.clock_day_label.set_tooltip_text(None);
        self.clock_inline_label.set_tooltip_text(None);
        set_accessible_tooltip(&self.clock_btn, &clock_tip);
    }

    /// Synchronize evaluated zero-script declarative status capsules inside the Activity Capsule.
    pub fn sync_custom_capsules(&self, model: &ShellModel, horizontal: bool) {
        let caps = &model.evaluated_rail_capsules;
        let same_orient = (self.custom_capsules_box.orientation() == gtk4::Orientation::Horizontal)
            == horizontal;
        if same_orient && *self.last_capsules.borrow() == *caps {
            return;
        }
        *self.last_capsules.borrow_mut() = caps.clone();
        self.custom_capsules_box.set_orientation(if horizontal {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        });
        while let Some(child) = self.custom_capsules_box.first_child() {
            self.custom_capsules_box.remove(&child);
        }
        for cap in caps.iter().take(4) {
            let txt = if horizontal {
                cap.text.clone()
            } else {
                cap.text.chars().take(3).collect()
            };
            let lbl = gtk4::Label::new(Some(&txt));
            lbl.add_css_class("nd-pill");
            lbl.add_css_class("nd-tabular");
            lbl.add_css_class("nd-user-content");
            lbl.set_single_line_mode(true);
            if cap.warn {
                lbl.add_css_class("nd-badge-warn");
            }
            lbl.set_tooltip_text(Some(&cap.tooltip));
            self.custom_capsules_box.append(&lbl);
        }
        let has_any = !caps.is_empty();
        self.custom_capsules_box.set_visible(has_any);
        self.last_custom_capsules_visible.set(has_any);
        self.update_capsule_visibility();
    }

    pub fn is_inline_clock_visible(&self) -> bool {
        self.clock_inline_label.property::<bool>("visible")
            && !self.clock_hh_label.property::<bool>("visible")
    }

    pub fn sync_recording_pill(&self, model: &ShellModel, horizontal: bool, rail_w: i32) {
        let loc = model.locale();
        self.recording_state
            .set((model.snapshot.recording_active, model.recording_elapsed_ms));
        render_recording_pill(
            &self.record_pill_btn,
            model.snapshot.recording_active,
            model.recording_elapsed_ms,
            horizontal,
            rail_w,
            loc,
        );
    }

    pub fn sync_cast_pill(&self, model: &ShellModel, horizontal: bool, rail_w: i32) {
        let loc = model.locale();
        let count = model.niri.casts.len();
        if count == 0 {
            let hidden_lbl = tr(loc, "投屏", "CAST");
            if self.cast_pill_btn.label().as_deref() != Some(hidden_lbl) {
                self.cast_pill_btn.set_label(hidden_lbl);
            }
            if self.cast_pill_btn.is_visible() {
                self.cast_pill_btn.set_visible(false);
            }
            return;
        }
        let is_dynamic = model.niri.has_dynamic_cast();
        let dims = RailCellDims::for_rail(rail_w);
        if horizontal {
            let label = match loc {
                UiLocale::ZhCn => {
                    if is_dynamic {
                        format!("动态投屏 {count}")
                    } else {
                        format!("投屏 {count}")
                    }
                }
                UiLocale::EnUs => {
                    if is_dynamic {
                        format!("DYN {count}")
                    } else {
                        format!("CAST {count}")
                    }
                }
            };
            self.cast_pill_btn.set_label(&label);
            self.cast_pill_btn.set_size_request(-1, dims.pod_btn_dim);
        } else {
            self.cast_pill_btn.set_label(&count.min(9).to_string());
            self.cast_pill_btn
                .set_size_request(dims.compact_record_dim, dims.compact_record_dim.min(28));
        }
        let tip = match (loc, is_dynamic) {
            (UiLocale::ZhCn, true) => {
                format!("{count} 路活跃投屏（含动态目标）· 点击管理或切换目标")
            }
            (UiLocale::ZhCn, false) => {
                format!("{count} 路活跃投屏（固定目标）· 点击查看或停止")
            }
            (UiLocale::EnUs, true) => {
                format!("{count} active cast(s) (dynamic) · Click to switch target")
            }
            (UiLocale::EnUs, false) => {
                format!("{count} active cast(s) (fixed) · Click to inspect or stop")
            }
        };
        set_accessible_tooltip(&self.cast_pill_btn, &tip);
        self.cast_pill_btn.set_visible(true);
    }

    /// Fast `O(1)` update of just the DND micro-status indicator inside the Activity Capsule.
    pub fn sync_dnd_indicator(&self, dnd_enabled: bool, loc: UiLocale) {
        if self.last_dnd_visible.get() == dnd_enabled
            && self.dnd_dot.tooltip_text().is_some()
        {
            return;
        }
        self.last_dnd_visible.set(dnd_enabled);
        self.capsule_sig.set(0); // Force full capsule resync on next `sync_activity_capsule`
        set_accessible_tooltip(
            &self.dnd_dot,
            tr(loc, "勿扰模式已开启", "Do Not Disturb Enabled"),
        );
        self.dnd_dot.set_visible(dnd_enabled);
        self.update_capsule_visibility();
    }

    fn update_capsule_visibility(&self) {
        let any = self.last_focus_timer_visible.get()
            || self.last_mpris_visible.get()
            || self.last_perf_visible.get()
            || self.last_dnd_visible.get()
            || self.last_mic_muted_visible.get()
            || self.last_awake_visible.get()
            || self.last_custom_capsules_visible.get();
        self.activity_capsule.set_visible(any);
    }

    /// Update the ambient Focus Timer pill from an explicit badge (`None` hides cleanly).
    #[cfg(test)]
    pub fn sync_focus_timer_badge(
        &self,
        badge: Option<&FocusTimerRailBadge>,
        horizontal: bool,
        rail_w: i32,
        loc: UiLocale,
    ) {
        *self.focus_timer_badge.borrow_mut() = badge.filter(|b| b.running).cloned();
        apply_focus_timer_badge_widgets(
            badge,
            horizontal,
            rail_w,
            loc,
            &self.focus_timer_btn,
            &self.focus_timer_box,
            &self.focus_timer_icon,
            &self.focus_timer_label,
            &self.last_focus_timer_visible,
            &self.activity_capsule,
            &self.last_mpris_visible,
            &self.last_perf_visible,
            &self.last_dnd_visible,
            &self.last_mic_muted_visible,
            &self.last_awake_visible,
        );
    }

    /// Re-render the cached Focus Timer pill after a locale, width, or 4-edge orientation change.
    pub fn sync_focus_timer_from_cache(&self, horizontal: bool, rail_w: i32, loc: UiLocale) {
        let cached = self.focus_timer_badge.borrow().clone();
        apply_focus_timer_badge_widgets(
            cached.as_ref(),
            horizontal,
            rail_w,
            loc,
            &self.focus_timer_btn,
            &self.focus_timer_box,
            &self.focus_timer_icon,
            &self.focus_timer_label,
            &self.last_focus_timer_visible,
            &self.activity_capsule,
            &self.last_mpris_visible,
            &self.last_perf_visible,
            &self.last_dnd_visible,
            &self.last_mic_muted_visible,
            &self.last_awake_visible,
        );
    }

    /// Build a self-contained main-thread subscription callback for `focus_timer::subscribe_rail_badge`.
    pub(in crate::surfaces::rail) fn make_focus_timer_listener(
        &self,
        host: RailIslandHost,
        current_edge: Rc<Cell<DockEdge>>,
        current_rail_w: Rc<Cell<i32>>,
        locale: Rc<Cell<UiLocale>>,
    ) -> RailBadgeCallback {
        let badge_slot = Rc::clone(&self.focus_timer_badge);
        let btn = self.focus_timer_btn.clone();
        let inner = self.focus_timer_box.clone();
        let icon = self.focus_timer_icon.clone();
        let label = self.focus_timer_label.clone();
        let last_focus = Rc::clone(&self.last_focus_timer_visible);
        let capsule = self.activity_capsule.clone();
        let last_mpris = Rc::clone(&self.last_mpris_visible);
        let last_perf = Rc::clone(&self.last_perf_visible);
        let last_dnd = Rc::clone(&self.last_dnd_visible);
        let last_mic = Rc::clone(&self.last_mic_muted_visible);
        let last_awake = Rc::clone(&self.last_awake_visible);

        Rc::new(move |badge: Option<FocusTimerRailBadge>| {
            let prev_vis = last_focus.get();
            *badge_slot.borrow_mut() = badge.as_ref().filter(|b| b.running).cloned();
            apply_focus_timer_badge_widgets(
                badge.as_ref(),
                current_edge.get().is_horizontal(),
                current_rail_w.get(),
                locale.get(),
                &btn,
                &inner,
                &icon,
                &label,
                &last_focus,
                &capsule,
                &last_mpris,
                &last_perf,
                &last_dnd,
                &last_mic,
                &last_awake,
            );
            if prev_vis != last_focus.get() {
                host.sync_dynamic_offsets();
            }
        })
    }

    pub fn sync_activity_capsule(&self, model: &ShellModel, loc: UiLocale, horizontal: bool) {
        let mpris_playing = model
            .mpris
            .as_ref()
            .is_some_and(|t| t.status == MprisPlaybackStatus::Playing);
        let show_media_cfg = model.rail_layout.show_media_capsule;
        let show_dots_cfg = model.rail_layout.show_activity_dots;
        // Keep the Dynamic Island media pill visible for Playing, Paused, AND Stopped players
        // so paused or just-finished tracks can still be resumed or skipped previous/next.
        let mpris_visible = show_media_cfg && model.mpris.is_some();
        let island_open = model
            .snapshot
            .open_surfaces
            .iter()
            .any(|s| s == "niridesk-island");
        let (mpris_title, mpris_artist) = model.mpris.as_ref().map_or(("", ""), |t| {
            let title = if t.title.trim().is_empty() {
                t.player_identity.trim()
            } else {
                t.title.trim()
            };
            (title, t.artist.trim())
        });
        let dnd_enabled = show_dots_cfg && model.snapshot.dnd_enabled;
        let mic_muted = show_dots_cfg && model.snapshot.mic_muted;
        let idle_inhibited = show_dots_cfg && model.snapshot.idle_inhibited;

        let mut sig = compute_activity_capsule_sig(
            loc,
            dnd_enabled,
            mic_muted,
            idle_inhibited,
            model.snapshot.perf_mode,
            mpris_visible,
            mpris_playing,
            mpris_title,
            mpris_artist,
        );
        sig ^= (u64::from(horizontal) << 62)
            ^ (u64::from(island_open) << 61)
            ^ (u64::from(show_media_cfg) << 60)
            ^ (u64::from(show_dots_cfg) << 59);
        if self.capsule_sig.get() == sig {
            return;
        }
        self.capsule_sig.set(sig);

        set_accessible_tooltip(
            &self.dnd_dot,
            tr(loc, "勿扰模式已开启", "Do Not Disturb Enabled"),
        );
        set_accessible_tooltip(
            &self.mic_muted_dot,
            tr(loc, "麦克风已静音", "Microphone Muted"),
        );
        set_accessible_tooltip(
            &self.awake_dot,
            tr(loc, "常亮防休眠已开启", "Stay Awake Enabled"),
        );

        let icon_name = match model.mpris.as_ref().map(|t| t.status) {
            Some(MprisPlaybackStatus::Playing) => "audio-x-generic-symbolic",
            Some(MprisPlaybackStatus::Paused) => "media-playback-pause-symbolic",
            Some(MprisPlaybackStatus::Stopped) | None => "media-playback-start-symbolic",
        };
        self.mpris_icon.set_icon_name(Some(icon_name));
        self.mpris_title_label.set_text(mpris_title);
        self.mpris_title_label
            .set_visible(horizontal && mpris_visible && !mpris_title.is_empty());
        if mpris_playing || island_open {
            self.mpris_btn.add_css_class("active");
        } else {
            self.mpris_btn.remove_css_class("active");
        }
        self.mpris_btn.set_visible(mpris_visible);
        let mpris_tip = if let Some(ref track) = model.mpris {
            let summary = if track.artist.trim().is_empty() {
                mpris_title.to_string()
            } else {
                format!("{mpris_title} — {}", track.artist.trim())
            };
            match loc {
                UiLocale::ZhCn => format!("{summary}（点击或悬停展开灵动岛 · 中键播放暂停）"),
                UiLocale::EnUs => {
                    format!("{summary} (Click or hover to expand Dynamic Island · Middle-click play/pause)")
                }
            }
        } else {
            tr(loc, "媒体灵动岛", "Media Dynamic Island").to_string()
        };
        set_accessible_tooltip(&self.mpris_btn, &mpris_tip);

        let show_perf_badge = show_dots_cfg
            && matches!(
                model.snapshot.perf_mode,
                PerfMode::Performance | PerfMode::Gaming
            );
        self.perf_mode_badge
            .set_icon_name(Some(perf_mode_icon_name(model.snapshot.perf_mode)));
        self.perf_mode_badge
            .set_tooltip_text(Some(model.snapshot.perf_mode.label(loc)));
        self.perf_mode_badge.set_visible(show_perf_badge);
        self.dnd_dot.set_visible(dnd_enabled);
        self.mic_muted_dot.set_visible(mic_muted);
        self.awake_dot.set_visible(idle_inhibited);

        self.last_mpris_visible.set(mpris_visible);
        self.last_perf_visible.set(show_perf_badge);
        self.last_dnd_visible.set(dnd_enabled);
        self.last_mic_muted_visible.set(mic_muted);
        self.last_awake_visible.set(idle_inhibited);
        self.update_capsule_visibility();
    }
}
