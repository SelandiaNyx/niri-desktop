//! Preview only. Use the active in-memory theme and the pure dry-run planner.
//! No device selection, filesystem access or active HID traffic is involved.

use super::copy_and_math::{
    brightness_scale_opacity, effective_sync_mode, format_apply_success_copy,
    format_sanitized_rgb_error, format_sync_success_copy,
};
use super::{EneSharedState, controls::EneBuiltControls};
use crate::domains::display_input::apps_peripherals::rgb_helpers::{
    ArgbColorSource, DEFAULT_ENE_ARGB_LEDS,
};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_rgb::{RgbColor, plan_set_mode_dry_run};

pub(super) fn wire_ene_action_buttons(
    runtime: &StudioRuntime,
    state: &EneSharedState,
    built: &EneBuiltControls,
    loc: UiLocale,
) {
    let theme = runtime.theme_state.clone();
    let source = state.color_src.clone();
    let color = state.color.clone();
    let mode = state.mode.clone();
    let brightness = state.brightness.clone();
    let feedback = built.feedback.downgrade();
    let src_choices = built.src_seg.downgrade();
    let mode_choices = built.mode_seg.downgrade();
    let scale = built.bright_scale.downgrade();
    let hex = built.hex_lbl.downgrade();
    let swatch = built.swatch.downgrade();
    built.sync_theme_btn.connect_clicked(move |_| {
        let accent = RgbColor::from(theme.borrow().resolved.roles.accent);
        color.set(accent);
        source.set(ArgbColorSource::ThemeAccent);
        mode.set(effective_sync_mode(mode.get()));
        src_choices.set_active(source.get());
        mode_choices.set_active(mode.get());
        if let Some(label) = hex.upgrade() {
            label.set_text(&accent.to_hex());
        }
        if let Some(scale) = scale.upgrade() {
            scale.set_opacity(brightness_scale_opacity(mode.get()));
        }
        if let Some(swatch) = swatch.upgrade() {
            swatch.queue_draw();
        }
        if let Some(label) = feedback.upgrade() {
            label.set_text(&format_sync_success_copy(
                &accent.to_hex(),
                mode.get(),
                brightness.get(),
                loc,
            ));
        }
    });

    let color = state.color.clone();
    let mode = state.mode.clone();
    let brightness = state.brightness.clone();
    let feedback = built.feedback.downgrade();
    built.apply_ene_btn.connect_clicked(move |_| {
        let Some(label) = feedback.upgrade() else {
            return;
        };
        let text = match plan_set_mode_dry_run(
            0,
            mode.get(),
            color.get(),
            brightness.get(),
            DEFAULT_ENE_ARGB_LEDS,
            None,
        ) {
            Ok(plan) => format_apply_success_copy(
                plan.mode,
                &plan.effective_color.to_hex(),
                plan.brightness,
                loc,
            ),
            Err(err) => format_sanitized_rgb_error(&err, loc),
        };
        label.set_text(&text);
    });
}
