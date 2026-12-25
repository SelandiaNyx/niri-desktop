//! Non-focus-stealing Micro-OSD, toast, swatch foreground, lock/power overlays,
//! and optical popover/tooltip CSS template fragment.
//!
//! Uses `{{`/`}}` literal braces and `{token}` placeholders consumed by `super::DRAWERS_AND_STOCK_CSS`
//! and expanded once by `gtk_css::base_tokens::render_css_template`.

pub(super) const OSD_AND_POPOVERS_CSS: &str = r#"/* Non-Focus-Stealing Micro-OSD, Toast, Lock, Power & Optical Popovers / Tooltips */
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

"#;
