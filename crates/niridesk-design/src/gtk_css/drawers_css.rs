//! 10-Domain Studio, tactile sliders, Omni-Ray launcher, Micro-OSD/lock/power popovers,
//! and native GTK4 stock controls CSS template section.
//!
//! Uses `{{`/`}}` literal braces and `{token}` placeholders rendered once by `super::render_css_template`.

pub(super) const DRAWERS_AND_STOCK_CSS: &str = r#"/* 10-Domain Spatial Studio */
window.nd-studio-window {{
  background-color: {studio_bg};
  color: var(--nd-ink);
  font-family: "{sans}", "{cjk}", sans-serif;
  font-size: {base_px}px;
}}

.nd-headline {{
  font-family: "{display}", "{cjk}", sans-serif;
  font-size: {headline_px}px;
  font-weight: {headline_weight};
  color: var(--nd-ink);
}}

.nd-section-title {{
  font-size: {title_px}px;
  font-weight: 600;
  color: var(--nd-ink);
}}

.nd-overline {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
  letter-spacing: {tracking}px;
  color: var(--nd-ink-muted);
}}

.nd-caption {{
  font-size: {caption_px}px;
  color: var(--nd-ink-secondary);
}}

.nd-caption.error {{
  color: var(--nd-error);
}}

.nd-caption.success {{
  color: var(--nd-success);
}}

/* Tactile Sliders & Performance Mode Pills */
.nd-tactile-slider trough,
scale.nd-tactile-slider trough {{
  background-color: var(--nd-sunken);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-height: 4px;
}}

.nd-tactile-slider highlight,
scale.nd-tactile-slider highlight {{
  background-color: var(--nd-accent);
  border-radius: {pill_r}px;
  min-height: 4px;
}}

.nd-tactile-slider slider,
scale.nd-tactile-slider slider {{
  background-color: var(--nd-ink);
  border: 2px solid var(--nd-accent);
  border-radius: {pill_r}px;
  box-shadow: 0 1px 4px rgba(0, 0, 0, 0.26);
  min-width: 14px;
  min-height: 14px;
  margin: -5px 0;
  {motion_fast}
}}

.nd-tactile-slider:hover slider,
scale.nd-tactile-slider:hover slider {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent-hover);
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 26%, transparent);
}}

.nd-tactile-slider:active slider,
scale.nd-tactile-slider:active slider {{
  background-color: var(--nd-accent);
  {press_transform}
}}

.nd-perf-pill {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 6px 10px;
  font-weight: 600;
  {motion_fast}
}}

button.nd-perf-pill:hover {{
  background-color: var(--nd-surface-high);
  border-color: var(--nd-accent);
}}

.nd-perf-pill.eco {{
  border-color: var(--nd-success);
  color: var(--nd-success);
}}

.nd-perf-pill.balanced {{
  border-color: var(--nd-accent);
  color: var(--nd-accent);
}}

.nd-perf-pill.performance {{
  border-color: var(--nd-warning);
  color: var(--nd-warning);
}}

.nd-perf-pill.gaming {{
  border-color: var(--nd-secondary);
  color: var(--nd-secondary);
}}

/* Omni-Ray Launcher / Clipboard / Switcher */
.nd-omniray-entry {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  caret-color: var(--nd-accent);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 8px 12px;
  min-height: 38px;
}}

.nd-omniray-entry:focus-within {{
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-omniray-row {{
  background-color: transparent;
  color: var(--nd-ink);
  border-radius: {ctrl_r}px;
  padding: 8px 10px;
  {motion_fast}
}}

.nd-omniray-row:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

.nd-omniray-row:selected,
.nd-omniray-row.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  {spine_rule}
}}

/* Non-Focus-Stealing Micro-OSD, Toast, Lock, Power & Optical Popovers / Tooltips */
.nd-osd-pill {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  {spine_rule}
  border-radius: {card_r}px;
  box-shadow: {floating_rim};
  padding: 9px 15px;
}}

