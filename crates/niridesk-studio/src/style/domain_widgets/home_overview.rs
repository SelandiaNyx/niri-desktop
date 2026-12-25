//! Home overview CSS rules: machine stat tiles, header back button, actionable auto-fix
//! health banner, beginner readiness onboarding strip, quick-control tiles, and launchpad cards.
//!
//! - **Owns**: `.nd-home-stat*`, `button.nd-nav-back-btn`, `.nd-launch-icon`,
//!   `.nd-autofix-*`, `.nd-onboarding-strip*`, `button.nd-quick-tile*`, and
//!   `button.nd-launch-card*` rule blocks.
//! - **Does NOT own**: Badges/telemetry (`badges_and_telemetry`), modal overlays
//!   (`overlays_and_modals`), or sub-tabs/previews (`subtabs_and_previews`).
//! - **Fault-isolation & safety boundaries**: Emits only GTK 4.12-safe properties and
//!   `var(--nd-*)` placeholders flattened downstream by `niridesk_design::flatten_niridesk_css`.

use std::fmt::Write as _;

use super::super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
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
"#,
        badge_tint = v.badge_tint,
        flash_wash_tint = v.flash_wash_tint,
        subcard_shadow = v.subcard_shadow,
        banner_spine_w = v.banner_spine_w,
        selected_spine_rule = v.selected_spine_rule,
        press_scale = v.press_scale,
        card_r = v.card_r,
        ctrl_r = v.ctrl_r,
        motion = v.motion,
    );
}
