//! Static GTK4 widget tree construction for `"appearance-rail-modules"`.
//!
//! - **Owns**: Building the section card header/actions, clock & lunar rows, five-island module
//!   switches, collapsed controls-ordering disclosure, declarative capsule add bar, and status
//!   caption label, returning them as [`RailCardWidgets`].
//! - **Does NOT own**: persistence/IPC handlers (`actions`), capsule validation (`capsule_form`),
//!   or dynamic list row rendering (`super::super::lists_refresh`).
//! - **Lifecycle safety**: Selection changes update the target and help text
//!   through weak widget references, so the card can be rebuilt freely.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::super::helpers::{CapsuleKindChoice, make_toggle_row};
use crate::domains::{
    build_disclosure, build_group_label, build_list, build_list_row, build_section_card,
    build_segmented, make_pill_button,
};

/// Widget handles produced by [`build_rail_card_layout`] for signal wiring and weak downgrading.
pub(super) struct RailCardWidgets {
    pub(super) card: gtk4::Box,
    pub(super) defaults_btn: gtk4::Button,
    pub(super) restore_btn: gtk4::Button,
    pub(super) status_lbl: gtk4::Label,
    pub(super) clock_row_trailing: gtk4::Box,
    pub(super) lunar_sw: gtk4::Switch,
    pub(super) ws_sw: gtk4::Switch,
    pub(super) apps_sw: gtk4::Switch,
    pub(super) media_sw: gtk4::Switch,
    pub(super) dots_sw: gtk4::Switch,
    pub(super) tray_sw: gtk4::Switch,
    pub(super) batt_sw: gtk4::Switch,
    pub(super) perf_sw: gtk4::Switch,
    pub(super) ai_sw: gtk4::Switch,
    pub(super) order_list: gtk4::Box,
    pub(super) cap_list: gtk4::Box,
    pub(super) selected_kind: Rc<Cell<CapsuleKindChoice>>,
    pub(super) label_entry: gtk4::Entry,
    pub(super) target_entry: gtk4::Entry,
    pub(super) add_btn: gtk4::Button,
}

