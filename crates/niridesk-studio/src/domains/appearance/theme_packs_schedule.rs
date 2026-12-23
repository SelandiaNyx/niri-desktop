//! Domain 1 Sub-tab 1 (`"themes"`) — Portable Theme Pack Import/Export & Zero-Network Local
//! Day/Night Polarity Scheduler card.
//!
//! ## What This Module Owns
//! - Portable `.ndtheme` export (quick-save to `$XDG_DATA_HOME/niridesk/theme-packs/` and
//!   GTK 4.12 `FileDialog::save`) and strictly validated import (`FileDialog::open`, symlink-safe,
//!   auto-snapshot backup before applying).
//! - Zero-network local day/night polarity scheduler UI supporting:
//!   - Off (`关闭`)
//!   - Fixed Clock (`定时切换`, supporting midnight wrap-around)
//!   - Solar Latitude (`太阳高度角`, NOAA declination/equation-of-time approximation with safe
//!     polar-day/polar-night display and zero network calls)
//! - Live next-transition preview and 1-click "Apply Polarity Now" action.
//!
//! ## What This Module Does NOT Own
//! - Curated 18 static presets (`themes_presets.rs`), dynamic color remix (`dynamic_remix.rs`),
//!   or background timers (zero resident daemon cost).
//!
//! ## Copy Purity & Fault Isolation
//! - All `zh_CN` and `en_US` UI copy strictly passes `validate_single_language_copy`.
//! - Corrupt or missing schedule files safely degrade to `DayNightSchedule::Off`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::{
    ColorMode, DayNightSchedule, PolarState, THEME_PACK_SCHEMA_VERSION, ThemePack,
    current_local_minute_and_doy, default_schedule_path, default_theme_packs_dir,
    evaluate_schedule, export_theme_pack, format_hhmm, import_theme_pack, load_day_night_schedule,
    save_day_night_schedule, snapshot_before_apply, theme_pack_slug, tr,
};
use niridesk_ipc::UiLocale;

use super::AppearanceSyncHooks;
use crate::domains::{
    DomainCoordinator, build_list, build_list_row, build_section_card, build_segmented,
    make_pill_button,
};
use crate::runtime::{ActiveThemeConfig, StudioRuntime};

fn pack_from_active_cfg(cfg: &ActiveThemeConfig) -> ThemePack {
    ThemePack {
        schema_version: THEME_PACK_SCHEMA_VERSION.to_string(),
        name: cfg.resolved.label(UiLocale::EnUs).to_string(),
        author: "Local".to_string(),
        mode: cfg.mode,
        dynamic_variant: cfg.dynamic_variant,
        seed_hex: cfg.effective_seed_rgb().to_hex(),
        optical_frost_ring: cfg.effective_optical_frost_ring(),
        corner_profile: cfg.resolved.corner_profile,
        glass_opacity: cfg
            .opacity_override
            .unwrap_or(cfg.resolved.elevation.rail_opacity)
            .clamp(0.65, 1.0),
        font_scale: cfg.font_scale.clamp(0.85, 1.35),
        hue_nudge_deg: cfg
            .hue_nudge_deg
            .filter(|v| v.is_finite())
            .map(f64::from),
        chroma_scale: cfg
            .chroma_scale
            .filter(|v| v.is_finite())
            .map(f64::from),
    }
}

