//! Spatial Rail architectural dividers, telemetry instrument strip, and grouped control/action
//! pod CSS template fragment.
//!
//! ## What This Module Owns
//! - `.nd-rail-divider`, `.nd-telemetry-pod`, `button.nd-telemetry-cell`,
//!   `button.nd-telemetry-monitor`, `.nd-telemetry-{num,sub,arrow,val}`, `.nd-controls-pod`, and
//!   `.nd-actions-pod` rules across top/bottom/left/right rail orientations.
//!
//! ## What This Module Does NOT Own
//! - Notification cards, tooltips, calendar widgets, power overlay cards, or OSD bars (see
//!   sibling modules under `gtk_css::rail_pods_css`).
//!
//! ## Safety & Degradation Boundaries
//! - Static template fragment only; uses `{{`/`}}` literal braces and `{token}` placeholders
//!   rendered once by `gtk_css::base_tokens::render_css_template` before GTK 4.12 flattening.

pub(super) const RAIL_TELEMETRY_CSS: &str = r#"/* Redesigned Spatial Rail Architectural Dividers & Grouped Pods */
.nd-rail-divider {{
  background-color: var(--nd-border-strong);
  min-width: 20px;
  min-height: 1px;
  margin: 2px 0;
  opacity: 0.72;
}}

.nd-rail.edge-top .nd-rail-divider,
.nd-rail.edge-bottom .nd-rail-divider,
.nd-rail-island.edge-top .nd-rail-divider,
.nd-rail-island.edge-bottom .nd-rail-divider {{
  min-width: 1px;
  min-height: 18px;
  margin: 0 2px;
}}

.nd-telemetry-pod {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 3px 2px;
}}

.nd-rail.edge-top .nd-telemetry-pod,
.nd-rail.edge-bottom .nd-telemetry-pod {{
  padding: 2px 4px;
}}

button.nd-telemetry-cell {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 28px;
  padding: 3px 2px;
  {motion_fast}
}}

.nd-rail.edge-top button.nd-telemetry-cell,
.nd-rail.edge-bottom button.nd-telemetry-cell,
.nd-rail-island.edge-top button.nd-telemetry-cell,
.nd-rail-island.edge-bottom button.nd-telemetry-cell {{
  min-width: 0px;
  min-height: 26px;
  padding: 2px 7px;
}}

button.nd-telemetry-cell:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-border-strong);
}}

button.nd-telemetry-cell.alt-mode {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-telemetry-cell.warn {{
  border-color: var(--nd-warning);
}}

button.nd-telemetry-cell.warn .nd-telemetry-val {{
  color: var(--nd-warning);
}}

button.nd-telemetry-cell.hot {{
  border-color: var(--nd-error);
}}

button.nd-telemetry-cell.hot .nd-telemetry-val {{
  color: var(--nd-error);
}}

.nd-rail.edge-top button.nd-telemetry-monitor,
.nd-rail.edge-bottom button.nd-telemetry-monitor,
.nd-rail-island.edge-top button.nd-telemetry-monitor,
.nd-rail-island.edge-bottom button.nd-telemetry-monitor {{
  min-height: 30px;
  padding: 1px 4px;
}}

.nd-rail.edge-left button.nd-telemetry-monitor,
.nd-rail.edge-right button.nd-telemetry-monitor,
.nd-rail-island.edge-left button.nd-telemetry-monitor,
.nd-rail-island.edge-right button.nd-telemetry-monitor {{
  padding: 4px 2px;
}}

button.nd-telemetry-monitor.sev-warn {{
  background-color: var(--nd-warning-soft);
}}

button.nd-telemetry-monitor.sev-hot {{
  background-color: var(--nd-error-soft);
}}

.nd-telemetry-num {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_num_px}px;
  font-weight: 700;
  color: var(--nd-ink);
  {tnum_rule}
}}

.nd-telemetry-num.idle {{
  color: var(--nd-ink-muted);
}}

.nd-telemetry-num.sev-warn {{
  color: var(--nd-warning);
}}

.nd-telemetry-num.sev-hot {{
  color: var(--nd-error);
}}

.nd-telemetry-sub {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_sub_px}px;
  font-weight: 700;
  color: var(--nd-ink-muted);
  {tnum_rule}
}}

.nd-telemetry-sub.nominal {{
  color: var(--nd-ink-secondary);
}}

.nd-telemetry-sub.sev-warn {{
  color: var(--nd-warning);
}}

.nd-telemetry-sub.sev-hot {{
  color: var(--nd-error);
}}

.nd-telemetry-arrow {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_sub_px}px;
  font-weight: 700;
  color: var(--nd-ink-muted);
}}

.nd-telemetry-arrow.active {{
  color: var(--nd-accent);
}}

.nd-telemetry-val {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {telem_val_px}px;
  font-weight: 700;
  color: var(--nd-ink);
  {tnum_rule}
}}

.nd-controls-pod,
.nd-actions-pod {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  padding: 3px 2px;
}}

.nd-rail.edge-top .nd-controls-pod,
.nd-rail.edge-bottom .nd-controls-pod,
.nd-rail.edge-top .nd-actions-pod,
.nd-rail.edge-bottom .nd-actions-pod {{
  padding: 2px 4px;
}}

.nd-controls-pod button.nd-icon-btn,
.nd-actions-pod button.nd-icon-btn {{
  min-width: 28px;
  min-height: 28px;
  padding: 3px;
}}

"#;
