//! Badges, migration rows, empty states, `<kbd>` keycaps, telemetry metrics/meters,
//! canvas frames, and monospace code/log editor CSS rules.
//!
//! - **Owns**: `.nd-badge*`, `.nd-migration-row`, `.nd-empty-state`, `.nd-kbd`,
//!   `.nd-metric-*`, `progressbar.nd-meter*`, `.nd-canvas-frame`, `textview.nd-code-editor`,
//!   and `.nd-code-scroll` rule blocks.
//! - **Does NOT own**: Modal overlays (`overlays_and_modals`), Home overview chrome
//!   (`home_overview`), or sub-tabs/previews (`subtabs_and_previews`).
//! - **Fault-isolation & safety boundaries**: Emits only GTK 4.12-safe properties and
//!   `var(--nd-*)` placeholders flattened downstream by `niridesk_design::flatten_niridesk_css`.

use std::fmt::Write as _;

use super::super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
.nd-badge {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {badge_px}px;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nd-sunken);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 1px 6px;
}}

.nd-badge-accent {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

.nd-badge-ok {{
  background-color: color-mix(in oklab, var(--nd-success) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-success);
  border-color: var(--nd-success);
}}

.nd-badge-warn {{
  background-color: color-mix(in oklab, var(--nd-warning) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-warning);
  border-color: var(--nd-warning);
}}

.nd-badge-err {{
  background-color: color-mix(in oklab, var(--nd-error) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-error);
  border-color: var(--nd-error);
}}

/* AA-verified severity pills mixed over `--nd-surface-card` in light mode and `--nd-sunken` in dark mode */
.nd-badge-warn-card {{
  background-color: color-mix(in oklab, var(--nd-warning) {badge_tint}%, {badge_card_bg});
  color: var(--nd-warning);
  border-color: var(--nd-warning);
}}

.nd-badge-err-card {{
  background-color: color-mix(in oklab, var(--nd-error) {badge_tint}%, {badge_card_bg});
  color: var(--nd-error);
  border-color: var(--nd-error);
}}

/* Surface 2B: Deprecated / orphaned package side-by-side comparison row */
.nd-list > .nd-row.nd-migration-row {{
  padding: 10px 12px;
  min-height: 44px;
}}

/* Borderless inline badge variant used inside pill buttons to prevent pill-inside-pill chrome */
.nd-badge.nd-badge-inline {{
  background-color: transparent;
  border-color: transparent;
  padding: 0 2px;
}}

.nd-empty-state {{
  background-color: var(--nd-sunken);
  border: 1px dashed var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 20px 18px;
}}

.nd-kbd {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {kbd_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  box-shadow: 0 2px 0 0 var(--nd-border-strong);
  padding: 2px 7px;
  min-width: 22px;
}}

/* Telemetry Metric Readouts & Progress Bars */
.nd-metric-big {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {metric_big_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nd-ink);
}}

.nd-metric-sm {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {metric_sm_px}px;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nd-ink-secondary);
}}

progressbar.nd-meter trough {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-width: 48px;
  min-height: 8px;
}}

progressbar.nd-meter progress {{
  background-color: var(--nd-accent);
  border-radius: {pill_r}px;
  min-height: 8px;
}}

progressbar.nd-meter.secondary progress {{
  background-color: var(--nd-secondary);
}}

progressbar.nd-meter.warn progress {{
  background-color: var(--nd-warning);
}}

progressbar.nd-meter.err progress {{
  background-color: var(--nd-error);
}}

/* Canvas & Monospace Code / Log Inspector */
.nd-canvas-frame {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 4px;
}}

textview.nd-code-editor,
textview.nd-code-editor text {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {code_px}px;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: {sunken};
  color: {ink};
  caret-color: {accent};
}}

.nd-code-scroll {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
}}
"#,
        badge_px = v.badge_px,
        kbd_px = v.kbd_px,
        metric_big_px = v.metric_big_px,
        metric_sm_px = v.metric_sm_px,
        code_px = v.code_px,
        badge_tint = v.badge_tint,
        badge_card_bg = v.badge_card_bg,
        card_r = v.card_r,
        ctrl_r = v.ctrl_r,
        pill_r = v.pill_r,
        mono = v.mono,
        cjk = v.cjk,
        sunken = v.sunken,
        ink = v.ink,
        accent = v.accent,
    );
}