fn format_schedule_preview(schedule: &DayNightSchedule, loc: UiLocale) -> String {
    let (now_min, doy) = current_local_minute_and_doy();
    let ev = evaluate_schedule(schedule, now_min, doy);
    match schedule {
        DayNightSchedule::Off => tr(loc, "当前未启用自动切换", "Automatic switching is off").to_string(),
        _ => match ev.polar_state {
            PolarState::PolarDay => tr(
                loc,
                "极昼区间：建议保持浅色模式",
                "Polar day: Light polarity active",
            )
            .to_string(),
            PolarState::PolarNight => tr(
                loc,
                "极夜区间：建议保持深色模式",
                "Polar night: Dark polarity active",
            )
            .to_string(),
            PolarState::Normal => {
                let target_txt = match ev.target_mode {
                    Some(ColorMode::Light) => tr(loc, "浅色", "Light"),
                    Some(ColorMode::Dark) => tr(loc, "深色", "Dark"),
                    None => tr(loc, "未定", "Unset"),
                };
                if let (Some(next_min), Some(next_mode), Some(delta)) = (
                    ev.next_transition_min,
                    ev.next_transition_mode,
                    ev.minutes_until_transition,
                ) {
                    let next_txt = match next_mode {
                        ColorMode::Light => tr(loc, "浅色", "Light"),
                        ColorMode::Dark => tr(loc, "深色", "Dark"),
                    };
                    let hhmm = format_hhmm(next_min);
                    let hrs = delta / 60;
                    let mins = delta % 60;
                    match loc {
                        UiLocale::ZhCn => {
                            format!("当前建议：{target_txt} · 下次 {hhmm} 切换为{next_txt}（{hrs} 小时 {mins} 分钟后）")
                        }
                        UiLocale::EnUs => {
                            format!("Now: {target_txt} · Next {next_txt} at {hhmm} (in {hrs}h {mins}m)")
                        }
                    }
                } else {
                    target_txt.to_string()
                }
            }
        },
    }
}

fn toast_msg(coord: &DomainCoordinator, msg: String, timeout: u32) {
    let toast = libadwaita::Toast::builder()
        .title(&msg)
        .timeout(timeout)
        .build();
    coord.present_toast(toast);
}