/// Construct the static widget tree for `"appearance-rail-modules"` honoring `read_only_mode`.
pub(super) fn build_rail_card_layout(loc: UiLocale, ro: bool) -> RailCardWidgets {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "空间侧栏模块编排与声明式胶囊",
            "Spatial Rail Modules & Status Capsules",
        ),
        Some(tr(
            loc,
            "自定义时钟与农历格式、五岛模块启停、控制按钮顺序，以及零脚本安全状态胶囊。",
            "Configure clock and lunar formats, five-island module visibility, control button ordering, and zero-script declarative status capsules.",
        )),
    );

    let defaults_btn = make_pill_button(tr(loc, "恢复默认", "Defaults"), false);
    let restore_btn = make_pill_button(tr(loc, "回退备份", "Restore"), false);
    if ro {
        defaults_btn.set_sensitive(false);
        restore_btn.set_sensitive(false);
    }
    actions.append(&defaults_btn);
    actions.append(&restore_btn);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在读取侧栏模块配置…",
        "Reading rail module configuration…",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);

    // 1. Clock Format & Lunar Toggle
    body.append(&build_group_label(tr(loc, "时钟与农历", "Clock & Lunar")));
    let clock_list = build_list();
    let clock_row = build_list_row(None, tr(loc, "时钟格式", "Clock Format"), None, false);
    let clock_row_trailing = clock_row.trailing;
    clock_list.append(&clock_row.root);

    let (lunar_row, lunar_sw) = make_toggle_row(
        tr(loc, "在时钟旁显示农历", "Show Chinese Lunar Date"),
        Some(tr(
            loc,
            "在竖栏底部、横栏时间与悬浮提示中附带农历与节气信息。",
            "Append compact lunar date markers alongside the rail clock and tooltip.",
        )),
        !ro,
    );
    clock_list.append(&lunar_row);
    body.append(&clock_list);

    // 2. Five-Island Module Visibility Switches
    body.append(&build_group_label(tr(
        loc,
        "五岛模块显示",
        "Island Modules",
    )));
    let mod_list = build_list();
    let (ws_row, ws_sw) = make_toggle_row(tr(loc, "工作区导航", "Workspaces"), None, !ro);
    let (apps_row, apps_sw) =
        make_toggle_row(tr(loc, "运行中应用栏", "Running Apps Dock"), None, !ro);
    let (media_row, media_sw) =
        make_toggle_row(tr(loc, "媒体灵动胶囊", "Media Capsule"), None, !ro);
    let (dots_row, dots_sw) = make_toggle_row(
        tr(
            loc,
            "状态微点（勿扰/静音/常亮）",
            "Activity Dots (DND / Mic / Awake)",
        ),
        None,
        !ro,
    );
    let (tray_row, tray_sw) =
        make_toggle_row(tr(loc, "系统托盘图标", "System Tray Icons"), None, !ro);
    let (batt_row, batt_sw) =
        make_toggle_row(tr(loc, "无线外设电量", "Peripheral Battery"), None, !ro);
    let (perf_row, perf_sw) = make_toggle_row(
        tr(loc, "性能档位按钮", "Performance Mode Button"),
        None,
        !ro,
    );
    let (ai_row, ai_sw) = make_toggle_row(
        tr(loc, "智能助手入口", "Assistant Drawer Button"),
        None,
        !ro,
    );
    for r in [
        &ws_row, &apps_row, &media_row, &dots_row, &tray_row, &batt_row, &perf_row, &ai_row,
    ] {
        mod_list.append(r);
    }
    body.append(&mod_list);

    // 3. Reorderable End-Zone Control Buttons (collapsed by default)
    let order_list = build_list();
    let order_disclosure = build_disclosure(
        tr(loc, "控制区按钮顺序", "Controls Ordering"),
        Some(tr(loc, "6 项可排序", "6 slots")),
        false,
        &order_list,
    );
    body.append(&order_disclosure);

    // 4. Safe Declarative Status Capsules (collapsed by default)
    let cap_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    let cap_list = build_list();
    cap_box.append(&cap_list);

    let add_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    add_bar.set_halign(gtk4::Align::Start);
    let kind_opts = [
        (CapsuleKindChoice::LocalPort, tr(loc, "端口", "Port"), None),
        (
            CapsuleKindChoice::SystemdUnit,
            tr(loc, "服务", "Unit"),
            None,
        ),
        (CapsuleKindChoice::Thermal, tr(loc, "温度", "Temp"), None),
    ];
    let selected_kind = Rc::new(Cell::new(CapsuleKindChoice::LocalPort));
    let label_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "短名", "Label"))
        .max_length(8)
        .width_chars(7)
        .sensitive(!ro)
        .build();
    let target_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "端口", "Port"))
        .max_length(64)
        .width_chars(12)
        .sensitive(!ro)
        .build();
    let thermal_hint = gtk4::Label::new(Some(tr(
        loc,
        "可输入传感器名称的一部分，留空显示最高温度。只检查已识别的处理器、主板和使用中的显卡，跳过磁盘和其他设备。",
        "Enter part of a sensor name or leave it blank for the highest reading. Only recognized CPU, motherboard and active graphics sensors are checked. Drives and other devices are skipped.",
    )));
    thermal_hint.add_css_class("nd-caption");
    thermal_hint.set_xalign(0.0);
    thermal_hint.set_wrap(true);
    thermal_hint.set_visible(false);
    let kind_seg = {
        let k_ref = Rc::clone(&selected_kind);
        let entry = target_entry.downgrade();
        let hint = thermal_hint.downgrade();
        build_segmented(&kind_opts, CapsuleKindChoice::LocalPort, move |k| {
            k_ref.set(k);
            if let Some(entry) = entry.upgrade() {
                entry.set_placeholder_text(Some(match k {
                    CapsuleKindChoice::LocalPort => tr(loc, "端口", "Port"),
                    CapsuleKindChoice::SystemdUnit => tr(loc, "服务名", "Unit name"),
                    CapsuleKindChoice::Thermal => tr(loc, "传感器", "Sensor"),
                }));
            }
            if let Some(hint) = hint.upgrade() {
                hint.set_visible(k == CapsuleKindChoice::Thermal);
            }
        })
    };
    let add_btn = make_pill_button(tr(loc, "添加", "Add"), true);
    add_btn.set_sensitive(!ro);
    add_bar.append(&kind_seg.container);
    add_bar.append(&label_entry);
    add_bar.append(&target_entry);
    add_bar.append(&add_btn);
    cap_box.append(&add_bar);
    cap_box.append(&thermal_hint);

    let cap_hint = gtk4::Label::new(Some(tr(
        loc,
        "最多 4 枚，纯声明式只读探测（无脚本执行，间隔 5–300 秒，输出上限 128 字节）。",
        "Up to 4 read-only declarative probes (zero script execution, 5–300s interval, 128 B cap).",
    )));
    cap_hint.add_css_class("nd-caption");
    cap_hint.set_halign(gtk4::Align::Start);
    cap_hint.set_wrap(true);
    cap_box.append(&cap_hint);

    let cap_disclosure = build_disclosure(
        tr(loc, "自定义声明式状态胶囊", "Declarative Status Capsules"),
        Some(tr(loc, "最多 4 枚", "Max 4")),
        false,
        &cap_box,
    );
    body.append(&cap_disclosure);
    body.append(&status_lbl);

    RailCardWidgets {
        card,
        defaults_btn,
        restore_btn,
        status_lbl,
        clock_row_trailing,
        lunar_sw,
        ws_sw,
        apps_sw,
        media_sw,
        dots_sw,
        tray_sw,
        batt_sw,
        perf_sw,
        ai_sw,
        order_list,
        cap_list,
        selected_kind,
        label_entry,
        target_entry,
        add_btn,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find<T: IsA<gtk4::Widget>>(
        root: &impl IsA<gtk4::Widget>,
        matches: &impl Fn(&T) -> bool,
    ) -> Option<T> {
        let mut node = root.first_child();
        while let Some(child) = node {
            node = child.next_sibling();
            if let Ok(item) = child.clone().downcast::<T>()
                && matches(&item)
            {
                return Some(item);
            }
            if let Some(found) = find(&child, matches) {
                return Some(found);
            }
        }
        None
    }

    #[test]
    fn thermal_help_follows_the_selector_without_retaining_the_card() {
        crate::run_on_adw_test_thread(|| {
            for loc in UiLocale::ALL {
                let widgets = build_rail_card_layout(loc, false);
                let card = &widgets.card;
                let weak = card.downgrade();
                let hint = find(card, &|label: &gtk4::Label| {
                    label
                        .text()
                        .contains(tr(loc, "最高温度", "highest reading"))
                })
                .unwrap();
                assert!(!hint.property::<bool>("visible"));
                for (choice, placeholder, visible) in [
                    (tr(loc, "温度", "Temp"), tr(loc, "传感器", "Sensor"), true),
                    (
                        tr(loc, "服务", "Unit"),
                        tr(loc, "服务名", "Unit name"),
                        false,
                    ),
                    (tr(loc, "端口", "Port"), tr(loc, "端口", "Port"), false),
                ] {
                    let button = find(card, &|button: &gtk4::ToggleButton| {
                        button.label().as_deref() == Some(choice)
                    })
                    .unwrap();
                    button.set_active(true);
                    assert_eq!(hint.property::<bool>("visible"), visible);
                    assert_eq!(
                        widgets.target_entry.placeholder_text().as_deref(),
                        Some(placeholder)
                    );
                    let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
                    assert!(width <= 728, "{loc:?} {choice} width {width}");
                }
                drop(widgets);
                assert!(weak.upgrade().is_none());
            }
        });
    }
}
