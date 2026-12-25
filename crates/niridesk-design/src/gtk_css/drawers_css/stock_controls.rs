//! Native GTK4 stock control styling (switches, entries, dropdowns, checks,
//! separators, scrollbars, and libadwaita toasts) CSS template fragment.
//!
//! Uses `{{`/`}}` literal braces and `{token}` placeholders consumed by `super::DRAWERS_AND_STOCK_CSS`
//! and expanded once by `gtk_css::base_tokens::render_css_template`.

pub(super) const STOCK_CONTROLS_CSS: &str = r#"/* Cohesive Native GTK4 Stock Controls (Switches, Inputs, Dropdowns, Scrollbars, Separators, Toasts)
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

"#;
