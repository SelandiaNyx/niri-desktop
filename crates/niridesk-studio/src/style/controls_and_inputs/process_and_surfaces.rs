//! Grouped process tree rows, radio indicator dots, T2b grid tiles, T2c recessed insets,
//! and in-card section group labels.
//!
//! - **Owns**: First slice of `controls_and_inputs` CSS emitted immediately after `chrome_and_nav`.
//! - **Does NOT own**: Segmented controls/disclosures/cards (`selection_and_cards`) or pills/action
//!   buttons/swatches (`actions_and_chips`).
//! - **Fault-isolation & safety boundaries**: Emits only GTK 4.12-safe CSS properties and
//!   `var(--nd-*)` placeholders flattened by `niridesk_design::flatten_niridesk_css`.

use std::fmt::Write as _;

use super::super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
/* Windows-style Grouped Process Tree Rows inside `.nd-list` */
.nd-list > .nd-proc-group {{
  background-color: transparent;
  border: none;
  padding: 0;
}}

.nd-list > .nd-proc-group:not(:last-child) {{
  border-bottom: 1px solid var(--nd-border-subtle);
}}

.nd-proc-group-row {{
  background-color: transparent;
  color: var(--nd-ink);
  padding: 5px 10px;
  min-height: 28px;
  {motion}
}}

.nd-proc-group-row:hover {{
  background-color: var(--nd-glass-hover);
}}

.nd-proc-group-row.expanded {{
  background-color: var(--nd-surface-highest);
}}

button.nd-proc-chevron {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: none;
  border-radius: {ctrl_r}px;
  padding: 2px;
  min-width: 20px;
  min-height: 20px;
  {motion}
}}

button.nd-proc-chevron:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
}}

button.nd-proc-chevron:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

.nd-proc-count-badge {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-radius: {pill_r}px;
  padding: 1px 6px;
  font-size: {badge_px}px;
  font-weight: 600;
}}

.nd-proc-children {{
  background-color: var(--nd-sunken);
  border-top: 1px solid var(--nd-border-subtle);
  padding: 2px 0;
}}

.nd-proc-child-row {{
  background-color: transparent;
  color: var(--nd-ink);
  padding: 3px 10px;
  min-height: 24px;
  {motion}
}}

.nd-proc-child-row:not(:last-child) {{
  border-bottom: 1px solid var(--nd-border-subtle);
}}

.nd-proc-child-row:hover {{
  background-color: var(--nd-glass-hover);
}}

.nd-proc-tree-guide {{
  color: var(--nd-ink-muted);
  font-size: {badge_px}px;
  font-weight: 500;
  min-width: 14px;
}}

.nd-radio-dot {{
  background-color: transparent;
  border: 1px solid var(--nd-ink-muted);
  border-radius: 999px;
  min-width: 8px;
  min-height: 8px;
  {motion}
}}

.nd-radio-dot.active {{
  background-color: var(--nd-accent);
  border-color: var(--nd-accent);
}}

/* T2b Surface: Grid Tiles (ONLY inside FlowBox/Grid, never stacked as full-width banners) */
.nd-tile-grid > flowboxchild {{
  padding: 0;
  margin: 0;
  background-color: transparent;
  border: none;
}}

.nd-tile,
button.nd-tile {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  box-shadow: {subcard_shadow};
  padding: 10px 12px;
  {motion}
}}

button.nd-tile:hover,
.nd-tile:hover {{
  border-color: var(--nd-border-strong);
}}

button.nd-tile:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

button.nd-tile:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-tile:focus-visible,
.nd-tile:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-tile.selected,
button.nd-tile.selected,
.nd-tile.active,
button.nd-tile.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {selected_spine_rule}
}}

/* T2c Surface: Recessed Inset (code editors, log viewers, visual canvases) */
.nd-inset {{
  background-color: var(--nd-sunken);
  border: none;
  border-radius: {ctrl_r}px;
  padding: 8px 10px;
}}

/* In-card Group Label (replaces nested subcards for sectioning inside a card) */
.nd-group-label {{
  font-size: {nav_sub_px}px;
  font-weight: 700;
  letter-spacing: 0.05em;
  color: var(--nd-ink-muted);
  margin-top: 4px;
  margin-bottom: 0;
}}
"#,
        nav_sub_px = v.nav_sub_px,
        badge_px = v.badge_px,
        subcard_shadow = v.subcard_shadow,
        selected_spine_rule = v.selected_spine_rule,
        press_scale = v.press_scale,
        ctrl_r = v.ctrl_r,
        pill_r = v.pill_r,
        motion = v.motion,
    );
}
