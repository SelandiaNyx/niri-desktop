//! Unread badges, keycaps, preview panes, notification cards/stack peeks, and Spatial Rail
//! tooltip pill CSS template fragment.
//!
//! ## What This Module Owns
//! - `.nd-badge-unread`, `.nd-keycap`, `.nd-preview-pane`, `.nd-code-preview`, `.nd-notif-card`,
//!   `.nd-notif-count-pill`, `.nd-stack-peek-{1,2}`, `.nd-notif-member`, and `.nd-rail-tooltip-*`.
//!
//! ## What This Module Does NOT Own
//! - Rail dividers/telemetry pods, calendar/reminders, power overlay cards, or OSD levelbars (see
//!   sibling modules under `gtk_css::rail_pods_css`).
//!
//! ## Safety & Degradation Boundaries
//! - Static template fragment only; uses `{{`/`}}` literal braces and `{token}` placeholders
//!   rendered once by `gtk_css::base_tokens::render_css_template` before GTK 4.12 flattening.

pub(super) const NOTIF_TOOLTIP_CSS: &str = r#".nd-badge-unread {{
  background-color: var(--nd-secondary);
  color: var(--nd-on-secondary);
  border-radius: {pill_r}px;
  padding: 1px 5px;
  font-size: {overline_px}px;
  font-weight: 700;
}}

.nd-keycap {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-strong);
  border-radius: {badge_r}px;
  padding: 2px 6px;
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {overline_px}px;
  font-weight: 700;
}}

.nd-preview-pane {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  padding: 12px;
}}

.nd-code-preview {{
  background-color: var(--nd-bg);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 10px;
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
}}

.nd-notif-card {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  padding: 10px 12px;
  {motion_fast}
}}

.nd-notif-card:hover {{
  border-color: var(--nd-border-strong);
  background-color: var(--nd-surface-highest);
}}

.nd-notif-card.selected,
.nd-notif-stack-wrap.selected > .nd-notif-card {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {spine_rule}
}}

.nd-notif-card.critical,
.nd-toast.critical {{
  border-color: var(--nd-error);
  border-left: 3px solid var(--nd-error);
}}

.nd-notif-count-pill {{
  background-color: var(--nd-accent-container);
  color: var(--nd-accent);
  border-radius: 999px;
  padding: 1px 7px;
  font-size: 10.5px;
  font-weight: 700;
}}

.nd-notif-count-pill.has-unread {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
}}

.nd-stack-peek-1 {{
  min-height: 5px;
  background-color: var(--nd-surface-high);
  opacity: 0.72;
  border: {border_w}px solid var(--nd-border-subtle);
  border-top: none;
  border-radius: 0 0 {ctrl_r}px {ctrl_r}px;
}}

.nd-stack-peek-2 {{
  min-height: 4px;
  background-color: var(--nd-surface-high);
  opacity: 0.46;
  border: {border_w}px solid var(--nd-border-subtle);
  border-top: none;
  border-radius: 0 0 {ctrl_r}px {ctrl_r}px;
}}

.nd-notif-member {{
  border-left: 2px solid var(--nd-accent);
}}

.nd-rail-tooltip-pill {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {tooltip_r}px;
  min-height: 26px;
  padding: 6px 10px;
  box-shadow: {tooltip_shadow};
}}

.nd-rail-tooltip-primary {{
  color: var(--nd-ink);
  font-size: 10pt;
  font-weight: 600;
}}

.nd-rail-tooltip-tech-id {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: 9pt;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nd-sunken);
  color: var(--nd-ink-muted);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {badge_r}px;
  padding: 1px 6px;
}}

.nd-rail-tooltip-secondary {{
  color: var(--nd-ink-muted);
  font-size: 9pt;
  font-weight: 500;
  font-feature-settings: "tnum" 1, "zero" 1;
}}

"#;
