//! Extended spatial shell widget classes (workspace/dock states, column pips,
//! icon/action/chip buttons, menu rows, disabled states, and rail capsule) CSS template fragment.
//!
//! Uses `{{`/`}}` literal braces and `{token}` placeholders consumed by `super::DRAWERS_AND_STOCK_CSS`
//! and expanded once by `gtk_css::base_tokens::render_css_template`.

pub(super) const EXTENDED_SHELL_CONTROLS_CSS: &str = r#"/* Extended Spatial Shell Widget Classes (GTK 4.24.2 Zero-Warning Verified) */
.nd-rail-workspace.occupied {{
  color: var(--nd-ink-secondary);
}}

.nd-rail-workspace.urgent {{
  border-color: var(--nd-error);
  color: var(--nd-error);
}}

.nd-rail-workspace.disconnected,
.nd-app-dock-btn.disconnected,
button.nd-app-dock-btn.disconnected {{
  opacity: 0.48;
}}

.dim {{
  opacity: 0.52;
}}

.nd-badge-warn {{
  border-color: var(--nd-warning);
  color: var(--nd-warning);
}}

.nd-column-pip {{
  background-color: var(--nd-ink-muted);
  border-radius: 2px;
  min-width: 4px;
  min-height: 4px;
  opacity: 0.55;
  {motion_fast}
}}

.nd-column-pip.active {{
  background-color: var(--nd-accent);
  min-width: 10px;
  min-height: 4px;
  opacity: 1;
}}

button.nd-icon-btn,
button.nd-action-btn,
button.nd-chip {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  padding: 6px;
  min-width: 28px;
  min-height: 28px;
  {motion_fast}
}}

button.nd-action-btn,
button.nd-chip {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border-color: var(--nd-border-subtle);
  box-shadow: {specular_ctrl};
  padding: 6px 10px;
}}

button.nd-icon-btn:hover,
button.nd-action-btn:hover,
button.nd-chip:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
  border-color: var(--nd-border-strong);
}}

button.nd-icon-btn.active,
button.nd-action-btn.active,
button.nd-chip.active,
.nd-bento-card.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-icon-btn.active:hover,
button.nd-action-btn.active:hover,
button.nd-chip.active:hover {{
  background-color: color-mix(in oklab, var(--nd-accent-container) 86%, var(--nd-accent));
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent-hover);
}}

button.nd-action-btn.primary {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-action-btn.primary:hover {{
  background-color: var(--nd-accent-hover);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent-hover);
}}

button.nd-action-btn.destructive {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
  font-weight: 700;
}}

button.nd-action-btn.destructive:hover {{
  background-color: var(--nd-error-hover);
  color: var(--nd-on-error);
  border-color: var(--nd-error-hover);
}}

button.nd-icon-btn.destructive {{
  color: var(--nd-error);
  border-color: var(--nd-error);
}}

button.nd-icon-btn.destructive:hover {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
}}

button.nd-menu-row {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  min-height: 28px;
  {motion_fast}
}}

.nd-tray-menu-list button.nd-menu-row {{
  padding: 3px 10px;
  min-height: 22px;
}}

.nd-tray-menu-list separator {{
  min-height: 1px;
  margin: 3px 4px;
  background-color: var(--nd-border-subtle);
}}

button.nd-menu-row:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.nd-icon-btn:active,
button.nd-action-btn:active,
button.nd-chip:active,
button.nd-perf-pill:active,
button.nd-bento-card:active,
.nd-bento-card:active,
button.nd-telemetry-cell:active,
.nd-rail-workspace:active,
button.nd-rail-workspace:active,
.nd-app-dock-btn:active,
button.nd-app-dock-btn:active,
button.nd-tray-btn:active,
button.nd-menu-row:active {{
  background-color: var(--nd-glass-press);
  {press_transform}
}}

button.nd-action-btn.primary:active,
button.nd-action-btn.active:active,
button.nd-chip.active:active {{
  background-color: var(--nd-accent-active);
  color: var(--nd-on-accent);
}}

button.nd-action-btn.destructive:active,
button.nd-icon-btn.destructive:active {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
}}

button.nd-icon-btn:focus-visible,
button.nd-action-btn:focus-visible,
button.nd-chip:focus-visible,
button.nd-perf-pill:focus-visible,
button.nd-bento-card:focus-visible,
.nd-bento-card:focus-visible,
button.nd-telemetry-cell:focus-visible,
.nd-rail-workspace:focus-visible,
button.nd-rail-workspace:focus-visible,
.nd-app-dock-btn:focus-visible,
button.nd-app-dock-btn:focus-visible,
button.nd-tray-btn:focus-visible,
button.nd-menu-row:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-tactile-slider:focus-visible slider,
scale.nd-tactile-slider:focus-visible slider {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
}}

button.nd-icon-btn:disabled,
button.nd-action-btn:disabled,
button.nd-chip:disabled,
button.nd-perf-pill:disabled,
button.nd-menu-row:disabled,
scale.nd-tactile-slider:disabled {{
  opacity: 0.45;
}}

.nd-rail-capsule {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  box-shadow: {specular_ctrl};
  padding: 4px 2px;
}}

.nd-rail.edge-top .nd-rail-capsule,
.nd-rail.edge-bottom .nd-rail-capsule {{
  padding: 2px 6px;
}}

"#;