.nd-toast {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  {spine_rule}
  border-radius: {card_r}px;
  box-shadow: 0 8px 24px 0 {shadow_color}, {floating_rim};
  padding: 10px 14px;
}}

.nd-toast-title {{
  font-weight: 700;
  color: var(--nd-ink);
}}

.nd-swatch-fg-light {{
  color: #ffffff;
  text-shadow: 0 1px 2px rgba(0, 0, 0, 0.35);
}}

.nd-swatch-fg-dark {{
  color: #0f141c;
  text-shadow: 0 1px 2px rgba(255, 255, 255, 0.30);
}}

.nd-lock-card,
.nd-power-overlay {{
  background-color: {popover_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {win_r}px;
  box-shadow: 0 {sh_y}px {sh_blur}px {sh_spread}px {shadow_color}, {floating_rim};
  padding: 24px;
}}

/* Style ONLY `popover > contents` (never outer `popover` + `contents` together) to avoid double borders/padding */
popover,
popover.background {{
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  padding: 0;
}}

popover > contents {{
  background-color: {popover_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  box-shadow: {popover_shadow};
  padding: 6px;
}}

popover > arrow {{
  background-color: {popover_bg};
  border: 1px solid var(--nd-border-strong);
}}

tooltip,
tooltip.background {{
  background-color: {popover_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {tooltip_r}px;
  box-shadow: {tooltip_shadow};
  padding: 5px 9px;
  opacity: 1;
}}

/* Cohesive Native GTK4 Stock Controls (Switches, Inputs, Dropdowns, Scrollbars, Separators, Toasts)
 * NOTE: GTK CSS `min-width`/`min-height` constrain the content box (excluding padding & border).
 * Outer height = min-height + 2*padding_v + 2*border -> 40x22 switch, 32px entry/dropdown. */
switch {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-width: 34px;
  min-height: 16px;
  padding: 2px;
  {motion_fast}
}}

switch:hover {{
  border-color: var(--nd-accent);
}}

switch:checked {{
  background-color: var(--nd-accent);
  border-color: var(--nd-accent);
}}

switch > slider {{
  background-color: var(--nd-ink);
  border-radius: {pill_r}px;
  min-width: 16px;
  min-height: 16px;
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.28);
  {motion_fast}
}}

switch:checked > slider {{
  background-color: var(--nd-on-accent);
}}

switch:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
}}

entry,
searchentry,
spinbutton {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  caret-color: var(--nd-accent);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px 10px;
  min-height: 22px;
  {motion_fast}
}}

entry:hover,
searchentry:hover,
spinbutton:hover {{
  border-color: var(--nd-border-strong);
}}

entry:focus-within,
searchentry:focus-within,
spinbutton:focus-within {{
  border-color: var(--nd-accent);
  outline: 2px solid color-mix(in oklab, var(--nd-accent) 55%, transparent);
  outline-offset: -1px;
}}

dropdown > button {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  box-shadow: {specular_ctrl};
  padding: 4px 10px;
  min-height: 22px;
  {motion_fast}
}}

dropdown > button:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

dropdown > button:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

checkbutton > check {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {badge_r}px;
  min-width: 16px;
  min-height: 16px;
  {motion_fast}
}}

checkbutton:checked > check {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
}}

separator {{
  background-color: var(--nd-border-subtle);
  min-height: 1px;
  min-width: 1px;
}}

scrollbar {{
  background-color: transparent;
  border: none;
}}

scrollbar > range > trough {{
  background-color: transparent;
  margin: 2px;
}}

scrollbar > range > trough > slider {{
  background-color: var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-width: 5px;
  min-height: 28px;
  {motion_fast}
}}

scrollbar.horizontal > range > trough > slider {{
  min-width: 28px;
  min-height: 5px;
}}

scrollbar > range > trough > slider:hover {{
  background-color: var(--nd-accent);
}}

toast {{
  background-color: {osd_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  box-shadow: {popover_shadow};
}}

/* Extended Spatial Shell Widget Classes (GTK 4.24.2 Zero-Warning Verified) */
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
