//! In-page segmented sub-tab bar, appearance dual desktop/lock preview stage,
//! and recessed miniature terminal preview container CSS rules.
//!
//! - **Owns**: `.nd-subtab-*`, `.nd-preview-*`, and `.nd-terminal-preview*` rule blocks.
//! - **Does NOT own**: Badges/telemetry (`badges_and_telemetry`), modal overlays
//!   (`overlays_and_modals`), or Home overview chrome (`home_overview`).
//! - **Fault-isolation & safety boundaries**: Emits only GTK 4.12-safe properties and
//!   `var(--nd-*)` placeholders flattened downstream by `niridesk_design::flatten_niridesk_css`.

use std::fmt::Write as _;

use super::super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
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
        press_scale = v.press_scale,
        card_r = v.card_r,
        ctrl_r = v.ctrl_r,
        pill_r = v.pill_r,
        subtab_inner_r = v.subtab_inner_r,
        motion = v.motion,
        mono = v.mono,
        cjk = v.cjk,
    );
}
