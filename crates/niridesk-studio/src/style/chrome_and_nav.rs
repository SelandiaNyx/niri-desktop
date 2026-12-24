//! Studio window chrome, navigation rail, pastel category icon badges, editorial viewport,
//! context bar, T1 domain cards, and T2a hairline-separated list/row CSS rules.
//!
//! - **Owns**: CSS rules emitted before the process-tree block in `generate_studio_css`.
//! - **Does NOT own**: Input controls (`controls_and_inputs`), domain widgets (`domain_widgets`),
//!   or OKLab static flattening (`niridesk-design`).
//! - **Fault-isolation & safety boundaries**: Uses only GTK 4.12-safe properties and `var(--nd-*)`
//!   placeholders flattened by `niridesk_design::flatten_niridesk_css`.

use std::fmt::Write as _;

use super::tokens::StyleVars;

pub(super) fn append_css(out: &mut String, v: &StyleVars<'_>) {
    let _ = write!(
        out,
        r#"
/* === NiriDesk Studio (`org.niridesk.Studio`) === */
window.nd-studio-window {{
  color: var(--nd-ink);
}}

.nd-studio-headerbar {{
  background-color: var(--nd-surface-low);
  color: var(--nd-ink);
  border-bottom: 1px solid var(--nd-border-subtle);
  min-height: 44px;
}}

.nd-studio-rail {{
  background-color: var(--nd-surface-low);
  border-right: 1px solid var(--nd-border-subtle);
  min-width: 224px;
  padding: 8px 8px;
}}

window.nd-studio-window.archetype-soft .nd-studio-rail {{
  background-color: var(--nd-surface-card);
  border-right: 1px solid var(--nd-border-subtle);
  padding: 8px 8px;
}}

window.nd-studio-window.archetype-soft .nd-domain-card {{
  border-color: var(--nd-border-subtle);
}}

window.nd-studio-window.archetype-chamfer .nd-studio-rail {{
  background-color: var(--nd-sunken);
  border-right: 1px solid var(--nd-border-strong);
  padding: 8px 8px;
}}

window.nd-studio-window.archetype-chamfer .nd-domain-card,
window.nd-studio-window.archetype-chamfer .nd-domain-hero {{
  border-color: var(--nd-border-strong);
}}

.nd-jump-trigger {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink-secondary);
  border: 1px solid var(--nd-border-strong);
  border-radius: {ctrl_r}px;
  padding: 4px 8px;
  min-height: 22px;
  font-size: {ctrl_sm_px}px;
  {motion}
}}

.nd-jump-trigger:hover {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border-color: var(--nd-accent);
}}

.nd-jump-trigger:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

.nd-jump-trigger:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

.nd-nav-list {{
  background-color: transparent;
}}

.nd-nav-list > row {{
  background-color: transparent;
  border-radius: {nav_radius}px;
  padding: 0;
  margin: 1px 0;
}}

/* Grouped rail section headers: non-selectable rows with no hover/selection chrome */
.nd-nav-list > row.nd-nav-group-row,
.nd-nav-list > row.nd-nav-group-row:hover,
.nd-nav-list > row.nd-nav-group-row:selected {{
  background-color: transparent;
  margin: 10px 0 2px 0;
  padding: 0;
}}

.nd-nav-group-hdr {{
  font-size: {nav_sub_px}px;
  font-weight: 700;
  letter-spacing: 0.06em;
  color: var(--nd-ink-muted);
  padding: 0 10px;
}}

/* Fixed 24x24px rounded-square category badge: 14px icon + 5px padding on all sides */
.nd-nav-badge {{
  min-width: 14px;
  min-height: 14px;
  padding: 5px;
  border-radius: {nav_badge_r}px;
  {motion}
}}

.nd-nav-badge.tone-accent {{
  background-color: var(--nd-accent-container);
}}
.nd-nav-badge.tone-accent .nd-nav-icon {{
  color: var(--nd-accent);
}}

.nd-nav-badge.tone-sky {{
  background-color: {nav_sky_bg};
}}
.nd-nav-badge.tone-sky .nd-nav-icon {{
  color: {nav_sky_fg};
}}

