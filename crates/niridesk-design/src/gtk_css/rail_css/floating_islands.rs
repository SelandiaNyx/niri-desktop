//! Spatial Glass v2 independent floating islands, double-boxing resets, clock typography,
//! and workspace indicator CSS template fragment.
//!
//! ## What This Module Owns
//! - `.nd-rail-island` orientation variants, `.nd-rail-island-center`, inner frameless pod
//!   resets, `.nd-clock-{hour,minute}`, `.nd-rail-workspace` states, and `.nd-ws-dot`.
//!
//! ## What This Module Does NOT Own
//! - Base window rules, classic `.nd-rail` spine, SNI tray/dock pods, Quick Control Deck,
//!   Dynamic Island, or AI Drawer rules (see sibling modules under `gtk_css::rail_css`).
//!
//! ## Safety & Degradation Boundaries
//! - Static template fragment only; uses `{{`/`}}` literal braces and `{token}` placeholders
//!   expanded once by `gtk_css::base_tokens::render_css_template` before GTK 4.12 flattening.

pub(super) const FLOATING_ISLANDS_CSS: &str = r#"/* Independent Liquid-Glass Floating Islands (`niridesk-rail`, `-apps`, `-center`, `-telemetry`, `-end`) */
.nd-rail-island {{
  background-color: {island_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {island_r}px;
  box-shadow: {island_rim};
  padding: 6px 4px;
  {motion_fast}
}}

.nd-rail-island.edge-left,
.nd-rail-island.edge-right {{
  min-width: {rail_w}px;
  min-height: 0px;
  padding: 6px 4px;
}}

.nd-rail-island.edge-top,
.nd-rail-island.edge-bottom {{
  min-height: 44px;
  min-width: 0px;
  padding: 4px 8px;
}}

.nd-rail-island-center {{
  padding: 7px 4px;
}}

.nd-rail-island-center.edge-top,
.nd-rail-island-center.edge-bottom {{
  padding: 4px 11px;
}}

/* Zero Double-Boxing: inside independent floating islands, inner grouping pods stay frameless */
.nd-rail-island .nd-telemetry-pod,
.nd-rail-island .nd-tray-pod,
.nd-rail-island .nd-controls-pod,
.nd-rail-island .nd-actions-pod,
.nd-rail-island .nd-rail-capsule {{
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 0;
}}

.nd-rail-island .nd-rail-workspace,
.nd-rail-island .nd-app-dock-btn,
.nd-rail-island button.nd-app-dock-btn,
.nd-rail-island button.nd-icon-btn,
.nd-rail-island button.nd-tray-btn,
.nd-rail-island button.nd-telemetry-cell {{
  border-radius: {island_inner_r}px;
}}

.nd-rail-island .nd-clock-hour {{
  font-size: {title_px}px;
  font-weight: 800;
  color: var(--nd-ink);
}}

.nd-rail-island .nd-clock-minute {{
  font-size: {title_px}px;
  font-weight: 700;
  color: var(--nd-accent);
}}

.nd-rail-workspace {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-muted);
  border: {border_w}px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 34px;
  min-height: 28px;
  padding: 3px 0;
  font-weight: 600;
  {motion_fast}
}}

.nd-rail-workspace.empty {{
  min-height: 20px;
  padding: 2px 0;
  opacity: 0.62;
}}

.nd-rail-workspace.empty:hover {{
  opacity: 1.0;
}}

.nd-rail-island.edge-top .nd-rail-workspace.empty,
.nd-rail-island.edge-bottom .nd-rail-workspace.empty,
.nd-rail.edge-top .nd-rail-workspace.empty,
.nd-rail.edge-bottom .nd-rail-workspace.empty {{
  min-width: 22px;
  min-height: 28px;
  padding: 0 3px;
}}

.nd-ws-dot {{
  background-color: var(--nd-ink-muted);
  border-radius: 999px;
  min-width: 6px;
  min-height: 6px;
  opacity: 0.72;
  {motion_fast}
}}

.nd-rail-workspace:hover .nd-ws-dot {{
  background-color: var(--nd-accent);
  min-width: 8px;
  min-height: 8px;
  opacity: 1.0;
}}

.nd-rail-workspace:hover {{
  background-color: var(--nd-glass-hover);
  color: var(--nd-ink);
  border-color: var(--nd-border-subtle);
}}

.nd-rail-workspace.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {spine_rule}
  box-shadow: {specular_ctrl};
  font-weight: 700;
}}

.nd-rail.edge-top .nd-rail-workspace.active,
.nd-rail.edge-bottom .nd-rail-workspace.active,
.nd-rail-island.edge-top .nd-rail-workspace.active,
.nd-rail-island.edge-bottom .nd-rail-workspace.active {{
  border-left: {border_w}px solid var(--nd-accent);
  {h_spine_rule}
}}

"#;
