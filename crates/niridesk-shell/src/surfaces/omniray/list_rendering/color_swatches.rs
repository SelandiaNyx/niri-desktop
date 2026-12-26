//! Interactive OKLCH/HEX/RGB/HSL color swatch widget, contrast foreground solver, and
//! localized calculator subtitle formatter for Omni-Ray preview cards.
//!
//! - **Owns**: `ColorSwatchReadouts`, `format_color_swatch_readouts`,
//!   `format_calc_subtitle_for_locale`, `append_swatch_copy_row`, `trace_rounded_rect`,
//!   `swatch_foreground_is_light`, and `build_color_swatch_widget`.
//! - **Does NOT own**: List rows (`listbox_and_icons`) or non-color item previews
//!   (`preview_items_media`, `preview_items_tools`).

use gtk4::prelude::*;
use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{ColorSwatchInfo, OmniEvalResult};
use tokio::sync::mpsc::UnboundedSender;

use crate::state::UiEvent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ColorSwatchReadouts {
    pub hex: String,
    pub rgb_display: String,
    pub rgb_copy: String,
    pub hsl_tag: String,
    pub hsl_display: String,
    pub hsl_copy: String,
    pub oklch_display: String,
    pub oklch_copy: String,
}

pub(crate) fn format_color_swatch_readouts(
    swatch: &ColorSwatchInfo,
    locale: UiLocale,
) -> ColorSwatchReadouts {
    let alpha_ratio = f64::from(swatch.a) / 255.0;
    let (rgb_display, rgb_copy) = if swatch.a == 255 {
        (
            format!("RGB({}, {}, {})", swatch.r, swatch.g, swatch.b),
            format!("rgb({}, {}, {})", swatch.r, swatch.g, swatch.b),
        )
    } else {
        (
            format!(
                "RGBA({}, {}, {}, {:.2})",
                swatch.r, swatch.g, swatch.b, alpha_ratio
            ),
            format!(
                "rgba({}, {}, {}, {:.2})",
                swatch.r, swatch.g, swatch.b, alpha_ratio
            ),
        )
    };

    let hsl_inner = swatch
        .hsl_summary
        .strip_prefix("HSL(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(&swatch.hsl_summary);
    let hsl_args = hsl_inner.replace('°', "");
    let hsl_copy = if swatch.a == 255 {
        format!("hsl({hsl_args})")
    } else {
        format!("hsla({hsl_args}, {alpha_ratio:.2})")
    };
    let (hsl_tag, hsl_display) = match locale {
        UiLocale::ZhCn => ("色相明度".to_string(), format!("({hsl_inner})")),
        UiLocale::EnUs => ("HSL".to_string(), swatch.hsl_summary.clone()),
    };

    let oklch_inner = swatch
        .oklch_summary
        .strip_prefix("OKLCH(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(&swatch.oklch_summary);
    let oklch_args = oklch_inner.replace([',', '°'], "");
    let oklch_args = oklch_args.split_whitespace().collect::<Vec<_>>().join(" ");
    let oklch_copy = if swatch.a == 255 {
        format!("oklch({oklch_args})")
    } else {
        format!("oklch({oklch_args} / {alpha_ratio:.2})")
    };

    ColorSwatchReadouts {
        hex: swatch.hex.clone(),
        rgb_display,
        rgb_copy,
        hsl_tag,
        hsl_display,
        hsl_copy,
        oklch_display: swatch.oklch_summary.clone(),
        oklch_copy,
    }
}

pub(crate) fn format_calc_subtitle_for_locale(
    res: &OmniEvalResult,
    locale: UiLocale,
) -> String {
    match locale {
        UiLocale::EnUs => res.subtitle.clone(),
        UiLocale::ZhCn => {
            if let Some(ref sw) = res.color {
                format!(
                    "RGB {}, {}, {} · HEX {} · OKLCH 色彩空间",
                    sw.r, sw.g, sw.b, sw.hex
                )
            } else if !res.subtitle.trim().is_empty()
                && validate_single_language_copy(UiLocale::ZhCn, &res.subtitle).is_ok()
            {
                format!("即时求值 · {}", res.subtitle)
            } else {
                format!("即时算式与进制求值 · 结果 {}", res.primary_output)
            }
        }
    }
}

fn append_swatch_copy_row(
    card: &gtk4::Box,
    tag: &str,
    display_val: &str,
    copy_val: String,
    tooltip: &str,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);

    let tag_lbl = gtk4::Label::new(Some(tag));
    tag_lbl.add_css_class("nd-overline");
    tag_lbl.set_width_chars(7);
    tag_lbl.set_xalign(0.0);

    let val_lbl = gtk4::Label::new(Some(display_val));
    val_lbl.add_css_class("nd-caption");
    val_lbl.add_css_class("nd-tabular");
    val_lbl.set_hexpand(true);
    val_lbl.set_xalign(0.0);
    val_lbl.set_ellipsize(pango::EllipsizeMode::End);

    let copy_btn = gtk4::Button::with_label(tr(locale, "复制", "Copy"));
    copy_btn.add_css_class("nd-action-btn");
    copy_btn.set_cursor_from_name(Some("pointer"));
    copy_btn.set_tooltip_text(Some(tooltip));
    copy_btn.update_property(&[gtk4::accessible::Property::Label(tooltip)]);
    let toast_lbl = match locale {
        UiLocale::ZhCn => format!("已复制 {copy_val}"),
        UiLocale::EnUs => format!("Copied {copy_val}"),
    };
    let tx_c = tx.clone();
    copy_btn.connect_clicked(move |_| {
        let _ = tx_c.send(UiEvent::CopyTextAndClose {
            text: copy_val.clone(),
            label: toast_lbl.clone(),
        });
    });

    row.append(&tag_lbl);
    row.append(&val_lbl);
    row.append(&copy_btn);
    card.append(&row);
}

fn trace_rounded_rect(cr: &gtk4::cairo::Context, wf: f64, hf: f64, rad: f64) {
    if !wf.is_finite() || !hf.is_finite() || !rad.is_finite() || wf <= 0.0 || hf <= 0.0 {
        return;
    }
    let r = rad.max(0.0).min(wf * 0.5).min(hf * 0.5);
    cr.new_sub_path();
    cr.arc(wf - r, r, r, -std::f64::consts::FRAC_PI_2, 0.0);
    cr.arc(wf - r, hf - r, r, 0.0, std::f64::consts::FRAC_PI_2);
    cr.arc(r, hf - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(r, r, r, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
    cr.close_path();
}

pub(crate) fn swatch_foreground_is_light(r: u8, g: u8, b: u8, a: u8) -> bool {
    let alpha = f64::from(a) / 255.0;
    // Composite against the neutral mid-tone checkerboard backdrop (`#DADEE4`) so translucent
    // swatches always select readable `#HEX` foreground contrast.
    let backdrop = niridesk_design::Rgb::new(218, 222, 228);
    let fg = niridesk_design::Rgb::new(r, g, b);
    let composited = backdrop.mix(fg, alpha);
    composited.contrast_ratio(niridesk_design::Rgb::WHITE)
        >= composited.contrast_ratio(niridesk_design::Rgb::BLACK)
}

pub(super) fn build_color_swatch_widget(
    swatch: &ColorSwatchInfo,
    subtitle: &str,
    locale: UiLocale,
    tx: &UnboundedSender<UiEvent>,
) -> gtk4::Box {
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    card.add_css_class("nd-bento-card");

    let light_fg = swatch_foreground_is_light(swatch.r, swatch.g, swatch.b, swatch.a);
    let is_translucent = swatch.a < 255;

    let overlay = gtk4::Overlay::new();
    let area = gtk4::DrawingArea::new();
    area.set_content_height(72);
    area.set_hexpand(true);
    let rgba = gdk4::RGBA::new(
        f32::from(swatch.r) / 255.0,
        f32::from(swatch.g) / 255.0,
        f32::from(swatch.b) / 255.0,
        f32::from(swatch.a) / 255.0,
    );
    area.set_draw_func(move |_, cr, w, h| {
        if w <= 0 || h <= 0 {
            return;
        }
        let wf = f64::from(w);
        let hf = f64::from(h);
        trace_rounded_rect(cr, wf, hf, 10.0);
        if is_translucent {
            let _ = cr.save();
            cr.clip_preserve();
            cr.set_source_rgba(0.91, 0.92, 0.94, 1.0);
            let _ = cr.paint();
            cr.set_source_rgba(0.76, 0.78, 0.82, 1.0);
            let tile = 8.0_f64;
            let cols = (wf / tile).ceil() as i32;
            let rows = (hf / tile).ceil() as i32;
            for row in 0..rows {
                for col in 0..cols {
                    if (row + col) % 2 == 1 {
                        cr.rectangle(f64::from(col) * tile, f64::from(row) * tile, tile, tile);
                    }
                }
            }
            let _ = cr.fill();
            let _ = cr.restore();
            trace_rounded_rect(cr, wf, hf, 10.0);
        }
        cr.set_source_rgba(
            f64::from(rgba.red()),
            f64::from(rgba.green()),
            f64::from(rgba.blue()),
            f64::from(rgba.alpha()),
        );
        let _ = cr.fill_preserve();
        cr.set_line_width(1.0);
        if light_fg {
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.22);
        } else {
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.16);
        }
        let _ = cr.stroke();
    });
    overlay.set_child(Some(&area));

    let hex_badge = gtk4::Label::new(Some(&swatch.hex));
    hex_badge.add_css_class("nd-headline");
    hex_badge.add_css_class("nd-tabular");
    hex_badge.set_halign(gtk4::Align::Center);
    hex_badge.set_valign(gtk4::Align::Center);
    hex_badge.add_css_class(if light_fg {
        "nd-swatch-fg-light"
    } else {
        "nd-swatch-fg-dark"
    });
    overlay.add_overlay(&hex_badge);
    card.append(&overlay);

    let sub_lbl = gtk4::Label::new(Some(subtitle));
    sub_lbl.add_css_class("nd-caption");
    sub_lbl.set_wrap(true);
    sub_lbl.set_halign(gtk4::Align::Start);
    card.append(&sub_lbl);

    let readouts = format_color_swatch_readouts(swatch, locale);
    append_swatch_copy_row(
        &card,
        "HEX",
        &readouts.hex,
        readouts.hex.clone(),
        tr(locale, "复制 HEX", "Copy HEX"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        "RGB",
        &readouts.rgb_display,
        readouts.rgb_copy,
        tr(locale, "复制 RGB", "Copy RGB"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        &readouts.hsl_tag,
        &readouts.hsl_display,
        readouts.hsl_copy,
        tr(locale, "复制色相明度", "Copy HSL"),
        locale,
        tx,
    );
    append_swatch_copy_row(
        &card,
        "OKLCH",
        &readouts.oklch_display,
        readouts.oklch_copy,
        tr(locale, "复制 OKLCH", "Copy OKLCH"),
        locale,
        tx,
    );

    card
}
