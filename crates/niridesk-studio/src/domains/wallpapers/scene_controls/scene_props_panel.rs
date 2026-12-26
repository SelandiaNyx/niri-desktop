//! Dynamic `project.json` interactive property editor (`bool`, `slider`, `combo`, `color`,
//! `textinput`) loaded asynchronously off the GTK main thread.
//!
//! - **What this file owns**: Rebuilding per-scene custom property widgets whenever gallery
//!   selection changes or "Reset Scene Props" runs, with generation-token stale-result rejection.
//! - **Explicitly does NOT touch**: Global display fit (`display_fit_card.rs`) or layer/FPS/audio
//!   controls (`scene_engine_card.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ScenePropertyKind, WallpaperItem, WallpaperKind, WallpaperStateFile, parse_scene_properties,
};

use super::helpers::{
    clamp_scene_slider_value, format_scene_slider_value, parse_lwe_rgb_tuple,
    parse_lwe_rgb_tuple_strict, sanitize_scene_slider_bounds,
};
use crate::domains::wallpapers::build_fit_slider_card;
use crate::domains::{
    DomainCoordinator, configure_ellipsize, make_pill_button, set_pill_active, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(super) type ScenePropsRebuilder = Rc<dyn Fn(Option<(&WallpaperItem, &str)>, bool)>;

const WORKSHOP_LABEL_MAX_CHARS: usize = 128;
const WORKSHOP_TIP_MAX_CHARS: usize = 160;

/// Returns `true` for the canonical 17 Unicode Bidi, zero-width, and BOM format characters.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

/// Collapses whitespace before stripping C0/C1 controls and the 17 Bidi/invisible format chars,
/// bounding length to `max_chars` Unicode scalars with a trailing `'…'` (no space before `'…'`).
fn sanitize_workshop_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let (mut n, mut pending_space, mut truncated) = (0usize, false, false);
    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if n > 0 { pending_space = true; }
        } else if !is_bidi_format_char(c) && !c.is_control() {
            if n + 1 + usize::from(pending_space) > max_chars { truncated = true; break; }
            if pending_space { out.push(' '); n += 1; pending_space = false; }
            out.push(c);
            n += 1;
        }
    }
    if !truncated { return out; }
    let keep = max_chars.saturating_sub(1);
    while n > keep && out.pop().is_some() { n -= 1; }
    while out.ends_with(' ') { out.pop(); }
    out.push('…');
    out
}

fn append_hint(box_w: &gtk4::Box, text: &str) {
    let hint = gtk4::Label::new(Some(text));
    hint.add_css_class("nd-caption");
    hint.set_halign(gtk4::Align::Start);
    hint.set_wrap(true);
    hint.set_xalign(0.0);
    box_w.append(&hint);
}

pub(super) struct ScenePropsPanelCtx {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) wp_state: Rc<RefCell<WallpaperStateFile>>,
    pub(super) scene_props_box: gtk4::Box,
    pub(super) scene_props_item_badge: gtk4::Label,
    pub(super) reset_scene_props_btn: gtk4::Button,
    pub(super) persist_scene_and_sync: Rc<dyn Fn(u64)>,
    pub(super) loc: UiLocale,
}

