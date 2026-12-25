//! Unified segmented 1-of-N radio bars, progressive disclosure toggles/expanders,
//! legacy `.nd-subcard`/`.nd-stream-row` aliases, and archetype/preset/wallpaper Studio cards.
//!
//! - **Owns**: Middle slice of `controls_and_inputs` CSS emitted between
//!   `process_and_surfaces` and `actions_and_chips`.
//! - **Does NOT own**: Process tree/grid tile surfaces (`process_and_surfaces`) or pills/action
//!   buttons/swatches (`actions_and_chips`).
//! - **Fault-isolation & safety boundaries**: Uses GTK4 `button.toggle` node selectors and
//!   `color-mix()` / `var(--nd-*)` placeholders flattened statically for GTK 4.12.

use std::fmt::Write as _;

use super::super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
/* Unified Segmented 1-of-N Radio Control (28px outer height: 16 + 4 + 2 + bar 4 + 2 = 28px)
 * NOTE: GTK4 `GtkToggleButton` has CSS node name `button.toggle` (not `togglebutton`). */
.nd-segmented {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 2px;
}}

button.toggle.nd-seg-btn {{
  background-image: none;
  background-color: transparent;
  color: color-mix(in oklab, var(--nd-ink) 80%, transparent);
  border: 1px solid transparent;
  border-radius: {seg_inner_r}px;
  box-shadow: none;
  padding: 2px 9px;
  min-height: 16px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  {motion}
}}

button.toggle.nd-seg-btn:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.toggle.nd-seg-btn:checked {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 600;
}}

button.toggle.nd-seg-btn:checked:hover {{
  background-color: var(--nd-accent-hover);
  color: var(--nd-on-accent);
}}

button.toggle.nd-seg-btn:disabled {{
  opacity: 0.72;
}}

/* Keep active choice legible even in read-only preview or disabled states */
button.toggle.nd-seg-btn:checked:disabled {{
  opacity: 0.88;
}}

button.toggle.nd-seg-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

/* Progressive Disclosure (`.nd-disclosure`: Revealer-backed ToggleButton + legacy GtkExpander) */
.nd-disclosure,
expander-widget.nd-disclosure {{
  background-color: transparent;
  border: none;
}}

button.toggle.nd-disclosure-toggle {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  box-shadow: none;
  padding: 5px 10px;
  min-height: 20px;
  font-weight: 500;
  {motion}
}}

button.toggle.nd-disclosure-toggle:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-border-strong);
  color: var(--nd-ink);
}}

button.toggle.nd-disclosure-toggle:checked {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-border-strong);
  color: var(--nd-ink);
}}

button.toggle.nd-disclosure-toggle:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-disclosure-arrow {{
  color: var(--nd-ink-muted);
}}

expander-widget.nd-disclosure > box > title {{
  background-color: var(--nd-surface-high);
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  min-height: 20px;
  color: var(--nd-ink-secondary);
  font-weight: 500;
  {motion}
}}

expander-widget.nd-disclosure > box > title:hover {{
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
}}

expander-widget.nd-disclosure > box > title > expander {{
  color: var(--nd-ink-muted);
  min-width: 14px;
  min-height: 14px;
}}

/* Legacy `.nd-subcard` tightened as soft transition alias while domains migrate to `.nd-list`/`.nd-tile` */
.nd-subcard,
button.nd-subcard {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  box-shadow: {subcard_shadow};
  padding: 8px 10px;
  {motion}
}}

button.nd-subcard:hover,
.nd-subcard:hover {{
  border-color: var(--nd-border-strong);
}}

button.nd-subcard:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

button.nd-subcard:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-subcard:focus-visible,
.nd-subcard:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-subcard.selected,
button.nd-subcard.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {selected_spine_rule}
}}

.nd-stream-row {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 8px 11px;
  {motion}
}}

.nd-stream-row:hover {{
  border-color: var(--nd-border-strong);
}}

/* Archetype, Preset & Wallpaper Studio Cards */
.nd-archetype-card,
.nd-preset-card {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 9px 11px;
  {motion}
}}

.nd-archetype-card:hover,
.nd-preset-card:hover {{
  border-color: var(--nd-accent);
  background-color: var(--nd-surface-highest);
}}

.nd-archetype-card.selected,
.nd-preset-card.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-wallpaper-tile {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 5px;
  {motion}
}}

.nd-wallpaper-tile:hover {{
  border-color: var(--nd-accent);
}}

.nd-wallpaper-tile.active {{
  border-color: var(--nd-accent);
  background-color: var(--nd-surface-high);
}}

.nd-wallpaper-tile.selected {{
  border-color: var(--nd-accent);
  background-color: var(--nd-accent-container);
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}
"#,
        ctrl_sm_px = v.ctrl_sm_px,
        subcard_shadow = v.subcard_shadow,
        selected_spine_rule = v.selected_spine_rule,
        press_scale = v.press_scale,
        card_r = v.card_r,
        ctrl_r = v.ctrl_r,
        seg_inner_r = v.seg_inner_r,
        motion = v.motion,
    );
}
