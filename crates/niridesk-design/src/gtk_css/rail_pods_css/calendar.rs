//! Calendar header, lunar/festival/solar-term chips, day grid cells, indicator dots, and
//! reminder entry/row CSS template fragment.
//!
//! ## What This Module Owns
//! - `.nd-cal-selected-{hdr,date}`, `.nd-cal-chip`, `button.nd-calendar-cell`, `.nd-cal-day-num`,
//!   `.nd-cal-lunar`, `.nd-cal-dot`, `.nd-cal-reminder-entry`, and `.nd-cal-reminder-row`.
//!
//! ## What This Module Does NOT Own
//! - Rail dividers/telemetry pods, notification cards/tooltips, power overlay cards, or OSD
//!   levelbars (see sibling modules under `gtk_css::rail_pods_css`).
//!
//! ## Safety & Degradation Boundaries
//! - Static template fragment only; uses `{{`/`}}` literal braces and `{token}` placeholders
//!   rendered once by `gtk_css::base_tokens::render_css_template` before GTK 4.12 flattening.

pub(super) const CALENDAR_CSS: &str = r#".nd-cal-selected-hdr {{
  padding: 2px 2px 4px 2px;
}}

.nd-cal-selected-date {{
  font-size: 14px;
  font-weight: 700;
  color: var(--nd-ink);
}}

.nd-cal-chip {{
  border-radius: 999px;
  padding: 1px 7px;
  font-size: 10px;
  font-weight: 600;
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink-muted);
}}

.nd-cal-chip.accent {{
  background-color: var(--nd-accent-container);
  color: var(--nd-accent);
}}

.nd-cal-chip.festival {{
  background-color: var(--nd-secondary-container);
  color: var(--nd-error);
}}

.nd-cal-chip.solar-term {{
  background-color: var(--nd-accent-container);
  color: var(--nd-secondary);
}}

button.nd-calendar-cell {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: 1px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 44px;
  min-height: 40px;
  padding: 2px 1px;
  {motion_fast}
}}

button.nd-calendar-cell:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.nd-calendar-cell:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-calendar-cell.muted {{
  color: var(--nd-ink-muted);
  opacity: 0.36;
}}

button.nd-calendar-cell.selected {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
}}

button.nd-calendar-cell.today {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-calendar-cell.today.selected {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
}}

.nd-cal-day-num {{
  font-size: 13px;
  font-weight: 600;
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
}}

.nd-cal-day-num.weekend {{
  color: var(--nd-secondary);
}}

button.nd-calendar-cell.today .nd-cal-day-num {{
  color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-calendar-cell.selected .nd-cal-day-num,
button.nd-calendar-cell.selected .nd-cal-lunar {{
  color: var(--nd-on-accent);
  opacity: 0.96;
}}

.nd-cal-lunar {{
  font-size: 9.5px;
  color: var(--nd-ink-muted);
  opacity: 0.78;
}}

.nd-cal-lunar.festival {{
  color: var(--nd-error);
  font-weight: 600;
  opacity: 0.95;
}}

.nd-cal-lunar.solar-term {{
  color: var(--nd-secondary);
  font-weight: 600;
  opacity: 0.95;
}}

.nd-cal-dot {{
  min-width: 4px;
  min-height: 4px;
  border-radius: 999px;
  margin-top: 1px;
}}

.nd-cal-dot.pending {{
  background-color: var(--nd-accent);
}}

.nd-cal-dot.done {{
  border: 1px solid var(--nd-ink-muted);
}}

button.nd-calendar-cell.selected .nd-cal-dot.pending {{
  background-color: var(--nd-on-accent);
}}

.nd-cal-reminder-entry {{
  min-height: 30px;
  padding: 2px 8px;
  border-radius: {ctrl_r}px;
}}

.nd-cal-reminder-row {{
  min-height: 26px;
  padding: 2px 4px;
  border-radius: {ctrl_r}px;
}}

.nd-cal-reminder-row:hover {{
  background-color: var(--nd-surface-high);
}}

.nd-cal-reminder-row.done {{
  opacity: 0.56;
}}

.nd-cal-reminder-row label.done {{
  text-decoration: line-through;
}}

"#;