.nd-nav-badge.tone-mint {{
  background-color: {nav_mint_bg};
}}
.nd-nav-badge.tone-mint .nd-nav-icon {{
  color: {nav_mint_fg};
}}

.nd-nav-badge.tone-peach {{
  background-color: {nav_peach_bg};
}}
.nd-nav-badge.tone-peach .nd-nav-icon {{
  color: {nav_peach_fg};
}}

.nd-nav-badge.tone-mauve {{
  background-color: {nav_mauve_bg};
}}
.nd-nav-badge.tone-mauve .nd-nav-icon {{
  color: {nav_mauve_fg};
}}

.nd-nav-icon {{
  color: var(--nd-ink-muted);
  {motion}
}}

.nd-nav-list > row:hover .nd-nav-icon {{
  color: var(--nd-ink);
}}

.nd-nav-list > row:selected .nd-nav-badge {{
  background-color: var(--nd-accent);
}}

.nd-nav-list > row:selected .nd-nav-icon {{
  color: var(--nd-on-accent);
}}

/* 34px outer height nav rows with 24px pastel category icon badge */
.nd-nav-row {{
  background-color: transparent;
  color: var(--nd-ink-secondary);
  border: 1px solid transparent;
  border-radius: {nav_radius}px;
  padding: 4px 8px;
  min-height: 24px;
  {motion}
}}

.nd-nav-list > row:hover .nd-nav-row {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border-color: var(--nd-border-subtle);
}}

.nd-nav-list > row:active .nd-nav-row {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

.nd-nav-list > row:focus-visible .nd-nav-row {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-nav-list > row:selected .nd-nav-row,
.nd-nav-row.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
  {selected_spine_rule}
}}

.nd-nav-title {{
  font-size: {nav_title_px}px;
  font-weight: 500;
  color: var(--nd-ink);
}}

.nd-nav-list > row:selected .nd-nav-title,
.nd-nav-row.active .nd-nav-title {{
  font-weight: 600;
}}

/* Decoupled in-card row/subsection title (calm weight 500 instead of shouting 700 bold) */
.nd-row-title {{
  font-size: {row_title_px}px;
  font-weight: 500;
  color: var(--nd-ink);
}}

.nd-row.selected .nd-row-title,
button.nd-row.selected .nd-row-title {{
  font-weight: 600;
}}

.nd-nav-subtitle {{
  font-size: {nav_sub_px}px;
  color: var(--nd-ink-muted);
}}

.nd-rail-footer-card {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 4px 8px;
}}

.nd-rail-status-line {{
  background-color: var(--nd-sunken);
  border: 1px solid var(--nd-border-subtle);
  border-radius: {ctrl_r}px;
  padding: 3px 8px;
  min-height: 18px;
}}

.nd-status-dot {{
  background-color: var(--nd-ink-muted);
  border-radius: 999px;
  min-width: 7px;
  min-height: 7px;
}}

.nd-status-dot.ok {{
  background-color: var(--nd-success);
}}

.nd-status-dot.warn {{
  background-color: var(--nd-warning);
}}

.nd-status-dot.err {{
  background-color: var(--nd-error);
}}