/// Build the compact Portable Theme Packs & Local Day/Night Polarity Scheduler card.
pub(super) fn build_theme_packs_and_schedule_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "便携主题包与昼夜自动极性", "Theme Packs & Day/Night Schedule"),
        Some(tr(
            loc,
            "支持安全校验的主题包导出导入，以及零联网纯本地时钟或太阳高度角深浅切换估算。",
            "Safely export/import portable .ndtheme packs and schedule Dark/Light polarity locally with zero network calls.",
        )),
    );

    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let quick_save_btn = make_pill_button(tr(loc, "快速保存主题包", "Quick Save"), false);
    let export_btn = make_pill_button(tr(loc, "导出主题包", "Export .ndtheme"), false);
    let import_btn = make_pill_button(tr(loc, "导入主题包", "Import .ndtheme"), false);
    if ro {
        for b in [&quick_save_btn, &export_btn, &import_btn] {
            b.set_sensitive(false);
            b.set_tooltip_text(Some(ro_tip));
        }
    }
    actions.append(&quick_save_btn);
    actions.append(&export_btn);
    actions.append(&import_btn);

    // Inline feedback row for theme pack path / hint
    let pack_hint = gtk4::Label::new(Some(tr(
        loc,
        "导入前自动保存当前外观快照，并严格拒绝符号链接、超大文件与非法色值。",
        "Imports save a rollback snapshot first and strictly reject symlinks, oversized files, and invalid colors.",
    )));
    pack_hint.add_css_class("nd-caption");
    pack_hint.set_halign(gtk4::Align::Start);
    pack_hint.set_wrap(true);
    body.append(&pack_hint);

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum SchedMode {
        Off,
        Fixed,
        Solar,
    }

    let sched_path = default_schedule_path();
    let initial_sched = sched_path
        .as_deref()
        .map(load_day_night_schedule)
        .unwrap_or(DayNightSchedule::Off);
    let init_mode = match initial_sched {
        DayNightSchedule::Off => SchedMode::Off,
        DayNightSchedule::FixedClock { .. } => SchedMode::Fixed,
        DayNightSchedule::SolarLatitude { .. } => SchedMode::Solar,
    };
    let current_sched: Rc<RefCell<DayNightSchedule>> = Rc::new(RefCell::new(initial_sched));
    let updating = Rc::new(Cell::new(false));

    // Fixed Clock controls row
    let (init_day_h, init_day_m, init_night_h, init_night_m) = match initial_sched {
        DayNightSchedule::FixedClock {
            day_start_min,
            night_start_min,
        } => (
            f64::from(day_start_min / 60),
            f64::from(day_start_min % 60),
            f64::from(night_start_min / 60),
            f64::from(night_start_min % 60),
        ),
        _ => (7.0, 0.0, 19.0, 0.0),
    };
    let fixed_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    fixed_row.add_css_class("nd-row");
    let day_lbl = gtk4::Label::new(Some(tr(loc, "浅色开始", "Day Start")));
    day_lbl.add_css_class("nd-caption");
    let day_h_spin = gtk4::SpinButton::with_range(0.0, 23.0, 1.0);
    day_h_spin.set_value(init_day_h);
    let day_sep = gtk4::Label::new(Some(":"));
    let day_m_spin = gtk4::SpinButton::with_range(0.0, 59.0, 5.0);
    day_m_spin.set_value(init_day_m);

    let night_lbl = gtk4::Label::new(Some(tr(loc, "深色开始", "Night Start")));
    night_lbl.add_css_class("nd-caption");
    night_lbl.set_margin_start(12);
    let night_h_spin = gtk4::SpinButton::with_range(0.0, 23.0, 1.0);
    night_h_spin.set_value(init_night_h);
    let night_sep = gtk4::Label::new(Some(":"));
    let night_m_spin = gtk4::SpinButton::with_range(0.0, 59.0, 5.0);
    night_m_spin.set_value(init_night_m);

    fixed_row.append(&day_lbl);
    fixed_row.append(&day_h_spin);
    fixed_row.append(&day_sep);
    fixed_row.append(&day_m_spin);
    fixed_row.append(&night_lbl);
    fixed_row.append(&night_h_spin);
    fixed_row.append(&night_sep);
    fixed_row.append(&night_m_spin);
    fixed_row.set_visible(matches!(initial_sched, DayNightSchedule::FixedClock { .. }));

    // Solar Latitude controls row
    let init_lat = match initial_sched {
        DayNightSchedule::SolarLatitude { latitude_deg } => latitude_deg,
        _ => 35.0,
    };
    let solar_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    solar_row.add_css_class("nd-row");
    let lat_lbl = gtk4::Label::new(Some(tr(loc, "本地纬度（度）", "Latitude (deg)")));
    lat_lbl.add_css_class("nd-caption");
    let lat_spin = gtk4::SpinButton::with_range(-89.0, 89.0, 0.5);
    lat_spin.set_digits(1);
    lat_spin.set_value(init_lat);
    let solar_note = gtk4::Label::new(Some(tr(
        loc,
        "纯本地天文公式估算日出日落，无网络请求。",
        "Pure local sunrise/sunset math with zero network or GPS calls.",
    )));
    solar_note.add_css_class("nd-caption");
    solar_note.set_hexpand(true);
    solar_note.set_halign(gtk4::Align::Start);
    solar_row.append(&lat_lbl);
    solar_row.append(&lat_spin);
    solar_row.append(&solar_note);
    solar_row.set_visible(matches!(initial_sched, DayNightSchedule::SolarLatitude { .. }));

    // Live transition preview row (always last visible row in `.nd-list` so hairlines stay clean)
    let preview_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    preview_row.add_css_class("nd-row");
    preview_row.add_css_class("compact");
    let preview_lbl = gtk4::Label::new(Some(&format_schedule_preview(&initial_sched, loc)));
    preview_lbl.add_css_class("nd-caption");
    preview_lbl.add_css_class("nd-tabular");
    preview_lbl.set_halign(gtk4::Align::Start);
    preview_lbl.set_hexpand(true);
    preview_row.append(&preview_lbl);

    // Helper closure to commit schedule changes & persist atomically
    let commit_schedule = {
        let sched_ref = Rc::clone(&current_sched);
        let preview_w = preview_lbl.clone();
        let fixed_w = fixed_row.clone();
        let solar_w = solar_row.clone();
        let path_c = sched_path;
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        Rc::new(move |next: DayNightSchedule| {
            if rt_c.read_only_mode {
                return;
            }
            *sched_ref.borrow_mut() = next;
            fixed_w.set_visible(matches!(next, DayNightSchedule::FixedClock { .. }));
            solar_w.set_visible(matches!(next, DayNightSchedule::SolarLatitude { .. }));
            preview_w.set_text(&format_schedule_preview(&next, loc));
            if let Some(p) = path_c.clone() {
                let coord_err = coord_c.clone();
                coord_c.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::task::spawn_blocking(move || save_day_night_schedule(&p, &next))
                            .await
                            .map_err(|e| e.to_string())?
                            .map_err(|e| e.to_string())
                    },
                    move |res| {
                        if let Err(err) = res {
                            toast_msg(
                                &coord_err,
                                format!(
                                    "{}: {err}",
                                    tr(loc, "保存昼夜计划失败", "Failed to save schedule")
                                ),
                                4,
                            );
                        }
                    },
                );
            }
        })
    };

    // Unified hairline-grouped scheduler list (no nested `.nd-subcard`)
    let sched_list = build_list();

    let mode_lr = build_list_row(
        None,
        tr(loc, "本地昼夜自动极性计划", "Local Day/Night Polarity Schedule"),
        None,
        false,
    );
    let mode_opts = [
        (
            SchedMode::Off,
            tr(loc, "关闭", "Off"),
            Some(tr(loc, "关闭自动极性切换", "Disable automatic polarity switching")),
        ),
        (
            SchedMode::Fixed,
            tr(loc, "定时切换", "Fixed Clock"),
            Some(tr(loc, "按固定时间切换深浅模式", "Switch dark/light polarity at fixed hours")),
        ),
        (
            SchedMode::Solar,
            tr(loc, "太阳高度角", "Solar"),
            Some(tr(
                loc,
                "按本地纬度与天文太阳高度角估算日出日落",
                "Estimate local sunrise and sunset from latitude (NOAA)",
            )),
        ),
    ];
    let mode_seg = {
        let c = Rc::clone(&commit_schedule);
        let dh = day_h_spin.clone();
        let dm = day_m_spin.clone();
        let nh = night_h_spin.clone();
        let nm = night_m_spin.clone();
        let ls = lat_spin.clone();
        build_segmented(&mode_opts, init_mode, move |mode| match mode {
            SchedMode::Off => c(DayNightSchedule::Off),
            SchedMode::Fixed => {
                let ds = (dh.value() as u16) * 60 + (dm.value() as u16);
                let ns = (nh.value() as u16) * 60 + (nm.value() as u16);
                let safe_ns = if ds == ns { (ns + 720) % 1440 } else { ns };
                c(DayNightSchedule::FixedClock {
                    day_start_min: ds,
                    night_start_min: safe_ns,
                });
            }
            SchedMode::Solar => c(DayNightSchedule::SolarLatitude {
                latitude_deg: ls.value(),
            }),
        })
    };
    let apply_now_btn = make_pill_button(tr(loc, "立即按计划应用", "Apply Now"), false);
    if ro {
        apply_now_btn.set_sensitive(false);
        apply_now_btn.set_tooltip_text(Some(ro_tip));
        mode_seg.container.set_sensitive(false);
        day_h_spin.set_sensitive(false);
        day_m_spin.set_sensitive(false);
        night_h_spin.set_sensitive(false);
        night_m_spin.set_sensitive(false);
        lat_spin.set_sensitive(false);
    }
    mode_lr.trailing.append(&mode_seg.container);
    mode_lr.trailing.append(&apply_now_btn);

    sched_list.append(&mode_lr.root);
    sched_list.append(&fixed_row);
    sched_list.append(&solar_row);
    sched_list.append(&preview_row);
    body.append(&sched_list);

    // Wire fixed clock spin buttons
    let on_fixed_change = {
        let c = Rc::clone(&commit_schedule);
        let guard = Rc::clone(&updating);
        let dh = day_h_spin.clone();
        let dm = day_m_spin.clone();
        let nh = night_h_spin.clone();
        let nm = night_m_spin.clone();
        let sched_ref = Rc::clone(&current_sched);
        Rc::new(move || {
            if guard.get() || !matches!(*sched_ref.borrow(), DayNightSchedule::FixedClock { .. }) {
                return;
            }
            let ds = (dh.value() as u16) * 60 + (dm.value() as u16);
            let ns = (nh.value() as u16) * 60 + (nm.value() as u16);
            if ds != ns {
                c(DayNightSchedule::FixedClock {
                    day_start_min: ds,
                    night_start_min: ns,
                });
            }
        })
    };
    for spin in [&day_h_spin, &day_m_spin, &night_h_spin, &night_m_spin] {
        let cb = Rc::clone(&on_fixed_change);
        spin.connect_value_changed(move |_| cb());
    }
    {
        let c = Rc::clone(&commit_schedule);
        let guard = Rc::clone(&updating);
        let sched_ref = Rc::clone(&current_sched);
        lat_spin.connect_value_changed(move |s| {
            if !guard.get() && matches!(*sched_ref.borrow(), DayNightSchedule::SolarLatitude { .. }) {
                c(DayNightSchedule::SolarLatitude {
                    latitude_deg: s.value(),
                });
            }
        });
    }

    // Wire Apply Polarity Now
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        let sched_ref = Rc::clone(&current_sched);
        apply_now_btn.connect_clicked(move |_| {
            let sched = *sched_ref.borrow();
            let (now_min, doy) = current_local_minute_and_doy();
            let ev = evaluate_schedule(&sched, now_min, doy);
            if let Some(target_mode) = ev.target_mode {
                let changed = {
                    let mut st = rt.theme_state.borrow_mut();
                    let diff = st.mode != target_mode;
                    st.mode = target_mode;
                    diff
                };
                if changed {
                    hooks_c.sync_theme_change(&rt, &coord_c, false);
                }
                let m_txt = match target_mode {
                    ColorMode::Light => tr(loc, "浅色", "Light"),
                    ColorMode::Dark => tr(loc, "深色", "Dark"),
                };
                toast_msg(
                    &coord_c,
                    match loc {
                        UiLocale::ZhCn => format!("已按本地计划应用{m_txt}模式"),
                        UiLocale::EnUs => format!("Applied {m_txt} polarity from local schedule"),
                    },
                    3,
                );
            } else {
                toast_msg(
                    &coord_c,
                    tr(loc, "请先选择定时或太阳高度角模式", "Select Fixed Clock or Solar mode first")
                        .to_string(),
                    3,
                );
            }
        });
    }

    // Wire Quick Save to default XDG theme-packs directory
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        quick_save_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                return;
            }
            let Some(dir) = default_theme_packs_dir() else {
                toast_msg(
                    &coord_c,
                    tr(loc, "无法解析用户数据目录", "Could not resolve XDG data directory")
                        .to_string(),
                    4,
                );
                return;
            };
            let cfg = rt.theme_state.borrow().clone();
            let pack = pack_from_active_cfg(&cfg);
            let filename = format!("{}.ndtheme", theme_pack_slug(&pack.name));
            let target = dir.join(&filename);
            let coord_res = coord_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || export_theme_pack(&pack, &target))
                        .await
                        .map_err(|e| e.to_string())?
                        .map_err(|e| e.to_string())
                },
                move |res| match res {
                    Ok(saved) => toast_msg(
                        &coord_res,
                        match loc {
                            UiLocale::ZhCn => format!("已保存主题包：{}", saved.display()),
                            UiLocale::EnUs => format!("Saved theme pack: {}", saved.display()),
                        },
                        4,
                    ),
                    Err(err) => toast_msg(
                        &coord_res,
                        format!("{}: {err}", tr(loc, "保存主题包失败", "Export failed")),
                        4,
                    ),
                },
            );
        });
    }

    // Wire Export dialog (`FileDialog::save` — GTK 4.10+ API compatible with GTK 4.12)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        export_btn.connect_clicked(move |btn| {
            let cfg = rt.theme_state.borrow().clone();
            let pack = pack_from_active_cfg(&cfg);
            let initial_name = format!("{}.ndtheme", theme_pack_slug(&pack.name));
            let mut builder = gtk4::FileDialog::builder()
                .title(tr(loc, "导出便携主题包", "Export .ndtheme Pack"))
                .initial_name(&initial_name)
                .modal(true);
            if let Some(dir) = default_theme_packs_dir() {
                let _ = std::fs::create_dir_all(&dir);
                builder = builder.initial_folder(&gtk4::gio::File::for_path(dir));
            }
            let dialog = builder.build();
            let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let rt_save = rt.clone();
            let coord_res = coord_c.clone();
            dialog.save(win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if rt_save.read_only_mode {
                    return;
                }
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    let pack_bg = pack.clone();
                    let coord_done = coord_res.clone();
                    coord_res.spawn_scoped(
                        &rt_save,
                        async move {
                            tokio::task::spawn_blocking(move || export_theme_pack(&pack_bg, &path))
                                .await
                                .map_err(|e| e.to_string())?
                                .map_err(|e| e.to_string())
                        },
                        move |exp_res| match exp_res {
                            Ok(saved) => toast_msg(
                                &coord_done,
                                match loc {
                                    UiLocale::ZhCn => format!("已导出主题包：{}", saved.display()),
                                    UiLocale::EnUs => format!("Exported: {}", saved.display()),
                                },
                                4,
                            ),
                            Err(err) => toast_msg(
                                &coord_done,
                                format!("{}: {err}", tr(loc, "导出失败", "Export failed")),
                                4,
                            ),
                        },
                    );
                }
            });
        });
    }

    // Wire Import dialog (`FileDialog::open` — validates, snapshots, applies)
    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let hooks_c = hooks.clone();
        import_btn.connect_clicked(move |btn| {
            let mut builder = gtk4::FileDialog::builder()
                .title(tr(loc, "导入便携主题包", "Import .ndtheme Pack"))
                .modal(true);
            if let Some(dir) = default_theme_packs_dir()
                && dir.is_dir()
            {
                builder = builder.initial_folder(&gtk4::gio::File::for_path(dir));
            }
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(loc, "便携主题包", "Theme Packs (.ndtheme)")));
            filter.add_suffix("ndtheme");
            filter.add_suffix("json");
            let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);
            builder = builder.filters(&filters);
            let dialog = builder.build();
            let win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let rt_res = rt.clone();
            let coord_res = coord_c.clone();
            let hooks_res = hooks_c.clone();
            dialog.open(
                win.as_ref(),
                gtk4::gio::Cancellable::NONE,
                move |res| {
                    if rt_res.read_only_mode {
                        return;
                    }
                    if let Ok(file) = res
                        && let Some(path) = file.path()
                    {
                        let prev_pack = pack_from_active_cfg(&rt_res.theme_state.borrow());
                        let rt_done = rt_res.clone();
                        let coord_done = coord_res.clone();
                        let hooks_done = hooks_res.clone();
                        coord_res.spawn_scoped(
                            &rt_res,
                            async move {
                                tokio::task::spawn_blocking(move || {
                                    let pack = import_theme_pack(&path)?;
                                    if let Some(dir) = default_theme_packs_dir() {
                                        let _ = snapshot_before_apply(&dir, &prev_pack);
                                    }
                                    Ok::<_, niridesk_design::ThemePackError>(pack)
                                })
                                .await
                                .map_err(|e| e.to_string())?
                                .map_err(|e| e.to_string())
                            },
                            move |imp_res| match imp_res {
                                Ok(pack) => {
                                    {
                                        let mut st = rt_done.theme_state.borrow_mut();
                                        st.mode = pack.mode;
                                        st.dynamic_variant = pack.dynamic_variant;
                                        st.wallpaper_seed = Some(pack.seed_hex.clone());
                                        st.hue_nudge_deg = pack
                                            .hue_nudge_deg
                                            .filter(|v| v.is_finite())
                                            .map(|v| {
                                                (v as f32).clamp(
                                                    niridesk_design::MIN_HUE_NUDGE_DEG as f32,
                                                    niridesk_design::MAX_HUE_NUDGE_DEG as f32,
                                                )
                                            });
                                        st.chroma_scale = pack
                                            .chroma_scale
                                            .filter(|v| v.is_finite())
                                            .map(|v| {
                                                (v as f32).clamp(
                                                    niridesk_design::MIN_CHROMA_SCALE as f32,
                                                    niridesk_design::MAX_CHROMA_SCALE as f32,
                                                )
                                            });
                                        st.dynamic_palette_active = true;
                                        st.optical_frost_ring = Some(pack.optical_frost_ring);
                                        st.corner_override = Some(pack.corner_profile);
                                        st.opacity_override = Some(pack.glass_opacity);
                                        st.font_scale = pack.font_scale;
                                    }
                                    hooks_done.sync_theme_change(&rt_done, &coord_done, false);
                                    toast_msg(
                                        &coord_done,
                                        match loc {
                                            UiLocale::ZhCn => {
                                                format!("已导入并应用：{}", pack.name)
                                            }
                                            UiLocale::EnUs => {
                                                format!("Imported & applied: {}", pack.name)
                                            }
                                        },
                                        4,
                                    );
                                }
                                Err(err) => toast_msg(
                                    &coord_done,
                                    format!(
                                        "{}: {err}",
                                        tr(loc, "主题包校验失败", "Import rejected")
                                    ),
                                    5,
                                ),
                            },
                        );
                    }
                },
            );
        });
    }

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};

    #[test]
    fn theme_packs_and_schedule_ui_copy_passes_strict_single_language_audit() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => DesignLocale::ZhCn,
                UiLocale::EnUs => DesignLocale::EnUs,
            };
            for s in [
                tr(loc, "便携主题包与昼夜自动极性", "Theme Packs & Day/Night Schedule"),
                tr(loc, "快速保存主题包", "Quick Save"),
                tr(loc, "导出主题包", "Export .ndtheme"),
                tr(loc, "导入主题包", "Import .ndtheme"),
                tr(loc, "导入前自动保存当前外观快照，并严格拒绝符号链接、超大文件与非法色值。", "Imports save a rollback snapshot first and strictly reject symlinks, oversized files, and invalid colors."),
                tr(loc, "本地昼夜自动极性计划", "Local Day/Night Polarity Schedule"),
                tr(loc, "立即按计划应用", "Apply Now"),
                tr(loc, "定时切换", "Fixed Clock"),
                tr(loc, "太阳高度角", "Solar Latitude (NOAA)"),
                tr(loc, "本地纬度（度）", "Latitude (deg)"),
                tr(loc, "纯本地天文公式估算日出日落，无网络请求。", "Pure local sunrise/sunset math with zero network or GPS calls."),
                tr(loc, "极昼区间：建议保持浅色模式", "Polar day: Light polarity active"),
                tr(loc, "极夜区间：建议保持深色模式", "Polar night: Dark polarity active"),
            ] {
                assert_eq!(
                    validate_single_language_copy(d_loc, s),
                    Ok(()),
                    "copy violation for {loc:?}: {s:?}"
                );
            }
            let preview = format_schedule_preview(
                &DayNightSchedule::FixedClock {
                    day_start_min: 420,
                    night_start_min: 1140,
                },
                loc,
            );
            assert_eq!(
                validate_single_language_copy(d_loc, &preview),
                Ok(()),
                "preview copy violation for {loc:?}: {preview:?}"
            );
        }
    }
}
