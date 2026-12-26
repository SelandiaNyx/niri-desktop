//! OOBE Wizard Steps 1 & 2: Display Language (`step-0`) and Live Appearance / Geometry
//! Archetype Preview (`step-1`).
//!
//! - **Owns**: `build_step_language` and `build_step_appearance`.
//! - **Does NOT own**: Readiness probes / shortcuts (`steps_readiness_keys.rs`) or modal overlay
//!   chrome (`mod.rs`).
//! - **Fault-isolation & safety boundaries**:
//!   - Language option labels `"简体中文"` and `"English"` carry `.nd-user-content` so strict
//!     single-language audits pass in both locales without flagging native autonyms.
//!   - Every theme/archetype change updates `runtime.theme_state`, broadcasts live CSS via
//!     `coord.notify_theme_changed`, and skips disk persistence when `runtime.read_only_mode` is set.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{ColorMode, CornerProfile, find_preset, tr};
use niridesk_ipc::UiLocale;

use super::CURATED_OOBE_PRESETS;
use crate::domains::{
    DomainCoordinator, build_group_label, build_segmented, configure_ellipsize, set_pointer,
};
use crate::runtime::StudioRuntime;
use crate::style::archetype_labels;

/// Build Step 1 (`step-0`): Display Language Selection (`简体中文` / `English`).
pub(super) fn build_step_language(coord: &DomainCoordinator, loc: UiLocale) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 14);
    page.set_valign(gtk4::Align::Center);
    page.set_margin_top(12);
    page.set_margin_bottom(12);

    let heading = gtk4::Label::new(Some(tr(
        loc,
        "选择你偏好的界面语言",
        "Choose Your Display Language",
    )));
    heading.add_css_class("nd-section-title");
    heading.set_halign(gtk4::Align::Center);

    let desc = gtk4::Label::new(Some(tr(
        loc,
        "选定后整个桌面、状态栏与控制中心会立即同步切换，之后可随时在右上角一键更改。",
        "Your desktop, status bar, and control center switch immediately. You can change this anytime from the top bar.",
    )));
    desc.add_css_class("nd-caption");
    desc.set_halign(gtk4::Align::Center);
    desc.set_justify(gtk4::Justification::Center);
    desc.set_wrap(true);

    let grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(12)
        .column_homogeneous(true)
        .hexpand(true)
        .margin_top(8)
        .build();

    let options: [(UiLocale, &str, &str); 2] = [
        (
            UiLocale::ZhCn,
            "简体中文",
            tr(loc, "纯净中文界面与本地化日期", "Pure Chinese interface & dates"),
        ),
        (
            UiLocale::EnUs,
            "English",
            tr(loc, "纯净英文界面与国际排版", "Pure English interface & layout"),
        ),
    ];

    for (idx, (target_loc, autonym, caption)) in options.into_iter().enumerate() {
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        col.set_margin_top(10);
        col.set_margin_bottom(10);

        let title = gtk4::Label::new(Some(autonym));
        title.add_css_class("nd-section-title");
        title.add_css_class("nd-user-content");
        title.set_halign(gtk4::Align::Center);

        let sub = gtk4::Label::new(Some(caption));
        sub.add_css_class("nd-caption");
        sub.set_halign(gtk4::Align::Center);
        sub.set_wrap(true);
        sub.set_justify(gtk4::Justification::Center);

        col.append(&title);
        col.append(&sub);

        let btn = gtk4::Button::builder().child(&col).build();
        btn.add_css_class("nd-tile");
        if target_loc == loc {
            btn.add_css_class("selected");
        }
        btn.set_hexpand(true);
        btn.update_property(&[gtk4::accessible::Property::Label(autonym)]);
        set_pointer(&btn);

        let coord_c = coord.clone();
        btn.connect_clicked(move |_| {
            let hook = coord_c.locale_switch_hook.borrow().clone();
            if let Some(hook) = hook {
                hook(target_loc);
            }
        });
        grid.attach(&btn, idx as i32, 0, 1, 1);
    }

    page.append(&heading);
    page.append(&desc);
    page.append(&grid);
    page
}

