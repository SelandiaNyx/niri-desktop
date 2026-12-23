//! Redesigned Spatial Rail architectural dividers, grouped pods, telemetry instrument strip,
//! notification stack peeks, calendar/reminders, and OSD levelbar CSS template section.
//!
//! Uses `{{`/`}}` literal braces and `{token}` placeholders rendered once by `super::render_css_template`.

pub(super) const RAIL_PODS_AND_TELEM_CSS: &str = r#"/* Redesigned Spatial Rail Architectural Dividers & Grouped Pods */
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

.nd-badge-unread {{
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

.nd-cal-selected-hdr {{
  padding: 2px 2px 4px 2px;
}}

.nd-cal-selected-date {{
  font-size: 14px;
  font-weight: 700;
  color: var(--nd-ink);
}}

.nd-cal-chip {{
  border-radius: 999px;
  padding: 1px 7px;
  font-size: 10px;
  font-weight: 600;
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink-muted);
}}

.nd-cal-chip.accent {{
  background-color: var(--nd-accent-container);
  color: var(--nd-accent);
}}

.nd-cal-chip.festival {{
  background-color: var(--nd-secondary-container);
  color: var(--nd-error);
}}

.nd-cal-chip.solar-term {{
  background-color: var(--nd-accent-container);
  color: var(--nd-secondary);
}}

button.nd-calendar-cell {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: 1px solid transparent;
  border-radius: {ctrl_r}px;
  min-width: 44px;
  min-height: 40px;
  padding: 2px 1px;
  {motion_fast}
}}

button.nd-calendar-cell:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.nd-calendar-cell:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-calendar-cell.muted {{
  color: var(--nd-ink-muted);
  opacity: 0.36;
}}

button.nd-calendar-cell.selected {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border-color: var(--nd-accent);
}}

button.nd-calendar-cell.today {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-calendar-cell.today.selected {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
}}

.nd-cal-day-num {{
  font-size: 13px;
  font-weight: 600;
  font-family: "{mono}", "{cjk}", monospace;
  {tnum_rule}
}}

.nd-cal-day-num.weekend {{
  color: var(--nd-secondary);
}}

button.nd-calendar-cell.today .nd-cal-day-num {{
  color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-calendar-cell.selected .nd-cal-day-num,
button.nd-calendar-cell.selected .nd-cal-lunar {{
  color: var(--nd-on-accent);
  opacity: 0.96;
}}

.nd-cal-lunar {{
  font-size: 9.5px;
  color: var(--nd-ink-muted);
  opacity: 0.78;
}}

.nd-cal-lunar.festival {{
  color: var(--nd-error);
  font-weight: 600;
  opacity: 0.95;
}}

.nd-cal-lunar.solar-term {{
  color: var(--nd-secondary);
  font-weight: 600;
  opacity: 0.95;
}}

.nd-cal-dot {{
  min-width: 4px;
  min-height: 4px;
  border-radius: 999px;
  margin-top: 1px;
}}

.nd-cal-dot.pending {{
  background-color: var(--nd-accent);
}}

.nd-cal-dot.done {{
  border: 1px solid var(--nd-ink-muted);
}}

button.nd-calendar-cell.selected .nd-cal-dot.pending {{
  background-color: var(--nd-on-accent);
}}

.nd-cal-reminder-entry {{
  min-height: 30px;
  padding: 2px 8px;
  border-radius: {ctrl_r}px;
}}

.nd-cal-reminder-row {{
  min-height: 26px;
  padding: 2px 4px;
  border-radius: {ctrl_r}px;
}}

.nd-cal-reminder-row:hover {{
  background-color: var(--nd-surface-high);
}}

.nd-cal-reminder-row.done {{
  opacity: 0.56;
}}

.nd-cal-reminder-row label.done {{
  text-decoration: line-through;
}}

.nd-power-scrim {{
  background-color: {scrim_bg};
}}

button.nd-power-card {{
  background-image: none;
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  min-width: 112px;
  min-height: 128px;
  padding: 12px 8px;
  {motion_fast}
}}

button.nd-power-card:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-power-card:hover,
button.nd-power-card.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-power-card.confirming {{
  background-color: var(--nd-secondary-container);
  color: var(--nd-on-secondary-container);
  border-color: var(--nd-error);
}}

button.nd-power-card.confirming.nd-action-danger {{
  background-color: var(--nd-error);
  color: var(--nd-on-error);
  border-color: var(--nd-error);
}}

.nd-caps-banner {{
  background-color: color-mix(in oklab, var(--nd-warning) {warn_tint}%, var(--nd-sunken));
  color: var(--nd-warning);
  border: 1px solid var(--nd-warning);
  border-radius: {pill_r}px;
  padding: 3px 10px;
  font-weight: 700;
}}

.nd-osd-pill.overamp {{
  border-color: var(--nd-warning);
  border-left-color: var(--nd-warning);
}}

.nd-osd-pill.muted {{
  border-color: var(--nd-border-subtle);
  color: var(--nd-ink-muted);
}}

levelbar.nd-osd-level trough {{
  background-color: var(--nd-sunken);
  border-radius: {pill_r}px;
  min-height: 6px;
  min-width: 120px;
}}

levelbar.nd-osd-level block.filled {{
  background-color: var(--nd-accent);
  border-radius: {pill_r}px;
}}

levelbar.nd-osd-level.overamp block.filled {{
  background-color: var(--nd-warning);
}}

levelbar.nd-osd-level.muted block.filled {{
  background-color: var(--nd-ink-muted);
  opacity: 0.55;
}}

levelbar.nd-osd-level.muted trough {{
  opacity: 0.65;
}}

levelbar.nd-osd-level block.empty {{
  background-color: transparent;
}}
"#;
