//! Native SNI System Tray pod, running application dock buttons, and screen recording pill
//! CSS template fragment.
//!
//! ## What This Module Owns
//! - `.nd-tray-pod`, `.nd-tray-btn` (including `:hover` and `.attention`), `.nd-app-dock-btn`
//!   (including `:hover`, `.focused`, and horizontal edge spine overrides), and `.nd-record-pill`
//!   (including `:hover` and `.pulsing`).
//!
//! ## What This Module Does NOT Own
//! - Base window rules, floating islands, workspace indicators, Quick Control Deck, Dynamic
//!   Island, or AI Drawer rules (see sibling modules under `gtk_css::rail_css`).
//!
//! ## Safety & Degradation Boundaries
//! - Static template fragment only; uses `{{`/`}}` literal braces and `{token}` placeholders
//!   expanded once by `gtk_css::base_tokens::render_css_template` before GTK 4.12 flattening.

pub(super) const TRAY_AND_DOCK_CSS: &str = r#"/* Native SNI System Tray Pod, Running Applications Bar & Screen Recording Pill */
.nd-tray-pod {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 3px;
}}

.nd-tray-btn,
button.nd-tray-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 28px;
  min-height: 28px;
  padding: 4px;
  {motion_fast}
}}

.nd-tray-btn:hover,
button.nd-tray-btn:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
  border-color: var(--nd-border-strong);
}}

.nd-tray-btn.attention,
button.nd-tray-btn.attention {{
  border-color: var(--nd-secondary);
  color: var(--nd-secondary);
}}

.nd-app-dock-btn,
button.nd-app-dock-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 34px;
  padding: 4px;
  {motion_fast}
}}

.nd-app-dock-btn:hover,
button.nd-app-dock-btn:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
  border-color: var(--nd-border-subtle);
}}

.nd-app-dock-btn.focused,
button.nd-app-dock-btn.focused {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {spine_rule}
  box-shadow: {specular_ctrl};
}}

.nd-rail.edge-top .nd-app-dock-btn.focused,
.nd-rail.edge-bottom .nd-app-dock-btn.focused,
.nd-rail-island.edge-top .nd-app-dock-btn.focused,
.nd-rail-island.edge-bottom .nd-app-dock-btn.focused {{
  border-left: {border_w}px solid var(--nd-accent);
  {h_spine_rule}
}}

.nd-record-pill,
button.nd-record-pill {{
  background-image: none;
  background-color: var(--nd-secondary-container);
  color: var(--nd-on-secondary-container);
  border: {border_w}px solid var(--nd-error);
  border-radius: {pill_r}px;
  padding: 3px 8px;
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
  {tnum_rule}
  {motion_fast}
}}

.nd-record-pill:hover,
button.nd-record-pill:hover,
.nd-record-pill.pulsing,
button.nd-record-pill.pulsing {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
  {record_pulse_anim}
}}

"#;
