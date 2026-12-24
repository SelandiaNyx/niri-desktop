//! Badges, migration rows, empty states, `<kbd>` keycaps, telemetry metrics, code editor,
//! `Ctrl+K` jump overlay, auto-revert modal, Home overview tiles/banners, subtab bar,
//! appearance dual preview stage, and recessed terminal preview CSS rules.
//!
//! - **Owns**: CSS rules emitted after `controls_and_inputs` in `generate_studio_css`.
//! - **Does NOT own**: Chrome/rail layout (`chrome_and_nav`) or input controls (`controls_and_inputs`).
//! - **Fault-isolation & safety boundaries**: Uses only GTK 4.12-safe properties and `var(--nd-*)`
//!   placeholders flattened by `niridesk_design::flatten_niridesk_css`.

use std::fmt::Write as _;

use super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
.nd-badge {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {badge_px}px;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nd-sunken);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 1px 6px;
}}

.nd-badge-accent {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

.nd-badge-ok {{
  background-color: color-mix(in oklab, var(--nd-success) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-success);
  border-color: var(--nd-success);
}}

.nd-badge-warn {{
  background-color: color-mix(in oklab, var(--nd-warning) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-warning);
  border-color: var(--nd-warning);
}}

.nd-badge-err {{
  background-color: color-mix(in oklab, var(--nd-error) {badge_tint}%, var(--nd-sunken));
  color: var(--nd-error);
  border-color: var(--nd-error);
}}

/* AA-verified severity pills mixed over `--nd-surface-card` in light mode and `--nd-sunken` in dark mode */
.nd-badge-warn-card {{
  background-color: color-mix(in oklab, var(--nd-warning) {badge_tint}%, {badge_card_bg});
  color: var(--nd-warning);
  border-color: var(--nd-warning);
}}

.nd-badge-err-card {{
  background-color: color-mix(in oklab, var(--nd-error) {badge_tint}%, {badge_card_bg});
  color: var(--nd-error);
  border-color: var(--nd-error);
}}

/* Surface 2B: Deprecated / orphaned package side-by-side comparison row */
.nd-list > .nd-row.nd-migration-row {{
  padding: 10px 12px;
  min-height: 44px;
}}

/* Borderless inline badge variant used inside pill buttons to prevent pill-inside-pill chrome */
.nd-badge.nd-badge-inline {{
  background-color: transparent;
  border-color: transparent;
  padding: 0 2px;
}}

.nd-empty-state {{
  background-color: var(--nd-sunken);
  border: 1px dashed var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 20px 18px;
}}

.nd-kbd {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {kbd_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  box-shadow: 0 2px 0 0 var(--nd-border-strong);
  padding: 2px 7px;
  min-width: 22px;
}}

/* Telemetry Metric Readouts & Progress Bars */
.nd-metric-big {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {metric_big_px}px;
  font-weight: 700;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nd-ink);
}}

.nd-metric-sm {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {metric_sm_px}px;
  font-weight: 600;
  font-feature-settings: "tnum" 1, "zero" 1;
  font-variant-numeric: tabular-nums slashed-zero;
  color: var(--nd-ink-secondary);
}}

progressbar.nd-meter trough {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  min-width: 48px;
  min-height: 8px;
}}

progressbar.nd-meter progress {{
  background-color: var(--nd-accent);
  border-radius: {pill_r}px;
  min-height: 8px;
}}

progressbar.nd-meter.secondary progress {{
  background-color: var(--nd-secondary);
}}

progressbar.nd-meter.warn progress {{
  background-color: var(--nd-warning);
}}

progressbar.nd-meter.err progress {{
  background-color: var(--nd-error);
}}

/* Canvas & Monospace Code / Log Inspector */
.nd-canvas-frame {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 4px;
}}

textview.nd-code-editor,
textview.nd-code-editor text {{
  font-family: "{mono}", "{cjk}", monospace;
  font-size: {code_px}px;
  font-feature-settings: "tnum" 1, "zero" 1;
  background-color: {sunken};
  color: {ink};
  caret-color: {accent};
}}

.nd-code-scroll {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
}}

/* Ctrl+K Command & Setting Jump Overlay */
.nd-jump-scrim {{
  background-color: {modal_scrim};
}}

.nd-jump-dialog {{
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
  border: 1px solid var(--nd-accent);
  border-radius: {win_r}px;
  box-shadow: {modal_shadow};
  padding: 14px;
  margin: 44px 24px 24px 24px;
}}

.nd-jump-list {{
  background-color: transparent;
}}

.nd-jump-list > row {{
  background-color: transparent;
  border-radius: {ctrl_r}px;
  padding: 6px 10px;
  margin: 2px 0;
  {motion}
}}

.nd-jump-list > row:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

.nd-jump-list > row:selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  {selected_spine_rule}
}}

/* 10-Second Auto-Revert Display Safety Banner / Modal */
.nd-revert-scrim {{
  background-color: {revert_scrim};
}}

.nd-revert-dialog {{
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
  border: 2px solid var(--nd-warning);
  border-radius: {win_r}px;
  box-shadow: {revert_shadow};
  padding: 20px 24px;
  margin: 32px;
}}

