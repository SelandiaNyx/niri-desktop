//! Card `"perf-mangohud"`: 4-preset MangoHud gaming HUD switcher, 4-corner placement
//! pills, and atomic `MangoHud.conf` persistence.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{MangoHudPosition, MangoHudPreset, apply_mangohud_preset};

use crate::domains::{
    BadgeKind, DomainCoordinator, append_tile_to_grid, build_disclosure, build_list,
    build_list_row, build_section_card, build_segmented, build_tile_grid, configure_ellipsize, set_badge_state,
    set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Build Card `"perf-mangohud"` for Sub-Tab 3 (`"gaming"`).
pub fn build_mangohud_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (mh_card, mh_actions, mh_body) = build_section_card(
        tr(loc, "MangoHud 游戏性能浮层预设", "MangoHud Gaming Overlay Presets"),
        Some(tr(
            loc,
            "一键切换游戏内性能监控信息密度并原子写入 MangoHud.conf，保留自定义限帧与快捷键；运行中游戏按 Shift+F4 热重载、Shift+F12 开关显隐。",
            "Switch in-game overlay density and atomically save MangoHud.conf while preserving custom FPS limits and hotkeys (Shift+F4 reloads, Shift+F12 toggles).",
        )),
    );

    let mh_install_badge = gtk4::Label::new(None);
    if initial.mangohud.installed {
        set_badge_state(
            &mh_install_badge,
            BadgeKind::Ok,
            tr(loc, "MangoHud 已就绪", "MangoHud Ready"),
        );
    } else {
        set_badge_state(
            &mh_install_badge,
            BadgeKind::Warn,
            tr(loc, "未安装 MangoHud", "MangoHud Missing"),
        );
        mh_install_badge.set_tooltip_text(Some(tr(
            loc,
            "可前往「软件包与安全 → 仓库搜索」安装 mangohud",
            "Install mangohud from Packages & Security → Repo Search",
        )));
    }

    let mh_status_badge = gtk4::Label::new(None);
    set_badge_state(
        &mh_status_badge,
        BadgeKind::Neutral,
        tr(loc, "配置文件", "Config"),
    );
    mh_status_badge.set_tooltip_text(Some("MangoHud.conf"));
    mh_actions.append(&mh_install_badge);
    mh_actions.append(&mh_status_badge);

    let active_mh_preset = Rc::new(Cell::new(initial.mangohud.active_preset));
    let active_mh_pos = Rc::new(Cell::new(initial.mangohud.position));
    let preferred_pci_bdf: Option<String> = initial
        .mangohud
        .pci_dev
        .clone()
        .or_else(|| {
            initial
                .telemetry
                .as_ref()
                .and_then(|t| t.primary_gpu())
                .map(|g| g.info.pci_bdf.clone())
        });

    let mh_grid = build_tile_grid(4);

    type PresetButtonRef = (MangoHudPreset, glib::WeakRef<gtk4::Button>);
    let mh_buttons: Rc<RefCell<Vec<PresetButtonRef>>> = Rc::new(RefCell::new(Vec::new()));

    for preset in MangoHudPreset::ALL {
        let (title, tag, desc) = mangohud_preset_copy(preset, loc);
        let btn = gtk4::Button::new();
        btn.add_css_class("nd-tile");
        if preset == initial.mangohud.active_preset {
            btn.add_css_class("selected");
        }
        set_pointer(&btn);

        let top = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        top.set_valign(gtk4::Align::Center);
        let t_lbl = gtk4::Label::new(Some(title));
        t_lbl.add_css_class("nd-row-title");
        t_lbl.set_halign(gtk4::Align::Start);
        t_lbl.set_hexpand(true);
        configure_ellipsize(&t_lbl, 16);

        let tag_lbl = gtk4::Label::new(Some(tag));
        tag_lbl.add_css_class("nd-badge");
        tag_lbl.add_css_class("nd-badge-accent");
        tag_lbl.set_valign(gtk4::Align::Center);
        top.append(&t_lbl);
        top.append(&tag_lbl);

        btn.set_child(Some(&top));

        let full_tip = format!("{title} · {tag}\n{desc}");
        if runtime.read_only_mode {
            btn.set_sensitive(false);
            btn.set_tooltip_text(Some(&match loc {
                UiLocale::ZhCn => format!("只读预览模式\n{full_tip}"),
                UiLocale::EnUs => format!("Read-only preview\n{full_tip}"),
            }));
        } else {
            btn.set_tooltip_text(Some(&full_tip));
        }

        append_tile_to_grid(&mh_grid, &btn, 155);
        mh_buttons.borrow_mut().push((preset, btn.downgrade()));
    }
    mh_body.append(&mh_grid);

    let mh_details_list = build_list();
    let mh_pos_row = build_list_row(
        None,
        tr(loc, "浮层角落位置", "HUD Corner"),
        None,
        false,
    );

    let pos_opts: Vec<(MangoHudPosition, &str, Option<&str>)> = MangoHudPosition::ALL
        .iter()
        .map(|&pos| {
            let lbl = mangohud_position_label(pos, loc);
            (pos, lbl, Some(lbl))
        })
        .collect();
    type MangoHudSaveSlot = Rc<
        RefCell<Option<Rc<dyn Fn(MangoHudPreset, MangoHudPosition, MangoHudPreset, MangoHudPosition)>>>,
    >;
    let mh_pos_seg_slot: Rc<RefCell<Option<crate::domains::SegmentedControl<MangoHudPosition>>>> =
        Rc::new(RefCell::new(None));
    let mh_save_slot: MangoHudSaveSlot = Rc::new(RefCell::new(None));
    let mh_pos_seg = {
        let cur_preset = Rc::clone(&active_mh_preset);
        let cur_pos = Rc::clone(&active_mh_pos);
        let save_slot = Rc::clone(&mh_save_slot);
        let read_only = runtime.read_only_mode;
        build_segmented(&pos_opts, initial.mangohud.position, move |target_pos| {
            if read_only {
                return;
            }
            let preset_now = cur_preset.get();
            let prev_pos = cur_pos.get();
            if prev_pos == target_pos {
                return;
            }
            cur_pos.set(target_pos);
            if let Some(ref save_mh) = *save_slot.borrow() {
                save_mh(preset_now, target_pos, preset_now, prev_pos);
            }
        })
    };
    if runtime.read_only_mode {
        mh_pos_seg.set_sensitive(false);
    }
    *mh_pos_seg_slot.borrow_mut() = Some(mh_pos_seg.clone());
    mh_pos_row.trailing.append(&mh_pos_seg.container);
    mh_details_list.append(&mh_pos_row.root);

    let pci_caption_txt = preferred_pci_bdf
        .as_deref()
        .map(|bdf| format!("pci_dev={bdf}"))
        .unwrap_or_default();
    let mh_pci_row = build_list_row(
        None,
        tr(loc, "目标显卡 PCIe 总线", "Target GPU PCIe Bus"),
        None,
        false,
    );
    let mh_pci_lbl = gtk4::Label::new(Some(&pci_caption_txt));
    mh_pci_lbl.add_css_class("nd-caption");
    mh_pci_lbl.add_css_class("nd-tabular");
    mh_pci_lbl.add_css_class("nd-user-content");
    mh_pci_row.trailing.append(&mh_pci_lbl);
    mh_pci_row.root.set_visible(!pci_caption_txt.is_empty());
    mh_details_list.append(&mh_pci_row.root);

    let mh_details_disc = build_disclosure(
        tr(loc, "MangoHud 位置与显卡细项", "MangoHud Placement & PCIe Details"),
        None,
        false,
        &mh_details_list,
    );
    mh_body.append(&mh_details_disc);

    let mh_req_seq = Rc::new(Cell::new(0_u64));
    let persist_mangohud: Rc<dyn Fn(MangoHudPreset, MangoHudPosition, MangoHudPreset, MangoHudPosition)> = {
        let rt = runtime.clone();
        let badge_w = mh_status_badge.downgrade();
        let pci_lbl_w = mh_pci_lbl.downgrade();
        let pci_row_w = mh_pci_row.root.downgrade();
        let coord_c = coord.clone();
        let pref_pci = preferred_pci_bdf;
        let seq_r = Rc::clone(&mh_req_seq);
        let cur_preset_r = Rc::clone(&active_mh_preset);
        let cur_pos_r = Rc::clone(&active_mh_pos);
        let all_mh_r = Rc::clone(&mh_buttons);
        let pos_seg_r = Rc::clone(&mh_pos_seg_slot);
        Rc::new(move |preset, pos, prev_preset, prev_pos| {
            if rt.read_only_mode {
                return;
            }
            let seq = seq_r.get().wrapping_add(1);
            seq_r.set(seq);
            let lock = Arc::clone(&rt.perf_write_lock);
            let badge_done = badge_w.clone();
            let pci_done = pci_lbl_w.clone();
            let pci_row_done = pci_row_w.clone();
            let coord_done = coord_c.clone();
            let pci_bg = pref_pci.clone();
            let seq_done = Rc::clone(&seq_r);
            let preset_done = Rc::clone(&cur_preset_r);
            let pos_done = Rc::clone(&cur_pos_r);
            let mh_btns_done = Rc::clone(&all_mh_r);
            let pos_seg_done = Rc::clone(&pos_seg_r);
            if let Some(badge) = badge_w.upgrade() {
                set_badge_state(
                    &badge,
                    BadgeKind::Neutral,
                    tr(loc, "写入中…", "Saving..."),
                );
            }
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let _guard = lock.lock().await;
                    tokio::task::spawn_blocking(move || {
                        apply_mangohud_preset(preset, pos, pci_bg.as_deref())
                            .map_err(|e| e.to_string())
                    })
                    .await
                    .map_err(|e| e.to_string())?
                },
                move |res| match res {
                    Ok(status) => {
                        let (title, _, _) = mangohud_preset_copy(status.active_preset, loc);
                        if seq_done.get() == seq
                            && let Some(b) = badge_done.upgrade()
                        {
                            set_badge_state(&b, BadgeKind::Ok, tr(loc, "已应用", "Applied"));
                            b.set_tooltip_text(Some("MangoHud.conf"));
                        }
                        if let Some(bdf) = status.pci_dev {
                            if let Some(pl) = pci_done.upgrade() {
                                pl.set_text(&format!("pci_dev={bdf}"));
                            }
                            if let Some(pr) = pci_row_done.upgrade() {
                                pr.set_visible(true);
                            }
                        }
                        let msg = match loc {
                            UiLocale::ZhCn => format!(
                                "已切换 MangoHud 预设：{title}（{}）",
                                mangohud_position_label(status.position, loc)
                            ),
                            UiLocale::EnUs => format!(
                                "Applied MangoHud preset: {title} ({})",
                                mangohud_position_label(status.position, loc)
                            ),
                        };
                        coord_done.toast(&msg);
                    }
                    Err(err) => {
                        // Roll back the optimistic selection if no newer click superseded this save.
                        if seq_done.get() == seq {
                            preset_done.set(prev_preset);
                            pos_done.set(prev_pos);
                            for (p, b_weak) in mh_btns_done.borrow().iter() {
                                if let Some(b) = b_weak.upgrade() {
                                    if *p == prev_preset {
                                        b.add_css_class("selected");
                                    } else {
                                        b.remove_css_class("selected");
                                    }
                                }
                            }
                            if let Some(seg) = pos_seg_done.borrow().as_ref() {
                                seg.set_active(prev_pos);
                            }
                            if let Some(b) = badge_done.upgrade() {
                                set_badge_state(
                                    &b,
                                    BadgeKind::Err,
                                    tr(loc, "写入失败", "Save Failed"),
                                );
                                b.set_tooltip_text(Some(&err));
                            }
                        }
                        let msg = match loc {
                            UiLocale::ZhCn => format!("保存 MangoHud 配置失败：{err}"),
                            UiLocale::EnUs => format!("Failed saving MangoHud config: {err}"),
                        };
                        coord_done.toast(&msg);
                    }
                },
            );
        })
    };
    *mh_save_slot.borrow_mut() = Some(Rc::clone(&persist_mangohud));
    {
        let seg_clear = Rc::clone(&mh_pos_seg_slot);
        let save_clear = Rc::clone(&mh_save_slot);
        let btns_clear = Rc::clone(&mh_buttons);
        mh_card.connect_destroy(move |_| {
            if let Ok(mut s) = seg_clear.try_borrow_mut() {
                s.take();
            }
            if let Ok(mut s) = save_clear.try_borrow_mut() {
                s.take();
            }
            if let Ok(mut b) = btns_clear.try_borrow_mut() {
                b.clear();
            }
        });
    }

    for (preset, btn_weak) in mh_buttons.borrow().iter() {
        let Some(btn) = btn_weak.upgrade() else {
            continue;
        };
        let target_preset = *preset;
        let all_mh = Rc::clone(&mh_buttons);
        let cur_preset = Rc::clone(&active_mh_preset);
        let cur_pos = Rc::clone(&active_mh_pos);
        let save_mh = Rc::clone(&persist_mangohud);
        let read_only = runtime.read_only_mode;

        btn.connect_clicked(move |_| {
            if read_only {
                return;
            }
            let prev_preset = cur_preset.get();
            let pos_now = cur_pos.get();
            cur_preset.set(target_preset);
            for (p, b_weak) in all_mh.borrow().iter() {
                if let Some(b) = b_weak.upgrade() {
                    if *p == target_preset {
                        b.add_css_class("selected");
                    } else {
                        b.remove_css_class("selected");
                    }
                }
            }
            save_mh(target_preset, pos_now, prev_preset, pos_now);
        });
    }

    mh_card
}