pub(super) fn build_scene_props_rebuilder(ctx: ScenePropsPanelCtx) -> ScenePropsRebuilder {
    // Track last rendered scene key so display/fit slider drags do not recreate scene widgets.
    let rendered_scene_key: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let props_load_seq = Rc::new(Cell::new(0_u64));

    let rt_p = ctx.runtime;
    let coord_p = ctx.coord;
    let st_ref = ctx.wp_state;
    let box_weak = ctx.scene_props_box.downgrade();
    let badge_weak = ctx.scene_props_item_badge.downgrade();
    let reset_weak = ctx.reset_scene_props_btn.downgrade();
    let sync_fn = ctx.persist_scene_and_sync;
    let loc = ctx.loc;

    Rc::new(move |selected: Option<(&WallpaperItem, &str)>, force: bool| {
        let Some(box_w) = box_weak.upgrade() else {
            return;
        };
        let next_key = selected.map(|(it, _)| it.canonical_key.clone());
        if !force && *rendered_scene_key.borrow() == next_key {
            return;
        }
        *rendered_scene_key.borrow_mut() = next_key;
        let seq = props_load_seq.get().wrapping_add(1);
        props_load_seq.set(seq);

        while let Some(child) = box_w.first_child() {
            box_w.remove(&child);
        }

        let Some((item, display_title)) = selected else {
            if let Some(b) = badge_weak.upgrade() { b.set_visible(false); }
            if let Some(r) = reset_weak.upgrade() { r.set_visible(false); }
            append_hint(&box_w, tr(loc, "请在“壁纸画廊”子页面中选择一张动态场景壁纸以查看和调节属性。", "Select a dynamic scene wallpaper in the Gallery sub-tab to inspect and adjust properties."));
            return;
        };

        if !matches!(item.kind, WallpaperKind::Scene | WallpaperKind::Web) {
            if let Some(b) = badge_weak.upgrade() { b.set_visible(false); }
            if let Some(r) = reset_weak.upgrade() { r.set_visible(false); }
            append_hint(&box_w, tr(loc, "当前选中的是静态图片或视频壁纸；选中任意动态场景后，将在此显示 X-Ray、差分、眼动与滑块等专属属性。", "Selected item is a static image or video; pick any dynamic scene to adjust X-Ray, variants, eye tracking, and sliders."));
            return;
        }

        if let Some(b) = badge_weak.upgrade() {
            b.set_text(&sanitize_workshop_text(display_title, WORKSHOP_LABEL_MAX_CHARS));
            b.set_visible(true);
        }
        let proj_dir = item
            .project_dir
            .as_deref()
            .unwrap_or(item.media_path.as_path())
            .to_path_buf();
        let canonical_key = item.canonical_key.clone();
        let seq_chk = Rc::clone(&props_load_seq);
        let box_cb = box_weak.clone();
        let reset_cb = reset_weak.clone();
        let st_ref = Rc::clone(&st_ref);
        let sync_fn = Rc::clone(&sync_fn);

        // Parse `project.json` off the GTK main thread; discard stale results via `seq_chk`.
        coord_p.spawn_scoped(
            &rt_p,
            async move {
                tokio::task::spawn_blocking(move || parse_scene_properties(&proj_dir))
                    .await
                    .unwrap_or_default()
            },
            move |defs| {
                let Some(box_w) = box_cb.upgrade() else {
                    return;
                };
                if seq_chk.get() != seq {
                    return;
                }
                while let Some(child) = box_w.first_child() {
                    box_w.remove(&child);
                }
                if defs.is_empty() {
                    if let Some(r) = reset_cb.upgrade() { r.set_visible(false); }
                    append_hint(&box_w, tr(loc, "此动态场景未声明额外自定义属性（仍支持上方的底部交互层、鼠标、视差与粒子开关）。", "This scene declares no extra custom properties (layer, mouse, parallax, and particle toggles above still apply)."));
                    return;
                }

                if let Some(r) = reset_cb.upgrade() { r.set_visible(true); }
                let grid = gtk4::Grid::builder()
                    .column_spacing(10)
                    .row_spacing(8)
                    .column_homogeneous(true)
                    .hexpand(true)
                    .build();
                let mut row_idx: i32 = 0;
                let mut col_idx: i32 = 0;

                for def in defs {
                    let saved_val = st_ref.borrow().scene_property_value(&canonical_key, &def.key);
                    let is_scheme = def.key == "schemecolor";
                    let label_text: String = if is_scheme {
                        tr(loc, "配色方案", "Scheme Color").to_string()
                    } else {
                        sanitize_workshop_text(&def.label, WORKSHOP_LABEL_MAX_CHARS)
                    };

                    let (widget, span_full) = match def.kind {
                        ScenePropertyKind::Bool { default } => {
                            let active = saved_val.as_deref().map_or(default, |s| {
                                matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
                            });
                            let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                            card.add_css_class("nd-inset");
                            card.set_hexpand(true);
                            let lbl = gtk4::Label::new(Some(&label_text));
                            lbl.add_css_class("nd-row-title");
                            if !is_scheme {
                                lbl.add_css_class("nd-user-content");
                            }
                            lbl.set_halign(gtk4::Align::Start);
                            lbl.set_hexpand(true);
                            configure_ellipsize(&lbl, 26);
                            lbl.set_tooltip_text(Some(&label_text));
                            let sw = gtk4::Switch::builder()
                                .active(active)
                                .valign(gtk4::Align::Center)
                                .build();
                            sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
                                lbl.upcast_ref(),
                            ])]);
                            set_pointer(&sw);
                            let st_c = Rc::clone(&st_ref);
                            let ck = canonical_key.clone();
                            let pk = def.key.clone();
                            let sync_c = Rc::clone(&sync_fn);
                            sw.connect_state_set(move |_, is_on| {
                                st_c.borrow_mut().set_scene_property(
                                    &ck,
                                    &pk,
                                    if is_on { "1" } else { "0" },
                                );
                                sync_c(0);
                                glib::Propagation::Proceed
                            });
                            card.append(&lbl);
                            card.append(&sw);
                            (card, false)
                        }
                        ScenePropertyKind::Slider {
                            default,
                            min,
                            max,
                            step,
                            precision,
                        } => {
                            let prec = usize::from(precision);
                            let bounds = sanitize_scene_slider_bounds(min, max, step, default, prec);
                            let raw_cur = saved_val
                                .as_deref()
                                .and_then(|s| s.trim().parse::<f64>().ok())
                                .unwrap_or(bounds.default);
                            let cur = clamp_scene_slider_value(raw_cur, bounds.min, bounds.max, bounds.default);
                            let (card, scale, val_lbl) = build_fit_slider_card(
                                &label_text,
                                bounds.min,
                                bounds.adj_max,
                                bounds.step,
                                cur,
                                format!("{cur:.prec$}"),
                            );
                            if !is_scheme
                                && let Some(top_row) = card.first_child()
                                && let Some(lbl_w) = top_row.first_child()
                            {
                                lbl_w.add_css_class("nd-user-content");
                            }
                            let val_lbl_w = val_lbl.downgrade();
                            let st_c = Rc::clone(&st_ref);
                            let ck = canonical_key.clone();
                            let pk = def.key.clone();
                            let sync_c = Rc::clone(&sync_fn);
                            scale.connect_value_changed(move |sc| {
                                let v = clamp_scene_slider_value(sc.value(), bounds.min, bounds.max, bounds.default);
                                let formatted = format_scene_slider_value(v, prec);
                                if let Some(lbl) = val_lbl_w.upgrade() {
                                    lbl.set_text(&formatted);
                                }
                                st_c.borrow_mut().set_scene_property(&ck, &pk, &formatted);
                                sync_c(180);
                            });
                            (card, false)
                        }
                        ScenePropertyKind::Combo { default, options } => {
                            let cur = saved_val.unwrap_or(default);
                            let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                            card.add_css_class("nd-inset");
                            card.set_hexpand(true);
                            let lbl = gtk4::Label::new(Some(&label_text));
                            lbl.add_css_class("nd-row-title");
                            if !is_scheme {
                                lbl.add_css_class("nd-user-content");
                            }
                            lbl.set_halign(gtk4::Align::Start);
                            card.append(&lbl);

                            let flow_opts = gtk4::FlowBox::builder()
                                .selection_mode(gtk4::SelectionMode::None)
                                .column_spacing(6)
                                .row_spacing(6)
                                .max_children_per_line(8)
                                .min_children_per_line(2)
                                .hexpand(true)
                                .build();
                            let mut strong_btns = Vec::with_capacity(options.len());
                            let mut weak_btns = Vec::with_capacity(options.len());
                            for opt in options {
                                let opt_lbl = sanitize_workshop_text(&opt.label, WORKSHOP_LABEL_MAX_CHARS);
                                let opt_tip = sanitize_workshop_text(&opt.value, WORKSHOP_TIP_MAX_CHARS);
                                let b = make_pill_button(&opt_lbl, opt.value == cur);
                                b.add_css_class("nd-user-content");
                                b.set_tooltip_text((!opt_tip.is_empty()).then_some(opt_tip.as_str()));
                                flow_opts.insert(&b, -1);
                                weak_btns.push((opt.value.clone(), b.downgrade()));
                                strong_btns.push((opt.value, b));
                            }
                            let all_btns = Rc::new(weak_btns);
                            for (target_val, btn) in strong_btns {
                                let all_b = Rc::clone(&all_btns);
                                let st_c = Rc::clone(&st_ref);
                                let ck = canonical_key.clone();
                                let pk = def.key.clone();
                                let sync_c = Rc::clone(&sync_fn);
                                btn.connect_clicked(move |_| {
                                    for (v, b_weak) in all_b.iter() {
                                        if let Some(b) = b_weak.upgrade() {
                                            set_pill_active(&b, v == &target_val);
                                        }
                                    }
                                    st_c.borrow_mut().set_scene_property(&ck, &pk, &target_val);
                                    sync_c(0);
                                });
                            }
                            card.append(&flow_opts);
                            (card, true)
                        }
                        ScenePropertyKind::Color { default } => {
                            let cur = saved_val.unwrap_or(default);
                            let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                            card.add_css_class("nd-inset");
                            card.set_hexpand(true);

                            let rgb_state = Rc::new(Cell::new(parse_lwe_rgb_tuple(&cur)));
                            let swatch = gtk4::DrawingArea::new();
                            swatch.set_content_width(18);
                            swatch.set_content_height(18);
                            swatch.set_valign(gtk4::Align::Center);
                            let rgb_draw = Rc::clone(&rgb_state);
                            swatch.set_draw_func(move |_, cr, w, h| {
                                let (r, g, b) = rgb_draw.get();
                                cr.set_source_rgb(r, g, b);
                                cr.rectangle(0.0, 0.0, f64::from(w), f64::from(h));
                                let _ = cr.fill();
                            });

                            let lbl = gtk4::Label::new(Some(&label_text));
                            lbl.add_css_class("nd-caption");
                            if !is_scheme {
                                lbl.add_css_class("nd-user-content");
                            }
                            lbl.set_halign(gtk4::Align::Start);
                            configure_ellipsize(&lbl, 18);

                            let entry = gtk4::Entry::builder()
                                .text(&cur)
                                .hexpand(true)
                                .max_width_chars(22)
                                .placeholder_text(tr(
                                    loc,
                                    "0.22 0.77 0.73 或十六进制色值",
                                    "0.22 0.77 0.73 or hex",
                                ))
                                .build();
                            entry.add_css_class("nd-user-content");
                            entry.add_css_class("nd-tabular");
                            entry.set_tooltip_text(Some(tr(
                                loc,
                                "支持 0~1 三元组、0~255 三元组或十六进制色值",
                                "Accepts 0..1 RGB, 0..255 RGB, or hex color",
                            )));

                            let apply_btn = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
                            apply_btn.add_css_class("nd-pill-btn");
                            set_pointer(&apply_btn);

                            {
                                let sw_live = swatch.downgrade();
                                let rgb_live = Rc::clone(&rgb_state);
                                let apply_live = apply_btn.downgrade();
                                entry.connect_changed(move |e| {
                                    if let Some(parsed) = parse_lwe_rgb_tuple_strict(&e.text()) {
                                        e.remove_css_class("error");
                                        if let Some(b) = apply_live.upgrade() { b.set_sensitive(true); }
                                        rgb_live.set(parsed);
                                        if let Some(sw) = sw_live.upgrade() { sw.queue_draw(); }
                                    } else {
                                        e.add_css_class("error");
                                        if let Some(b) = apply_live.upgrade() { b.set_sensitive(false); }
                                    }
                                });
                            }
                            let commit_color = {
                                let entry_w = entry.downgrade();
                                let sw_w = swatch.downgrade();
                                let rgb_c = Rc::clone(&rgb_state);
                                let st_c = Rc::clone(&st_ref);
                                let ck = canonical_key.clone();
                                let pk = def.key.clone();
                                let sync_c = Rc::clone(&sync_fn);
                                Rc::new(move || {
                                    let Some(entry_c) = entry_w.upgrade() else { return; };
                                    let Some((r, g, b)) = parse_lwe_rgb_tuple_strict(&entry_c.text()) else {
                                        entry_c.add_css_class("error");
                                        return;
                                    };
                                    entry_c.remove_css_class("error");
                                    let norm = format!("{r:.4} {g:.4} {b:.4}");
                                    rgb_c.set((r, g, b));
                                    entry_c.set_text(&norm);
                                    if let Some(sw_c) = sw_w.upgrade() { sw_c.queue_draw(); }
                                    st_c.borrow_mut().set_scene_property(&ck, &pk, &norm);
                                    sync_c(0);
                                })
                            };
                            let c = Rc::clone(&commit_color);
                            apply_btn.connect_clicked(move |_| c());
                            let c = Rc::clone(&commit_color);
                            let apply_act = apply_btn.downgrade();
                            entry.connect_activate(move |_| {
                                if apply_act.upgrade().is_some_and(|b| b.is_sensitive()) { c(); }
                            });

                            card.append(&swatch);
                            card.append(&lbl);
                            card.append(&entry);
                            card.append(&apply_btn);
                            (card, false)
                        }
                        ScenePropertyKind::Text { default } => {
                            let cur = saved_val.unwrap_or(default);
                            let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                            card.add_css_class("nd-inset");
                            card.set_hexpand(true);
                            let lbl = gtk4::Label::new(Some(&label_text));
                            lbl.add_css_class("nd-caption");
                            lbl.add_css_class("nd-user-content");
                            configure_ellipsize(&lbl, 18);
                            let entry = gtk4::Entry::builder().text(&cur).hexpand(true).build();
                            entry.add_css_class("nd-user-content");
                            let apply_btn = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
                            apply_btn.add_css_class("nd-pill-btn");
                            set_pointer(&apply_btn);
                            let commit_txt = {
                                let entry_w = entry.downgrade();
                                let st_c = Rc::clone(&st_ref);
                                let ck = canonical_key.clone();
                                let pk = def.key.clone();
                                let sync_c = Rc::clone(&sync_fn);
                                Rc::new(move || {
                                    let Some(entry_c) = entry_w.upgrade() else { return; };
                                    let txt = entry_c.text().to_string();
                                    st_c.borrow_mut().set_scene_property(&ck, &pk, &txt);
                                    sync_c(0);
                                })
                            };
                            let c = Rc::clone(&commit_txt);
                            apply_btn.connect_clicked(move |_| c());
                            let c = Rc::clone(&commit_txt);
                            entry.connect_activate(move |_| c());
                            card.append(&lbl);
                            card.append(&entry);
                            card.append(&apply_btn);
                            (card, true)
                        }
                    };

                    if span_full {
                        if col_idx > 0 { row_idx += 1; col_idx = 0; }
                        grid.attach(&widget, 0, row_idx, 2, 1);
                        row_idx += 1;
                    } else {
                        grid.attach(&widget, col_idx, row_idx, 1, 1);
                        col_idx += 1;
                        if col_idx >= 2 { col_idx = 0; row_idx += 1; }
                    }
                }
                box_w.append(&grid);
            },
        );
    })
}
