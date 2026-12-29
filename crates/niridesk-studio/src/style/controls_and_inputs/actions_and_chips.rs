//! Tactile pill buttons, primary/danger action buttons, shared active/focus/disabled states,
//! application sheet, CPU affinity menu button & popover body, and color swatch chips.
//!
//! - **Owns**: Final slice of `controls_and_inputs` CSS emitted immediately before
//!   `domain_widgets`.
//! - **Does NOT own**: Process tree/grid tile surfaces (`process_and_surfaces`) or segmented
//!   controls/disclosures/cards (`selection_and_cards`).
//! - **Fault-isolation & safety boundaries**: Preserves GTK CSS content-box height calibration
//!   (`28px` compact pills / `32px` default actions); `color-mix()` / `var(--nd-*)` placeholders
//!   are flattened statically for GTK 4.12.

use std::fmt::Write as _;

use super::super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
/* Tactile Pills, Danger Actions, Swatches, Status Badges & <kbd> Keycaps
 * GTK CSS content-box calibration:
 * - Compact `.nd-pill-btn`: min-height 18 + pad 4*2 + border 1*2 = 28px outer
 * - Default `.nd-action-primary` / `.nd-action-danger`: min-height 22 + pad 4*2 + border 1*2 = 32px outer */
.nd-app-sheet, .nd-app-sheet headerbar {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
}}

.nd-pill-btn {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 4px 10px;
  min-height: 18px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  {motion}
}}

.nd-pill-btn:hover {{
  border-color: var(--nd-accent);
  color: var(--nd-ink);
}}

.nd-pill-btn.active,
.nd-pill-btn:checked {{
  background-color: {control_fill};
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 600;
}}

/* Explicit row and caption colors otherwise override the parent's ink.
 * Both lines of a selected preset must keep the on-accent contrast. */
.nd-pill-btn.active .nd-row-title,
.nd-pill-btn.active .nd-caption,
.nd-pill-btn:checked .nd-row-title,
.nd-pill-btn:checked .nd-caption {{
  color: var(--nd-on-accent);
}}

.nd-pill-btn.active:disabled,
.nd-pill-btn:checked:disabled {{
  opacity: 0.85;
}}

.nd-pill-btn.icon-only {{
  padding: 4px;
  min-width: 18px;
  min-height: 18px;
}}

.nd-action-primary {{
  background-color: {control_fill};
  color: var(--nd-on-accent);
  border: 1px solid var(--nd-accent);
  border-radius: {ctrl_r}px;
  padding: 4px 12px;
  min-height: 22px;
  font-weight: 600;
  {motion}
}}

.nd-action-primary:hover {{
  background-color: {control_hover};
}}

.nd-action-danger {{
  background-color: color-mix(in oklab, var(--nd-error) {danger_tint}%, var(--nd-surface-high));
  color: var(--nd-error);
  border: 1px solid var(--nd-error);
  border-radius: {ctrl_r}px;
  padding: 4px 10px;
  min-height: 18px;
  font-size: {ctrl_sm_px}px;
  font-weight: 600;
  {motion}
}}

.nd-action-danger:hover {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
}}

.nd-pill-btn:active,
.nd-swatch-chip:active,
.nd-preset-card:active,
.nd-archetype-card:active,
.nd-wallpaper-tile:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

.nd-action-primary:active,
.nd-pill-btn.active:active,
.nd-pill-btn:checked:active {{
  background-color: {control_pressed};
  color: var(--nd-on-accent);
  {press_scale}
}}

.nd-action-danger:active {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  {press_scale}
}}

.nd-pill-btn:focus-visible,
.nd-action-primary:focus-visible,
.nd-action-danger:focus-visible,
.nd-swatch-chip:focus-visible,
.nd-preset-card:focus-visible,
.nd-archetype-card:focus-visible,
.nd-wallpaper-tile:focus-visible,
menubutton.nd-cpu-menu > button:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

.nd-pill-btn:disabled,
.nd-action-primary:disabled,
.nd-action-danger:disabled,
.nd-swatch-chip:disabled {{
  opacity: 0.68;
}}

menubutton.nd-cpu-menu > button {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 4px 10px;
  min-height: 18px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  {motion}
}}

menubutton.nd-cpu-menu > button:hover {{
  border-color: var(--nd-accent);
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
}}

menubutton.nd-cpu-menu > button:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

menubutton.nd-cpu-menu.active > button {{
  background-color: {control_fill};
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

.nd-cpu-popover-body {{
  padding: 6px;
}}

.nd-swatch-chip {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px 6px;
  min-width: 78px;
  min-height: 28px;
}}

.nd-swatch-chip:hover {{
  border-color: var(--nd-accent);
}}
"#,
        ctrl_sm_px = v.ctrl_sm_px,
        danger_tint = v.danger_tint,
        press_scale = v.press_scale,
        ctrl_r = v.ctrl_r,
        pill_r = v.pill_r,
        motion = v.motion,
        control_fill = v.control_fill,
        control_hover = v.control_hover,
        control_pressed = v.control_pressed,
    );
}