/// Build Step 2 (`step-1`): Live Polarity, Structural Archetype & Curated Preset Preview.
pub(super) fn build_step_appearance(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let page = gtk4::Box::new(gtk4::Orientation::Vertical, 12);

    let heading = gtk4::Label::new(Some(tr(
        loc,
        "实时预览几何风格与配色主题",
        "Preview Geometry & Theme Live",
    )));
    heading.add_css_class("nd-section-title");
    heading.set_halign(gtk4::Align::Start);

    let desc = gtk4::Label::new(Some(tr(
        loc,
        "点选即可在当前窗口实时生效，全部配色均满足高对比度可读性要求。",
        "Selections apply live to this window. Every preset maintains high-contrast legibility.",
    )));
    desc.add_css_class("nd-caption");
    desc.set_halign(gtk4::Align::Start);
    desc.set_wrap(true);

    let active_cfg = runtime.theme_state.borrow().clone();

    // 1. Polarity segmented toggle (Dark / Light)
    let mode_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let mode_lbl = gtk4::Label::new(Some(tr(loc, "明暗外观", "Color Mode")));
    mode_lbl.add_css_class("nd-row-title");
    mode_lbl.set_hexpand(true);
    mode_lbl.set_halign(gtk4::Align::Start);

    let mode_seg = build_segmented(
        &[
            (ColorMode::Dark, tr(loc, "深色", "Dark"), None),
            (ColorMode::Light, tr(loc, "浅色", "Light"), None),
        ],
        active_cfg.mode,
        {
            let rt = runtime.clone();
            let coord_c = coord.clone();
            move |mode| {
                let snap = {
                    let mut cfg = rt.theme_state.borrow_mut();
                    cfg.mode = mode;
                    cfg.recompute();
                    cfg.clone()
                };
                coord_c.notify_theme_changed(&snap);
                rt.persist_and_broadcast_theme(&snap);
            }
        },
    );
    mode_row.append(&mode_lbl);
    mode_row.append(&mode_seg.container);

    // 2. Structural Geometry Archetypes (3 cards)
    let arch_hdr = build_group_label(tr(loc, "几何原型", "Geometry Archetype"));
    let arch_grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    type ArchButtonRef = (CornerProfile, glib::WeakRef<gtk4::Button>);
    let arch_buttons: Rc<RefCell<Vec<ArchButtonRef>>> = Rc::new(RefCell::new(Vec::new()));
    let active_arch = active_cfg.resolved.corner_profile;
    for (idx, profile) in [
        CornerProfile::ArchitecturalCrisp,
        CornerProfile::SoftTactile,
        CornerProfile::TechnicalChamfer,
    ]
    .into_iter()
    .enumerate()
    {
        let (title_txt, _desc_txt, badge_txt) = archetype_labels(profile, loc);
        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
        let t = gtk4::Label::new(Some(title_txt));
        t.add_css_class("nd-row-title");
        t.set_halign(gtk4::Align::Start);
        let b = gtk4::Label::new(Some(badge_txt));
        b.add_css_class("nd-caption");
        b.set_halign(gtk4::Align::Start);
        configure_ellipsize(&b, 22);
        col.append(&t);
        col.append(&b);

        let btn = gtk4::Button::builder().child(&col).build();
        btn.add_css_class("nd-tile");
        if profile == active_arch {
            btn.add_css_class("selected");
        }
        btn.set_hexpand(true);
        btn.update_property(&[gtk4::accessible::Property::Label(title_txt)]);
        set_pointer(&btn);
        arch_buttons.borrow_mut().push((profile, btn.downgrade()));
        arch_grid.attach(&btn, idx as i32, 0, 1, 1);
    }

    for (profile, btn_w) in arch_buttons.borrow().iter().cloned() {
        let Some(btn) = btn_w.upgrade() else {
            continue;
        };
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let btns = Rc::clone(&arch_buttons);
        btn.connect_clicked(move |_| {
            let snap = {
                let mut cfg = rt.theme_state.borrow_mut();
                cfg.corner_override = Some(profile);
                cfg.recompute();
                cfg.clone()
            };
            for (p, bw) in btns.borrow().iter() {
                if let Some(b) = bw.upgrade() {
                    if *p == profile {
                        b.add_css_class("selected");
                    } else {
                        b.remove_css_class("selected");
                    }
                }
            }
            coord_c.notify_theme_changed(&snap);
            rt.persist_and_broadcast_theme(&snap);
        });
    }

    // 3. Curated Signature Presets (6 cards in 3×2 grid)
    let preset_hdr = build_group_label(tr(loc, "精选配色预设", "Curated Color Presets"));
    let preset_grid = gtk4::Grid::builder()
        .column_spacing(8)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    type PresetButtonRef = (&'static str, glib::WeakRef<gtk4::Button>);
    let preset_buttons: Rc<RefCell<Vec<PresetButtonRef>>> = Rc::new(RefCell::new(Vec::new()));
    let active_preset_id = active_cfg.preset_id;

    for (idx, preset_id) in CURATED_OOBE_PRESETS.into_iter().enumerate() {
        let Some(preset) = find_preset(preset_id) else {
            continue;
        };
        let label_txt = match loc {
            UiLocale::ZhCn => preset.label_zh,
            UiLocale::EnUs => preset.label_en,
        };
        let swatch_hex = if active_cfg.mode.is_dark() {
            preset.dark.accent.to_hex()
        } else {
            preset.light.accent.to_hex()
        };

        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let dot = gtk4::DrawingArea::new();
        dot.set_content_width(14);
        dot.set_content_height(14);
        dot.set_valign(gtk4::Align::Center);
        let hex_rgb = swatch_hex;
        dot.set_draw_func(move |_, cr, w, h| {
            let (r, g, b) = parse_hex_rgb(&hex_rgb);
            cr.set_source_rgb(r, g, b);
            let rad = (w.min(h) as f64) * 0.5;
            cr.arc(w as f64 * 0.5, h as f64 * 0.5, rad, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
        });

        let lbl = gtk4::Label::new(Some(label_txt));
        lbl.add_css_class("nd-row-title");
        lbl.set_halign(gtk4::Align::Start);
        configure_ellipsize(&lbl, 20);
        row.append(&dot);
        row.append(&lbl);

        let btn = gtk4::Button::builder().child(&row).build();
        btn.add_css_class("nd-tile");
        if preset_id == active_preset_id {
            btn.add_css_class("selected");
        }
        btn.set_hexpand(true);
        btn.update_property(&[gtk4::accessible::Property::Label(label_txt)]);
        set_pointer(&btn);
        preset_buttons.borrow_mut().push((preset_id, btn.downgrade()));
        preset_grid.attach(&btn, (idx % 3) as i32, (idx / 3) as i32, 1, 1);
    }

    for (preset_id, btn_w) in preset_buttons.borrow().iter().cloned() {
        let Some(btn) = btn_w.upgrade() else {
            continue;
        };
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let btns = Rc::clone(&preset_buttons);
        btn.connect_clicked(move |_| {
            let snap = {
                let mut cfg = rt.theme_state.borrow_mut();
                cfg.preset_id = preset_id.to_string();
                cfg.dynamic_palette_active = false;
                cfg.recompute();
                cfg.clone()
            };
            for (pid, bw) in btns.borrow().iter() {
                if let Some(b) = bw.upgrade() {
                    if *pid == preset_id {
                        b.add_css_class("selected");
                    } else {
                        b.remove_css_class("selected");
                    }
                }
            }
            coord_c.notify_theme_changed(&snap);
            rt.persist_and_broadcast_theme(&snap);
        });
    }

    page.append(&heading);
    page.append(&desc);
    page.append(&mode_row);
    page.append(&arch_hdr);
    page.append(&arch_grid);
    page.append(&preset_hdr);
    page.append(&preset_grid);
    page
}

pub(super) fn parse_hex_rgb(hex: &str) -> (f64, f64, f64) {
    const FALLBACK: (f64, f64, f64) = (0.22, 0.77, 0.73);
    let raw = hex.trim();
    let clean = raw.strip_prefix('#').unwrap_or(raw);
    // Guard ASCII hex digits before fixed byte-offset slicing (`0..2`, `2..4`, `4..6`) so
    // multi-byte UTF-8, repeated `#`, whitespace, signs (`+`/`-`), and partial-invalid inputs
    // fall back uniformly without panicking on char boundaries or partially parsing channels.
    if clean.len() != 6 || !clean.bytes().all(|b| b.is_ascii_hexdigit()) {
        return FALLBACK;
    }
    let (Ok(r), Ok(g), Ok(b)) = (
        u8::from_str_radix(&clean[0..2], 16),
        u8::from_str_radix(&clean[2..4], 16),
        u8::from_str_radix(&clean[4..6], 16),
    ) else {
        return FALLBACK;
    };
    (f64::from(r) / 255.0, f64::from(g) / 255.0, f64::from(b) / 255.0)
}