/* Compact 28px icon-only HeaderBar actions (Theme Dark/Light & Locale toggle) */
button.nd-header-icon-btn {{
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

button.nd-header-icon-btn:hover {{
  background-color: var(--nd-surface-highest);
  border-color: var(--nd-accent);
  color: var(--nd-accent);
}}

button.nd-header-icon-btn:active {{
  background-color: var(--nd-sunken);
  {press_scale}
}}

button.nd-header-icon-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

/* Editorial Asymmetric Content Viewport */
.nd-studio-viewport {{
  background-color: transparent;
}}

.nd-domain-page {{
  padding: 12px 20px 24px 20px;
}}

/* Compact single-line Context Bar (32px height: subtab bar on left + live status badge on right) */
.nd-context-bar {{
  min-height: 32px;
  padding: 0;
}}

/* Compact Home Overview top greeting + health status strip (no oversized hero box) */
.nd-home-header {{
  padding: 2px 2px 4px 2px;
  min-height: 36px;
}}

.nd-domain-hero {{
  background-color: var(--nd-surface-card);
  border: {border_w}px solid var(--nd-border-strong);
  {hero_spine_rule}
  border-radius: {card_r}px;
  padding: 10px 14px;
  box-shadow: {hero_shadow};
}}

/* T1 Surface: Domain Section Card (sole bordered elevated section container) */
.nd-domain-card {{
  background-color: var(--nd-surface-card);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  padding: {card_pad}px;
  box-shadow: {card_shadow};
  {motion}
}}

.nd-domain-card:hover {{
  border-color: var(--nd-border-strong);
}}

.nd-domain-card.jump-flash {{
  background-color: color-mix(in oklab, var(--nd-accent) {flash_wash_tint}%, var(--nd-surface-card));
  border-color: var(--nd-accent);
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
  box-shadow: 0 0 0 3px color-mix(in oklab, var(--nd-accent) 22%, transparent);
}}

/* T2a Surface: Borderless Hairline-Separated List & Rows (eliminates Russian-doll boxes) */
.nd-list {{
  background-color: var(--nd-surface-high);
  border: none;
  border-radius: {ctrl_r}px;
  padding: 0;
}}

.nd-list > .nd-row,
.nd-list > button.nd-row {{
  background-image: none;
  background-color: transparent;
  color: var(--nd-ink);
  border: none;
  border-radius: 0;
  box-shadow: none;
  padding: 6px 12px;
  min-height: 24px;
  {motion}
}}

.nd-list > .nd-row:first-child,
.nd-list > button.nd-row:first-child {{
  border-top-left-radius: {ctrl_r}px;
  border-top-right-radius: {ctrl_r}px;
}}

.nd-list > .nd-row:last-child,
.nd-list > button.nd-row:last-child {{
  border-bottom-left-radius: {ctrl_r}px;
  border-bottom-right-radius: {ctrl_r}px;
}}

.nd-list > .nd-row:not(:last-child),
.nd-list > button.nd-row:not(:last-child) {{
  border-bottom: 1px solid var(--nd-border-subtle);
}}

.nd-list > .nd-row.compact,
.nd-list > button.nd-row.compact {{
  padding: 4px 10px;
  min-height: 22px;
}}

.nd-list > button.nd-row:hover,
.nd-list > .nd-row.interactive:hover {{
  background-color: var(--nd-glass-hover);
}}

.nd-list > button.nd-row:active {{
  background-color: var(--nd-sunken);
}}

.nd-list > button.nd-row:focus-visible,
.nd-list > .nd-row:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

.nd-list > .nd-row.selected,
.nd-list > button.nd-row.selected {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  {selected_spine_rule}
}}
"#,
        nav_badge_r = v.nav_badge_r,
        nav_sky_bg = v.nav_sky_bg,
        nav_sky_fg = v.nav_sky_fg,
        nav_mint_bg = v.nav_mint_bg,
        nav_mint_fg = v.nav_mint_fg,
        nav_peach_bg = v.nav_peach_bg,
        nav_peach_fg = v.nav_peach_fg,
        nav_mauve_bg = v.nav_mauve_bg,
        nav_mauve_fg = v.nav_mauve_fg,
        row_title_px = v.row_title_px,
        nav_title_px = v.nav_title_px,
        ctrl_sm_px = v.ctrl_sm_px,
        nav_sub_px = v.nav_sub_px,
        flash_wash_tint = v.flash_wash_tint,
        hero_shadow = v.hero_shadow,
        card_shadow = v.card_shadow,
        selected_spine_rule = v.selected_spine_rule,
        hero_spine_rule = v.hero_spine_rule,
        press_scale = v.press_scale,
        card_r = v.card_r,
        ctrl_r = v.ctrl_r,
        nav_radius = v.nav_radius,
        card_pad = v.card_pad,
        border_w = v.border_w,
        motion = v.motion,
    );
}
