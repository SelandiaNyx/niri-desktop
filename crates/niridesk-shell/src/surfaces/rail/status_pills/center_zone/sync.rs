//! Synchronization methods for `CenterZoneSection` (clock, custom capsules, cast/recording,
//! DND, `WeakRef` focus-timer listener, and `Option<u64>`-gated activity capsule).

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{DockEdge, PerfMode, UiLocale};
use niridesk_sys::{MprisPlaybackStatus, RailClockFormat, format_rail_clock};

use super::{CenterZoneSection, format_cast_pill_label_and_tooltip, sanitize_center_text};
use crate::state::{ShellModel, local_clock_parts};
use crate::surfaces::perf_mode_icon_name;
use crate::surfaces::quick_deck::focus_timer::{FocusTimerRailBadge, RailBadgeCallback};
use crate::surfaces::rail::islands::RailIslandHost;
use crate::surfaces::rail::layout_reflow::RailCellDims;
use crate::surfaces::rail::set_accessible_tooltip;
use crate::surfaces::rail::status_pills::helpers::{
    apply_focus_timer_badge_widgets, compute_activity_capsule_sig, render_recording_pill,
};

/// Format the MPRIS tooltip summary, omitting the em-dash separator when either field is empty.
pub(super) fn format_mpris_summary(title: &str, artist: &str) -> String {
    if artist.is_empty() {
        title.to_string()
    } else if title.is_empty() {
        artist.to_string()
    } else {
        format!("{title} — {artist}")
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
        let locale = model.locale();
        if same_orient && self.last_capsules.borrow().as_ref()
            .is_some_and(|(last, readings)| *last == locale && readings == caps) {
            return;
        }
        *self.last_capsules.borrow_mut() = Some((locale, caps.clone()));
        self.custom_capsules_box.set_orientation(if horizontal {
            gtk4::Orientation::Horizontal
        } else {
            gtk4::Orientation::Vertical
        });
        while let Some(child) = self.custom_capsules_box.first_child() {
            self.custom_capsules_box.remove(&child);
        }
        for cap in caps.iter().take(4) {
            let max_chars = if horizontal { 32 } else { 3 };
            let txt = sanitize_center_text(&cap.text, max_chars);
            let lbl = gtk4::Label::new(Some(&txt));
            lbl.add_css_class("nd-pill");
            lbl.add_css_class("nd-tabular");
            lbl.add_css_class("nd-user-content");
            lbl.set_single_line_mode(true);
            if cap.warn {
                lbl.add_css_class("nd-badge-warn");
            }
            let tooltip = crate::surfaces::rail::capsule_tooltip::render(cap, locale);
            let safe_tip = sanitize_center_text(&tooltip, 128);
            lbl.set_tooltip_text(Some(&safe_tip));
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
        let count = model.niri.casts.values().filter(|c| c.is_active).count();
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
        let is_dynamic = model
            .niri
            .casts
            .values()
            .any(|c| c.is_active && c.is_dynamic_target);
        let dims = RailCellDims::for_rail(rail_w);
        let (label, tip) = format_cast_pill_label_and_tooltip(count, is_dynamic, horizontal, loc);
        self.cast_pill_btn.set_label(&label);
        if horizontal {
            self.cast_pill_btn.set_size_request(-1, dims.pod_btn_dim);
        } else {
            self.cast_pill_btn
                .set_size_request(dims.compact_record_dim, dims.compact_record_dim.min(28));
        }
        set_accessible_tooltip(&self.cast_pill_btn, &tip);
        self.cast_pill_btn.set_visible(true);
    }

    /// Fast `O(1)` update of just the DND micro-status indicator inside the Activity Capsule.
    pub fn sync_dnd_indicator(&self, dnd_enabled: bool, loc: UiLocale) {
        if self.last_dnd_visible.get() == dnd_enabled && self.dnd_dot.tooltip_text().is_some() {
            return;
        }
        self.last_dnd_visible.set(dnd_enabled);
        self.capsule_sig.set(None); // Force full capsule resync on next `sync_activity_capsule`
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

    /// Build a cycle-free (`glib::WeakRef`) subscription callback for
    /// `focus_timer::subscribe_rail_badge`.
    pub(in crate::surfaces::rail) fn make_focus_timer_listener(
        &self,
        host: RailIslandHost,
        current_edge: Rc<Cell<DockEdge>>,
        current_rail_w: Rc<Cell<i32>>,
        locale: Rc<Cell<UiLocale>>,
    ) -> RailBadgeCallback {
        let badge_slot = Rc::clone(&self.focus_timer_badge);
        let btn_w = self.focus_timer_btn.downgrade();
        let inner_w = self.focus_timer_box.downgrade();
        let icon_w = self.focus_timer_icon.downgrade();
        let label_w = self.focus_timer_label.downgrade();
        let capsule_w = self.activity_capsule.downgrade();
        let last_focus = Rc::clone(&self.last_focus_timer_visible);
        let last_mpris = Rc::clone(&self.last_mpris_visible);
        let last_perf = Rc::clone(&self.last_perf_visible);
        let last_dnd = Rc::clone(&self.last_dnd_visible);
        let last_mic = Rc::clone(&self.last_mic_muted_visible);
        let last_awake = Rc::clone(&self.last_awake_visible);

        Rc::new(move |badge: Option<FocusTimerRailBadge>| {
            let (Some(btn), Some(inner), Some(icon), Some(label), Some(capsule)) = (
                btn_w.upgrade(),
                inner_w.upgrade(),
                icon_w.upgrade(),
                label_w.upgrade(),
                capsule_w.upgrade(),
            ) else {
                return;
            };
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
        let (mpris_title, mpris_artist) = model.mpris.as_ref().map_or((String::new(), String::new()), |t| {
            let raw_title = if t.title.trim().is_empty() {
                &t.player_identity
            } else {
                &t.title
            };
            (
                sanitize_center_text(raw_title, 96),
                sanitize_center_text(&t.artist, 64),
            )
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
            &mpris_title,
            &mpris_artist,
        );
        sig ^= (u64::from(horizontal) << 62)
            ^ (u64::from(island_open) << 61)
            ^ (u64::from(show_media_cfg) << 60)
            ^ (u64::from(show_dots_cfg) << 59);
        if self.capsule_sig.get() == Some(sig) {
            return;
        }
        self.capsule_sig.set(Some(sig));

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
        self.mpris_title_label.set_text(&mpris_title);
        self.mpris_title_label
            .set_visible(horizontal && mpris_visible && !mpris_title.is_empty());
        if mpris_playing || island_open {
            self.mpris_btn.add_css_class("active");
        } else {
            self.mpris_btn.remove_css_class("active");
        }
        self.mpris_btn.set_visible(mpris_visible);
        let mpris_tip = if model.mpris.is_some() {
            let summary = format_mpris_summary(&mpris_title, &mpris_artist);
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
