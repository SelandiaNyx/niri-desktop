//! Modal overlay stylesheet rules: `Ctrl+K` command/setting jump overlay,
//! 10-second display auto-revert safety dialog, and first-run OOBE wizard overlay.
//!
//! - **Owns**: `.nd-jump-*`, `.nd-revert-*`, and `.nd-oobe-*` CSS rule blocks.
//! - **Does NOT own**: Badges/telemetry (`badges_and_telemetry`), Home overview chrome
//!   (`home_overview`), or sub-tabs/previews (`subtabs_and_previews`).
//! - **Fault-isolation & safety boundaries**: Emits only GTK 4.12-safe properties and
//!   `var(--nd-*)` placeholders flattened downstream by `niridesk_design::flatten_niridesk_css`.

use std::fmt::Write as _;

use super::super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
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
"#,
        modal_scrim = v.modal_scrim,
        revert_scrim = v.revert_scrim,
        modal_shadow = v.modal_shadow,
        revert_shadow = v.revert_shadow,
        selected_spine_rule = v.selected_spine_rule,
        ctrl_r = v.ctrl_r,
        win_r = v.win_r,
        motion = v.motion,
    );
}