pub(crate) fn mangohud_preset_copy(
    preset: MangoHudPreset,
    locale: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match preset {
        MangoHudPreset::Minimal => (
            tr(locale, "极简", "Minimal"),
            tr(locale, "仅帧率", "FPS Only"),
            tr(
                locale,
                "仅显示实时 FPS 数值，透明无底框，完全不遮挡画面。",
                "Real-time FPS counter only with transparent outline and zero clutter.",
            ),
        ),
        MangoHudPreset::Horizontal => (
            tr(locale, "横条", "Horizontal"),
            tr(locale, "基础信息", "Basic Bar"),
            tr(
                locale,
                "顶部单行横条展示帧率、帧时间、CPU/GPU 与显存内存占用。",
                "Compact single-row bar with FPS, frametime, CPU/GPU, VRAM & RAM.",
            ),
        ),
        MangoHudPreset::Detailed => (
            tr(locale, "详细", "Detailed"),
            tr(locale, "常用监控", "Detailed"),
            tr(
                locale,
                "纵向面板含 1% 低帧、帧时间曲线、温度频率功耗、驱动与 Wine/GameMode。",
                "Vertical HUD with 1% lows, frametime graph, temps, clocks, power & Wine/GameMode.",
            ),
        ),
        MangoHudPreset::Full => (
            tr(locale, "完整", "Full"),
            tr(locale, "全部信息", "All Metrics"),
            tr(
                locale,
                "完整诊断视图，启用全核心负载柱、直方图、进程内存、磁盘网络与版本时钟。",
                "Full diagnostic suite with per-core bars, histogram, process memory, IO, network & clock.",
            ),
        ),
    }
}

pub(crate) fn mangohud_position_label(pos: MangoHudPosition, locale: UiLocale) -> &'static str {
    match pos {
        MangoHudPosition::TopLeft => tr(locale, "左上", "Top Left"),
        MangoHudPosition::TopRight => tr(locale, "右上", "Top Right"),
        MangoHudPosition::BottomLeft => tr(locale, "左下", "Bottom Left"),
        MangoHudPosition::BottomRight => tr(locale, "右下", "Bottom Right"),
    }
}

