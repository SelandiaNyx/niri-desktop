//! Power action scrim/card overlay, Caps Lock warning banner, and OSD pill/levelbar CSS
//! template fragment.
//!
//! ## What This Module Owns
//! - `.nd-power-scrim`, `button.nd-power-card`, `.nd-caps-banner` (containing the section's sole
//!   pre-flattened `color-mix()` expression), `.nd-osd-pill`, and `levelbar.nd-osd-level`.
//!
//! ## What This Module Does NOT Own
//! - Rail dividers/telemetry pods, notification cards/tooltips, or calendar/reminders (see
//!   sibling modules under `gtk_css::rail_pods_css`).
//!
//! ## Safety & Degradation Boundaries
//! - Static template fragment only; uses `{{`/`}}` literal braces and `{token}` placeholders
//!   rendered once by `gtk_css::base_tokens::render_css_template` before GTK 4.12 flattening.

pub(super) const POWER_OSD_CSS: &str = r#".nd-power-scrim {{
  background-color: {scrim_bg};
}}

button.nd-power-card {{
  background-image: none;
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  min-width: 112px;
  min-height: 128px;
  padding: 12px 8px;
  {motion_fast}
}}

button.nd-power-card:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-power-card:hover,
button.nd-power-card.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-power-card.confirming {{
  background-color: var(--nd-secondary-container);
  color: var(--nd-on-secondary-container);
  border-color: var(--nd-error);
}}

button.nd-power-card.confirming.nd-action-danger {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
}}

.nd-caps-banner {{
  background-color: color-mix(in oklab, var(--nd-warning) {warn_tint}%, var(--nd-sunken));
  color: var(--nd-warning);
  border: 1px solid var(--nd-warning);
  border-radius: {pill_r}px;
  padding: 3px 10px;
  font-weight: 700;
}}

.nd-osd-pill.overamp {{
  border-color: var(--nd-warning);
  border-left-color: var(--nd-warning);
}}

.nd-osd-pill.muted {{
  border-color: var(--nd-border-subtle);
  color: var(--nd-ink-muted);
}}

levelbar.nd-osd-level trough {{
  background-color: var(--nd-sunken);
  border-radius: {pill_r}px;
  min-height: 6px;
  min-width: 120px;
}}

levelbar.nd-osd-level block.filled {{
  background-color: var(--nd-accent);
  border-radius: {pill_r}px;
}}

levelbar.nd-osd-level.overamp block.filled {{
  background-color: var(--nd-warning);
}}

levelbar.nd-osd-level.muted block.filled {{
  background-color: var(--nd-ink-muted);
  opacity: 0.55;
}}

levelbar.nd-osd-level.muted trough {{
  opacity: 0.65;
}}

levelbar.nd-osd-level block.empty {{
  background-color: transparent;
}}
"#;
