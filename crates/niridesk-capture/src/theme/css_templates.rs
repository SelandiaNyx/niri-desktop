//! Raw Spatial Glass v2 GTK 4.12 CSS templates for `niridesk-capture` overlay toolbar, swatches,
//! toast, inline text popover, and Pin-to-Screen sticker windows.
//!
//! # Responsibilities
//! - Formats the `niridesk-capture` CSS rules from pre-sanitized [`super::css::CaptureCssMetrics`].
//! - Uses only GTK 4.12-safe properties (never `cursor:` or `gap:`); `var(--nd-*)` and
//!   `color-mix(...)` placeholders here are statically flattened by
//!   `niridesk_design::flatten_niridesk_css` before reaching `gtk4::CssProvider`.
//!
//! # Non-Responsibilities
//! - Does NOT perform float clamping, token validation, or theme loading.

use super::css::CaptureCssMetrics;

/// Render the unflattened `niridesk-capture` overlay & Pin-to-Screen stylesheet fragment.
pub(super) fn render_capture_css(m: &CaptureCssMetrics) -> String {
    let CaptureCssMetrics {
        toolbar_bg,
        toast_bg,
        pill_bg,
        border_w,
        toolbar_radius,
        card_radius,
        ctrl_radius,
        accent_hex,
        on_accent_hex,
        ink_hex,
        muted_hex,
        success_hex,
        on_success_hex,
        on_error_hex,
        glass_sheen,
        toolbar_shadow,
        card_shadow,
        ctrl_rim,
        danger_hover_pct,
        spine_rule,
        motion_fast,
        meta_px,
    } = m;

    format!(
        r#"
/* === niridesk-capture Spatial Glass v2 overlay & annotation toolbar === */

window.nd-capture-window {{
  background-color: transparent;
}}

.nd-capture-toolbar {{
  background-color: {toolbar_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {toolbar_radius}px;
  padding: 6px 10px;
  box-shadow: {toolbar_shadow};
}}

.nd-capture-sep {{
  background-color: var(--nd-border-strong);
  min-width: 1px;
  margin: 4px 4px;
}}

button.nd-capture-tool {{
  min-width: 34px;
  min-height: 32px;
  padding: 4px 8px;
  border-radius: {ctrl_radius}px;
  border: {border_w}px solid transparent;
  background-image: none;
  background-color: transparent;
  color: {ink_hex};
  font-weight: 600;
  {motion_fast}
}}

button.nd-capture-tool:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-border-strong);
}}

button.nd-capture-tool:active {{
  background-color: var(--nd-glass-press);
}}

button.nd-capture-tool.active {{
  background-color: {accent_hex};
  color: {on_accent_hex};
  border-color: {accent_hex};
  box-shadow: {ctrl_rim};
}}

button.nd-capture-tool:focus-visible,
button.nd-capture-action:focus-visible,
button.nd-capture-swatch:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-capture-action {{
  min-height: 32px;
  padding: 4px 12px;
  border-radius: {ctrl_radius}px;
  border: {border_w}px solid var(--nd-border-strong);
  background-image: none;
  background-color: {pill_bg};
  color: {ink_hex};
  box-shadow: {ctrl_rim};
  font-weight: 600;
  {motion_fast}
}}

button.nd-capture-action:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-hairline-strong);
}}

button.nd-capture-action:active {{
  background-color: var(--nd-glass-press);
}}

button.nd-capture-action.primary {{
  background-color: {accent_hex};
  color: {on_accent_hex};
  border-color: {accent_hex};
}}

button.nd-capture-action.primary:hover {{
  background-color: var(--nd-accent-hover);
  color: {on_accent_hex};
  border-color: var(--nd-accent-hover);
}}

button.nd-capture-action.success {{
  background-color: {success_hex};
  color: {on_success_hex};
  border-color: {success_hex};
}}

button.nd-capture-action.success:hover {{
  background-color: color-mix(in oklab, var(--nd-success) 86%, var(--nd-on-success));
  color: {on_success_hex};
  border-color: {success_hex};
}}

button.nd-capture-action.danger {{
  color: var(--nd-danger);
  border-color: color-mix(in oklab, var(--nd-danger) 48%, var(--nd-border-strong));
}}

button.nd-capture-action.danger:hover {{
  background-color: color-mix(in oklab, var(--nd-danger) {danger_hover_pct}%, var(--nd-surface-high));
  color: var(--nd-danger);
  border-color: var(--nd-danger);
}}

button.nd-capture-action.danger:active {{
  background-color: var(--nd-danger);
  color: {on_error_hex};
  border-color: var(--nd-danger);
}}

button.nd-capture-swatch {{
  min-width: 22px;
  min-height: 22px;
  padding: 0;
  border-radius: 999px;
  border: 2px solid var(--nd-border-subtle);
  {motion_fast}
}}

button.nd-capture-swatch:hover {{
  border-color: var(--nd-ink);
}}

button.nd-capture-swatch.active {{
  border-color: {ink_hex};
  box-shadow: 0 0 0 2px {accent_hex};
}}

.nd-capture-toast {{
  background-color: {toast_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid var(--nd-border-strong);
  {spine_rule}
  border-radius: {card_radius}px;
  padding: 8px 14px;
  color: {ink_hex};
  font-weight: 600;
  box-shadow: {card_shadow};
}}

.nd-capture-text-box {{
  background-color: {toolbar_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid {accent_hex};
  {spine_rule}
  border-radius: {card_radius}px;
  padding: 6px;
  box-shadow: {card_shadow};
}}

entry.nd-capture-text-entry {{
  min-width: 220px;
  color: {ink_hex};
  background-color: {pill_bg};
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {ctrl_radius}px;
  padding: 4px 8px;
}}

label.nd-capture-meta {{
  color: {muted_hex};
  font-size: {meta_px}px;
  font-weight: 600;
}}

/* === Pin-to-Screen floating sticker window (GTK 4.12 flattened) === */

window.nd-capture-pin-window {{
  background-color: transparent;
}}

.nd-capture-pin-frame {{
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {ctrl_radius}px;
  box-shadow: {card_shadow};
  background-color: transparent;
}}

.nd-capture-pin-hud {{
  background-color: {toolbar_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {card_radius}px;
  padding: 4px 6px;
  box-shadow: {card_shadow};
}}

button.nd-capture-pin-btn {{
  min-width: 28px;
  min-height: 26px;
  padding: 2px 8px;
  border-radius: {ctrl_radius}px;
  border: {border_w}px solid transparent;
  background-image: none;
  background-color: transparent;
  color: {ink_hex};
  font-size: {meta_px}px;
  font-weight: 600;
  {motion_fast}
}}

button.nd-capture-pin-btn:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-border-strong);
}}

button.nd-capture-pin-btn:active {{
  background-color: var(--nd-glass-press);
}}

button.nd-capture-pin-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: -2px;
}}

button.nd-capture-pin-btn.danger {{
  color: var(--nd-danger);
}}

button.nd-capture-pin-btn.danger:hover {{
  background-color: color-mix(in oklab, var(--nd-danger) {danger_hover_pct}%, var(--nd-surface-high));
  color: var(--nd-danger);
  border-color: var(--nd-danger);
}}

label.nd-capture-pin-badge {{
  background-color: {toast_bg};
  background-image: {glass_sheen};
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {card_radius}px;
  padding: 4px 10px;
  color: {ink_hex};
  font-size: {meta_px}px;
  font-weight: 700;
  box-shadow: {ctrl_rim};
}}
"#
    )
}
