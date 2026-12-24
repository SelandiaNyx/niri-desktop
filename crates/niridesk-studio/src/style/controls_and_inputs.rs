//! Process tree rows, T2b grid tiles, T2c insets, segmented radio bars, progressive disclosure,
//! legacy subcards, archetype/preset/wallpaper cards, pills, action buttons, and swatches.
//!
//! - **Owns**: CSS rules emitted between `chrome_and_nav` and `domain_widgets`.
//! - **Does NOT own**: Chrome/rail layout (`chrome_and_nav`) or overlays/previews (`domain_widgets`).
//! - **Fault-isolation & safety boundaries**: Uses only GTK 4.12-safe properties and `var(--nd-*)`
//!   placeholders flattened by `niridesk_design::flatten_niridesk_css`.

use std::fmt::Write as _;

use super::tokens::StyleVars;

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

/* Tactile Pills, Danger Actions, Swatches, Status Badges & <kbd> Keycaps
 * GTK CSS content-box calibration:
 * - Compact `.nd-pill-btn`: min-height 18 + pad 4*2 + border 1*2 = 28px outer
 * - Default `.nd-action-primary` / `.nd-action-danger`: min-height 22 + pad 4*2 + border 1*2 = 32px outer */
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
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 600;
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
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border: 1px solid var(--nd-accent);
  border-radius: {ctrl_r}px;
  padding: 4px 12px;
  min-height: 22px;
  font-weight: 600;
  {motion}
}}

.nd-action-primary:hover {{
  background-color: var(--nd-accent-hover);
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
  background-color: color-mix(in oklab, var(--nd-accent) 82%, black);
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
  background-color: var(--nd-accent);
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
        nav_sub_px = v.nav_sub_px,
        badge_px = v.badge_px,
        danger_tint = v.danger_tint,
        subcard_shadow = v.subcard_shadow,
        selected_spine_rule = v.selected_spine_rule,
        press_scale = v.press_scale,
        card_r = v.card_r,
        ctrl_r = v.ctrl_r,
        pill_r = v.pill_r,
        seg_inner_r = v.seg_inner_r,
        motion = v.motion,
    );
}
