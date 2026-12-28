//! Spatial Studio typography, tactile sliders, performance mode pills,
//! and Omni-Ray launcher/switcher CSS template fragment.
//!
//! Uses `{{`/`}}` literal braces and `{token}` placeholders consumed by `super::DRAWERS_AND_STOCK_CSS`
//! and expanded once by `gtk_css::base_tokens::render_css_template`.

pub(super) const STUDIO_AND_OMNIRAY_CSS: &str = r#"/* Spatial Studio */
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

/* GtkListBox inherits the desktop theme's view surface. Keep unselected
 * rows legible even if the system widget theme and NiriDesk mode differ. */
list.nd-omniray-results {{
  background-image: none;
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border-radius: {ctrl_r}px;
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

"#;
