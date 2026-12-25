//! Edge-anchored Quick Control Deck, Dynamic Island, tray menu card, AI Drawer, and Bento card
//! CSS template fragment.
//!
//! ## What This Module Owns
//! - Surface chrome for `.nd-quick-deck`, `.nd-notification-drawer`, `.nd-omniray`,
//!   `.nd-ai-drawer`, `.nd-dynamic-island`, and `.nd-tray-menu-card`.
//! - Dynamic Island artwork, status dot, transport/play buttons, scrubber, `.nd-rail-media-pill`,
//!   AI bubble/compact overrides, and `.nd-bento-card`.
//!
//! ## What This Module Does NOT Own
//! - Base window rules, classic/floating rail containers, workspace dots, or SNI tray/dock pods
//!   (see sibling modules under `gtk_css::rail_css`).
//!
//! ## Safety & Degradation Boundaries
//! - Static template fragment only; uses `{{`/`}}` literal braces and `{token}` placeholders
//!   expanded once by `gtk_css::base_tokens::render_css_template` before GTK 4.12 flattening.

pub(super) const DECK_ISLAND_AI_CSS: &str = r#"/* Edge-Anchored Quick Control Deck, Dynamic Island, AI Drawer & Flyouts */
.nd-quick-deck,
.nd-notification-drawer,
.nd-omniray,
.nd-ai-drawer,
.nd-dynamic-island,
.nd-tray-menu-card {{
  background-color: {deck_bg};
  background-image: {glass_sheen};
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-strong);
  border-radius: {deck_r}px;
  box-shadow: {floating_rim};
  padding: {gap}px;
}}

.nd-tray-menu-card {{
  padding: 6px;
  min-width: 184px;
}}

.nd-dynamic-island {{
  padding: 12px 14px;
}}

.nd-island-art {{
  background-color: var(--nd-sunken);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
}}

.nd-island-title {{
  font-size: {title_px}px;
  font-weight: 700;
  color: var(--nd-ink);
}}

.nd-island-status-dot {{
  min-width: 6px;
  min-height: 6px;
  border-radius: 999px;
  background-color: var(--nd-ink-muted);
}}

.nd-island-status-dot.playing {{
  background-color: var(--nd-accent);
}}

button.nd-island-transport-btn {{
  background-color: transparent;
  color: var(--nd-ink);
  border: {border_w}px solid transparent;
  border-radius: {pill_r}px;
  min-height: 30px;
  min-width: 34px;
  padding: 4px 10px;
  {motion_fast}
}}

button.nd-island-transport-btn:hover {{
  background-color: var(--nd-glass-hover);
  border-color: var(--nd-border-subtle);
}}

button.nd-island-transport-btn:active {{
  background-color: var(--nd-glass-press);
}}

button.nd-island-transport-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 1px;
}}

button.nd-island-transport-btn:disabled {{
  opacity: 0.42;
}}

button.nd-island-play-btn {{
  background-color: var(--nd-accent);
  color: var(--nd-on-accent);
  border: none;
  border-radius: {pill_r}px;
  min-width: 44px;
  min-height: 34px;
  padding: 4px 14px;
  {motion_fast}
}}

button.nd-island-play-btn:hover {{
  background-color: var(--nd-accent-hover);
}}

button.nd-island-play-btn:active {{
  background-color: var(--nd-accent-active);
}}

button.nd-island-play-btn:focus-visible {{
  outline: 2px solid var(--nd-accent);
  outline-offset: 2px;
}}

button.nd-island-play-btn:disabled {{
  opacity: 0.42;
}}

.nd-island-seek-lbl {{
  font-size: {caption_px}px;
  font-weight: 600;
}}

scale.nd-island-scrubber trough {{
  min-height: 4px;
}}

scale.nd-island-scrubber slider {{
  min-width: 12px;
  min-height: 12px;
  margin: -4px;
}}

button.nd-rail-media-pill {{
  background-color: var(--nd-sunken);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {pill_r}px;
  padding: 2px 8px;
  {motion_fast}
}}

button.nd-rail-media-pill:hover,
button.nd-rail-media-pill.active {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border-color: var(--nd-accent);
}}

.nd-ai-bubble {{
  background-color: transparent;
  color: var(--nd-ink);
  border: none;
  border-radius: {card_r}px;
  box-shadow: none;
  padding: 4px 2px;
  {motion_fast}
}}

.nd-ai-bubble.user {{
  background-color: var(--nd-accent-container);
  color: var(--nd-on-accent-container);
  border: {border_w}px solid var(--nd-border-subtle);
  padding: 8px 12px;
}}

.nd-ai-status-strip {{
  background-color: transparent;
  border-bottom: {border_w}px solid var(--nd-border-subtle);
  padding: 2px 2px 6px 2px;
}}

.nd-ai-drawer button.nd-icon-btn {{
  min-width: 18px;
  min-height: 18px;
  padding: 4px;
}}

.nd-ai-drawer button.nd-action-btn,
.nd-ai-drawer button.nd-chip {{
  min-height: 18px;
  padding: 4px 8px;
  font-size: {caption_px}px;
}}

.nd-ai-drawer textview.nd-omniray-entry {{
  padding: 0px;
  min-height: 0px;
}}

.nd-ai-drawer .nd-code-preview {{
  font-size: 12px;
  padding: 8px 10px;
}}

.nd-bento-card {{
  background-color: var(--nd-surface-high);
  color: var(--nd-ink);
  border: {border_w}px solid var(--nd-border-subtle);
  border-radius: {card_r}px;
  box-shadow: {specular_card};
  padding: 12px;
  {motion_fast}
}}

.nd-bento-card:hover {{
  border-color: var(--nd-border-strong);
}}

"#;
