//! Vector tool buttons, localized color swatches, stroke-width cycler, undo/redo buttons,
//! and inline text annotation entry wiring (all weak-ref safe).

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::UiLocale;

use crate::annotations::{
    ANNOTATION_SWATCHES, AnnotationShape, Rgba, STROKE_WIDTH_PRESETS, ToolKind,
    localized_swatch_label,
};
use crate::theme::CaptureTheme;

use super::{ToolButtonsRef, append_toolbar_sep};
use super::toast_and_scan::{compute_annotation_font_size, sanitize_inline_annotation_text};
use crate::overlay::copy::tool_button_tooltip;
use crate::overlay::state::CaptureSessionState;

type SwatchButtonsRef = Rc<RefCell<Vec<(Rgba, glib::WeakRef<gtk4::Button>)>>>;

// Eight explicit widget/state handles keep toolbar wiring flat without a single-use args struct.
#[allow(clippy::too_many_arguments)]
pub(super) fn populate_palette_controls(
    toolbar: &gtk4::Box,
    canvas: &gtk4::DrawingArea,
    text_box: &gtk4::Box,
    text_entry: &gtk4::Entry,
    state: &Rc<RefCell<CaptureSessionState>>,
    capture_theme: &CaptureTheme,
    locale: UiLocale,
    is_zh: bool,
) -> ToolButtonsRef {
    // Populate tool buttons.
    let tool_buttons: ToolButtonsRef = Rc::new(RefCell::new(Vec::new()));
    for tool in ToolKind::ALL {
        let btn = gtk4::Button::with_label(tool.icon_glyph());
        btn.add_css_class("nd-capture-tool");
        btn.set_cursor_from_name(Some("pointer"));
        btn.set_tooltip_text(Some(&tool_button_tooltip(tool, locale)));
        if state.borrow().tool == tool {
            btn.add_css_class("active");
        }
        let st_c = Rc::clone(state);
        let btns_c = Rc::clone(&tool_buttons);
        let canvas_w = canvas.downgrade();
        btn.connect_clicked(move |_| {
            st_c.borrow_mut().tool = tool;
            for (k, b_w) in btns_c.borrow().iter() {
                if let Some(b) = b_w.upgrade() {
                    if *k == tool {
                        b.add_css_class("active");
                    } else {
                        b.remove_css_class("active");
                    }
                }
            }
            if let Some(canvas_c) = canvas_w.upgrade() {
                canvas_c.queue_draw();
            }
        });
        toolbar.append(&btn);
        tool_buttons.borrow_mut().push((tool, btn.downgrade()));
    }

    append_toolbar_sep(toolbar);

    // Populate color swatch buttons (active theme accent + curated localized palette).
    let swatch_buttons: SwatchButtonsRef = Rc::new(RefCell::new(Vec::new()));
    let mut palette: Vec<(String, Rgba)> = vec![(
        if is_zh { "主题强调色" } else { "Theme Accent" }.to_string(),
        Rgba::from_design_rgb(capture_theme.theme.roles.accent),
    )];
    for (idx, (en_name, c)) in ANNOTATION_SWATCHES.iter().copied().enumerate() {
        if !palette.iter().any(|(_, existing)| *existing == c) {
            palette.push((localized_swatch_label(idx, en_name, is_zh), c));
        }
    }

    for (idx, (name, swatch_rgba)) in palette.into_iter().take(7).enumerate() {
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-capture-swatch");
        btn.set_cursor_from_name(Some("pointer"));
        btn.set_tooltip_text(Some(&name));
        let swatch_css = gtk4::CssProvider::new();
        swatch_css.load_from_string(&format!(
            "button.nd-capture-swatch {{ background-color: {}; }}",
            swatch_rgba.to_hex()
        ));
        // GTK 4.12 ABI floor: per-swatch hex colors need an inline widget CssProvider;
        // StyleContext::add_provider stays supported across the locked v4_12 target.
        #[allow(deprecated)]
        btn.style_context()
            .add_provider(&swatch_css, gtk4::STYLE_PROVIDER_PRIORITY_USER);
        if idx == 0 {
            btn.add_css_class("active");
        }
        let st_c = Rc::clone(state);
        let sw_c = Rc::clone(&swatch_buttons);
        btn.connect_clicked(move |_| {
            st_c.borrow_mut().color = swatch_rgba;
            for (c, b_w) in sw_c.borrow().iter() {
                if let Some(b) = b_w.upgrade() {
                    if *c == swatch_rgba {
                        b.add_css_class("active");
                    } else {
                        b.remove_css_class("active");
                    }
                }
            }
        });
        toolbar.append(&btn);
        swatch_buttons
            .borrow_mut()
            .push((swatch_rgba, btn.downgrade()));
    }

    append_toolbar_sep(toolbar);

    // Stroke thickness cycle button (S / M / L / XL).
    let stroke_btn = gtk4::Button::with_label("4px");
    stroke_btn.add_css_class("nd-capture-tool");
    stroke_btn.set_cursor_from_name(Some("pointer"));
    stroke_btn.set_tooltip_text(Some(if is_zh {
        "切换线条粗细"
    } else {
        "Cycle stroke width"
    }));
    {
        let st_c = Rc::clone(state);
        stroke_btn.connect_clicked(move |sb_c| {
            let mut st = st_c.borrow_mut();
            let next_idx = STROKE_WIDTH_PRESETS
                .iter()
                .position(|&w| (w - st.stroke_width).abs() < 0.5)
                .map_or(1, |i| (i + 1) % STROKE_WIDTH_PRESETS.len());
            st.stroke_width = STROKE_WIDTH_PRESETS[next_idx];
            sb_c.set_label(&format!("{}px", st.stroke_width as u32));
        });
    }
    toolbar.append(&stroke_btn);

    append_toolbar_sep(toolbar);

    // Undo / Redo buttons.
    let undo_btn = gtk4::Button::with_label("↶");
    undo_btn.add_css_class("nd-capture-tool");
    undo_btn.set_cursor_from_name(Some("pointer"));
    undo_btn.set_tooltip_text(Some(if is_zh { "撤销 (Ctrl+Z)" } else { "Undo (Ctrl+Z)" }));
    {
        let st_c = Rc::clone(state);
        let canvas_w = canvas.downgrade();
        undo_btn.connect_clicked(move |_| {
            let mut st = st_c.borrow_mut();
            if st.doc.undo() {
                st.rebuild_redacted_cache();
                if let Some(canvas_c) = canvas_w.upgrade() {
                    canvas_c.queue_draw();
                }
            }
        });
    }
    toolbar.append(&undo_btn);

    let redo_btn = gtk4::Button::with_label("↷");
    redo_btn.add_css_class("nd-capture-tool");
    redo_btn.set_cursor_from_name(Some("pointer"));
    redo_btn.set_tooltip_text(Some(if is_zh { "重做 (Ctrl+Y)" } else { "Redo (Ctrl+Y)" }));
    {
        let st_c = Rc::clone(state);
        let canvas_w = canvas.downgrade();
        redo_btn.connect_clicked(move |_| {
            let mut st = st_c.borrow_mut();
            if st.doc.redo() {
                st.rebuild_redacted_cache();
                if let Some(canvas_c) = canvas_w.upgrade() {
                    canvas_c.queue_draw();
                }
            }
        });
    }
    toolbar.append(&redo_btn);

    // Inline text entry activation commits a Text annotation.
    {
        let st_c = Rc::clone(state);
        let tb_w = text_box.downgrade();
        let canvas_w = canvas.downgrade();
        text_entry.connect_activate(move |entry_c| {
            let txt = sanitize_inline_annotation_text(&entry_c.text());
            let mut st = st_c.borrow_mut();
            if let Some(anchor) = st.pending_text_anchor.take()
                && !txt.is_empty()
            {
                let color = st.color;
                let font_size = compute_annotation_font_size(st.stroke_width);
                st.doc.push(AnnotationShape::Text {
                    anchor,
                    text: txt,
                    font_size,
                    color,
                    background_pill: true,
                });
            }
            entry_c.set_text("");
            if let Some(tb_c) = tb_w.upgrade() {
                tb_c.set_visible(false);
            }
            if let Some(canvas_c) = canvas_w.upgrade() {
                canvas_c.grab_focus();
                canvas_c.queue_draw();
            }
        });
    }

    tool_buttons
}