/* First-Run OOBE Welcome Wizard Overlay */
.nd-oobe-dialog {{
  background-color: var(--nd-surface-highest);
  color: var(--nd-ink);
  border: 1px solid var(--nd-accent);
  border-radius: {win_r}px;
  box-shadow: {modal_shadow};
  padding: 18px 22px;
  margin: 28px 24px;
}}

.nd-oobe-step-dot {{
  min-width: 8px;
  min-height: 8px;
  border-radius: 999px;
  background-color: var(--nd-border-strong);
  {motion}
}}

.nd-oobe-step-dot.active {{
  min-width: 22px;
  background-color: var(--nd-accent);
}}

.nd-oobe-step-dot.done {{
  background-color: var(--nd-success);
}}

/* Home Overview: machine stat tiles & header navigation back button */
.nd-home-stat {{
  padding: 10px 12px;
}}

.nd-home-stat-btn,
button.nd-home-stat-btn {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {subcard_shadow};
  padding: 10px 12px;
  {motion}
}}

.nd-home-stat-btn:hover,
button.nd-home-stat-btn:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

.nd-home-stat-btn:active,
button.nd-home-stat-btn:active {{
  background-color: var(--nd-sunken);
  border-color: var(--nd-accent);
  {press_scale}
}}

.nd-home-stat-btn:focus-visible,
button.nd-home-stat-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

button.nd-nav-back-btn {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px;
  min-width: 18px;
  min-height: 18px;
  {motion}
}}

button.nd-nav-back-btn:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
  color: var(--nd-accent);
}}

button.nd-nav-back-btn:active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

button.nd-nav-back-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

button.nd-nav-back-btn:disabled {{
  background-color: transparent;
  border-color: var(--nd-border-subtle);
  color: var(--nd-ink-muted);
  opacity: 0.42;
}}

.nd-home-stat-icon,
.nd-launch-icon {{
  color: var(--nd-accent);
}}

/* Home Overview: actionable health / one-click auto-fix strip */
.nd-autofix-banner {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-left: {banner_spine_w}px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 12px 14px;
  {motion}
}}

.nd-autofix-banner.pending {{
  background-color: color-mix(in oklab, var(--nd-accent) 8%, var(--nd-surface-high));
  border-color: var(--nd-border-strong);
  border-left: {banner_spine_w}px solid var(--nd-accent);
}}

.nd-autofix-banner.ok {{
  background-color: color-mix(in oklab, var(--nd-success) {badge_tint}%, var(--nd-surface-high));
  border-color: var(--nd-success);
  border-left: {banner_spine_w}px solid var(--nd-success);
}}

.nd-autofix-banner.warn {{
  background-color: color-mix(in oklab, var(--nd-warning) {badge_tint}%, var(--nd-surface-high));
  border-color: var(--nd-warning);
  border-left: {banner_spine_w}px solid var(--nd-warning);
}}

button.nd-autofix-trigger,
.nd-autofix-trigger {{
  background-image: none;
  background-color: transparent;
  border: none;
  box-shadow: none;
  border-radius: {ctrl_r}px;
  padding: 2px 6px;
  {motion}
}}

.nd-autofix-trigger:hover {{
  background-color: var(--nd-glass-hover);
}}

.nd-autofix-trigger:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
}}

.nd-autofix-banner.jump-flash {{
  background-color: color-mix(in oklab, var(--nd-accent) {flash_wash_tint}%, var(--nd-surface-high));
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent);
}}

.nd-autofix-icon {{
  color: var(--nd-ink-muted);
}}

.nd-autofix-banner.ok .nd-autofix-icon {{
  color: var(--nd-success);
}}

.nd-autofix-banner.warn .nd-autofix-icon {{
  color: var(--nd-warning);
}}

.nd-autofix-row {{
  background-color: var(--nd-surface-card);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 8px 10px;
}}

/* Surface 1: Studio Home Beginner Readiness Strip */
.nd-onboarding-strip {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-left: {banner_spine_w}px solid var(--nd-accent);
  border-radius: {card_r}px;
  padding: 10px 14px;
  {motion}
}}

.nd-onboarding-strip.pending {{
  background-color: var(--nd-sunken);
  border-color: var(--nd-border-strong);
  border-left: {banner_spine_w}px solid var(--nd-border-strong);
}}

.nd-onboarding-strip.ok {{
  background-color: color-mix(in oklab, var(--nd-success) {badge_tint}%, var(--nd-surface-high));
  border-color: var(--nd-success);
  border-left: {banner_spine_w}px solid var(--nd-success);
}}

.nd-onboarding-strip.collapsed {{
  padding: 6px 14px;
  min-height: 22px;
}}

.nd-onboarding-strip.jump-flash {{
  background-color: color-mix(in oklab, var(--nd-accent) {flash_wash_tint}%, var(--nd-surface-high));
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent);
}}

/* Home Overview: tactile quick-control tiles & launchpad cards */
button.nd-quick-tile,
button.nd-launch-card {{
  background-image: none;
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {subcard_shadow};
  {motion}
}}

button.nd-quick-tile {{
  padding: 8px 10px;
  min-height: 44px;
}}

button.nd-launch-card {{
  padding: 10px 12px;
  min-height: 44px;
}}

button.nd-quick-tile:hover,
button.nd-launch-card:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
}}

button.nd-quick-tile:active,
button.nd-launch-card:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-quick-tile.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {selected_spine_rule}
}}

button.nd-quick-tile:focus-visible,
button.nd-launch-card:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

button.nd-quick-tile:disabled,
button.nd-launch-card:disabled {{
  opacity: 0.72;
}}

button.nd-quick-tile.active:disabled {{
  opacity: 0.90;
}}

.nd-quick-tile-icon,
.nd-quick-tile-arrow {{
  color: var(--nd-ink-muted);
}}

button.nd-quick-tile.active .nd-quick-tile-icon {{
  color: var(--nd-accent);
}}

/* Reusable in-page segmented sub-tab bar (32px outer height: 2px bar pad + 1px bar border + 26px inner item) */
.nd-subtab-bar {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-strong);
  border-radius: {pill_r}px;
  padding: 2px;
}}

button.nd-subtab-btn {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: 1px solid transparent;
  border-radius: {subtab_inner_r}px;
  box-shadow: none;
  padding: 4px 10px;
  min-height: 16px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  {motion}
}}

button.nd-subtab-btn:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
}}

button.nd-subtab-btn:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-subtab-btn.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  font-weight: 700;
}}

button.nd-subtab-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

/* Appearance Dual "Desktop + Lock Screen" Live Miniature Preview Stage */
.nd-preview-stage-wrap {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  padding: 10px;
}}

.nd-preview-pane-chip {{
  background-color: rgba(12, 15, 22, 0.72);
  color: #f3f6fc;
  border: 1px solid rgba(255, 255, 255, 0.14);
  border-radius: {pill_r}px;
  padding: 2px 8px;
  font-size: {badge_px}px;
  font-weight: 600;
}}

.nd-preview-lock-time {{
  color: #f5f8ff;
  font-size: 26px;
  font-weight: 700;
  letter-spacing: -0.02em;
  text-shadow: 0 2px 10px rgba(0, 0, 0, 0.55);
}}

.nd-preview-lock-date {{
  color: rgba(240, 244, 255, 0.90);
  font-size: {badge_px}px;
  font-weight: 500;
  text-shadow: 0 1px 6px rgba(0, 0, 0, 0.55);
}}

.nd-preview-lock-icon {{
  color: rgba(240, 244, 255, 0.85);
}}

button.nd-preview-pill-btn {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 4px 12px;
  min-height: 24px;
  font-size: {ctrl_sm_px}px;
  font-weight: 500;
  box-shadow: none;
  {motion}
}}

button.nd-preview-pill-btn:hover {{
  background-color: var(--nd-surface-high);
  border-color: var(--nd-border-strong);
}}

button.nd-preview-pill-btn:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

/* Surface 4: Recessed Miniature Terminal Preview Container (bg/padding owned by live preview CSS) */
.nd-terminal-preview {{
  color: var(--nd-ink);
  border: 1px solid var(--nd-border-strong);
  border-radius: {card_r}px;
  padding: 0;
}}

.nd-terminal-preview-bar {{
  background-color: var(--nd-surface-low);
  color: var(--nd-ink-muted);
  border-bottom: 1px solid var(--nd-border-subtle);
  border-top-left-radius: {card_r}px;
  border-top-right-radius: {card_r}px;
  padding: 5px 10px;
  font-size: {badge_px}px;
  font-weight: 600;
}}

.nd-terminal-preview-body {{
  color: var(--nd-ink);
  font-family: "{mono}", "{cjk}", monospace;
  font-feature-settings: "tnum" 1, "zero" 1;
}}
"#,
        ctrl_sm_px = v.ctrl_sm_px,
        badge_px = v.badge_px,
        kbd_px = v.kbd_px,
        metric_big_px = v.metric_big_px,
        metric_sm_px = v.metric_sm_px,
        code_px = v.code_px,
        badge_tint = v.badge_tint,
        badge_card_bg = v.badge_card_bg,
        flash_wash_tint = v.flash_wash_tint,
        modal_scrim = v.modal_scrim,
        revert_scrim = v.revert_scrim,
        modal_shadow = v.modal_shadow,
        revert_shadow = v.revert_shadow,
        subcard_shadow = v.subcard_shadow,
        banner_spine_w = v.banner_spine_w,
        selected_spine_rule = v.selected_spine_rule,
        press_scale = v.press_scale,
        card_r = v.card_r,
        ctrl_r = v.ctrl_r,
        pill_r = v.pill_r,
        subtab_inner_r = v.subtab_inner_r,
        win_r = v.win_r,
        motion = v.motion,
        mono = v.mono,
        cjk = v.cjk,
        sunken = v.sunken,
        ink = v.ink,
        accent = v.accent,
    );
}
