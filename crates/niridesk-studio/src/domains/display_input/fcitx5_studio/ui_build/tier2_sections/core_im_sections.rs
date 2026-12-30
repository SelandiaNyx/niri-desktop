//! Sections 1–2 for `"input-fcitx5"` Tier 2: active IM order, trigger hotkey, and core behavior.
//!
//! - **Owns**: Widget tree assembly for sections 1 ("Active Input Methods") and 2 ("Trigger Hotkey
//!   & Input Behavior"), including `hotkey_seg` and `share_seg` state mutators.
//! - **Does NOT own**: Signal wiring for add/save buttons (`tier2_actions.rs`) or snapshot hydration
//!   (`snapshot_sync.rs`).
//! - **Safety**: `hotkey_seg` downgrades `hotkey_custom_badge` to `glib::WeakRef` so the sibling
//!   label cannot participate in a strong GTK reference cycle. Raw Fcitx5 keys (`Control+space`,
//!   etc.) and config path subtitle `~/.config/fcitx5/config` are preserved verbatim.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{Fcitx5CoreConfig, Fcitx5ShareInputState};

use super::super::super::helpers::{TriggerHotkeyChoice, make_searchable_dropdown};
use super::sanitize::apply_readonly_tooltip;
use crate::domains::{
    SegmentedControl, build_group_label, build_list, build_list_row, build_segmented, set_pointer,
};

pub(super) struct CoreImWidgets {
    pub(super) ims_rows_box: gtk4::Box,
    pub(super) add_im_dd: gtk4::DropDown,
    pub(super) add_im_btn: gtk4::Button,
    pub(super) hotkey_custom_badge: gtk4::Label,
    pub(super) hotkey_seg: SegmentedControl<TriggerHotkeyChoice>,
    pub(super) share_seg: SegmentedControl<Fcitx5ShareInputState>,
    pub(super) preedit_sw: gtk4::Switch,
    pub(super) focus_info_sw: gtk4::Switch,
    pub(super) active_default_sw: gtk4::Switch,
    pub(super) save_core_btn: gtk4::Button,
}

pub(super) fn build_core_im_sections(
    tier2_box: &gtk4::Box,
    core_state: &Rc<RefCell<Fcitx5CoreConfig>>,
    ro: bool,
    ro_tip: &str,
    loc: UiLocale,
) -> CoreImWidgets {
    // 1. Active Input Methods
    tier2_box.append(&build_group_label(tr(
        loc,
        "已启用输入法顺序",
        "Active Input Methods",
    )));
    let ims_list = build_list();
    let ims_rows_box = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    ims_list.append(&ims_rows_box);

    let add_im_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    add_im_row.add_css_class("nd-row");
    let add_im_dd = make_searchable_dropdown();
    let add_im_btn = gtk4::Button::with_label(tr(loc, "+ 添加", "+ Add"));
    add_im_btn.add_css_class("nd-pill-btn");
    add_im_btn.set_sensitive(false);
    apply_readonly_tooltip(&add_im_btn, ro, ro_tip);
    set_pointer(&add_im_btn);
    add_im_row.append(&add_im_dd);
    add_im_row.append(&add_im_btn);
    ims_list.append(&add_im_row);
    tier2_box.append(&ims_list);

    // 2. Trigger Hotkey & Input Behavior
    tier2_box.append(&build_group_label(tr(
        loc,
        "触发快捷键与输入行为",
        "Trigger Hotkey & Input Behavior",
    )));
    let core_list = build_list();

    let hotkey_row = build_list_row(
        None,
        tr(loc, "输入法切换快捷键", "Trigger Hotkey"),
        None,
        false,
    );
    let hotkey_custom_badge = gtk4::Label::new(None);
    hotkey_custom_badge.add_css_class("nd-badge");
    hotkey_custom_badge.add_css_class("nd-user-content");
    hotkey_custom_badge.set_visible(false);
    hotkey_row.trailing.append(&hotkey_custom_badge);

    let hotkey_opts: [(TriggerHotkeyChoice, &str, Option<&str>); 4] = [
        (TriggerHotkeyChoice::CtrlSpace, "Ctrl+Space", None),
        (TriggerHotkeyChoice::SuperSpace, "Super+Space", None),
        (TriggerHotkeyChoice::ShiftL, "Shift", None),
        (TriggerHotkeyChoice::AltShiftL, "Alt+Shift", None),
    ];
    let hotkey_seg = {
        let core_c = Rc::clone(core_state);
        // Use WeakRef so hotkey_seg button callbacks cannot keep the sibling badge alive.
        let hk_custom_w = hotkey_custom_badge.downgrade();
        build_segmented(&hotkey_opts, TriggerHotkeyChoice::CtrlSpace, move |choice| {
            if ro {
                return;
            }
            let mut config = core_c.borrow_mut();
            let value = choice.as_fcitx_key();
            // Only index 0 belongs to this selector. A collision with a
            // secondary trigger is rejected in review, never deduplicated
            // here because that would renumber the remaining shortcuts.
            if let Some(first) = config.trigger_keys.first_mut() {
                *first = value.to_owned();
            } else {
                config.trigger_keys.push(value.to_owned());
            }
            if let Some(b) = hk_custom_w.upgrade() {
                b.set_visible(false);
            }
        })
    };
    if ro {
        hotkey_seg.set_sensitive(false);
        apply_readonly_tooltip(&hotkey_seg.container, ro, ro_tip);
    }
    hotkey_row.trailing.append(&hotkey_seg.container);
    core_list.append(&hotkey_row.root);

    let share_row = build_list_row(
        None,
        tr(loc, "跨窗口共享输入状态", "Share Input State"),
        None,
        false,
    );
    let share_opts: [(Fcitx5ShareInputState, &str, Option<&str>); 3] = [
        (
            Fcitx5ShareInputState::No,
            tr(loc, "不共享", "No"),
            Some(tr(
                loc,
                "每个输入框独立记录中英文状态",
                "Keep independent state per input context",
            )),
        ),
        (
            Fcitx5ShareInputState::Program,
            tr(loc, "按程序", "Program"),
            Some(tr(
                loc,
                "同一应用程序窗口间共享输入状态",
                "Share input state within the same program",
            )),
        ),
        (
            Fcitx5ShareInputState::All,
            tr(loc, "全局", "All"),
            Some(tr(
                loc,
                "所有窗口全局共用同一激活状态",
                "Share input state globally across all windows",
            )),
        ),
    ];
    let share_seg = {
        let core_c = Rc::clone(core_state);
        build_segmented(&share_opts, Fcitx5ShareInputState::Program, move |share| {
            if ro {
                return;
            }
            core_c.borrow_mut().share_input_state = share;
        })
    };
    if ro {
        share_seg.set_sensitive(false);
        apply_readonly_tooltip(&share_seg.container, ro, ro_tip);
    }
    share_row.trailing.append(&share_seg.container);
    core_list.append(&share_row.root);

    let preedit_row = build_list_row(
        None,
        tr(loc, "应用内显示预编辑", "Preedit in Application"),
        Some(tr(
            loc,
            "在光标处直接嵌入未上屏拼音或候选文本",
            "Display inline preedit text directly inside focused apps",
        )),
        false,
    );
    let preedit_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&preedit_sw);
    if ro {
        preedit_sw.set_sensitive(false);
        apply_readonly_tooltip(&preedit_sw, ro, ro_tip);
    }
    preedit_row.trailing.append(&preedit_sw);
    core_list.append(&preedit_row.root);

    let focus_info_row = build_list_row(
        None,
        tr(loc, "切换输入法时显示提示", "Show a notice when switching"),
        Some(tr(
            loc,
            "切换输入法时短暂显示当前方案名称",
            "Briefly show the active input method after a switch",
        )),
        false,
    );
    let focus_info_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&focus_info_sw);
    if ro {
        focus_info_sw.set_sensitive(false);
        apply_readonly_tooltip(&focus_info_sw, ro, ro_tip);
    }
    focus_info_row.trailing.append(&focus_info_sw);
    core_list.append(&focus_info_row.root);

    let active_default_row = build_list_row(
        None,
        tr(loc, "默认激活中文输入", "Active by Default"),
        Some(tr(
            loc,
            "新建输入上下文时默认处于中文激活态（关闭则默认英文）",
            "Start new input contexts active instead of Latin keyboard",
        )),
        false,
    );
    let active_default_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&active_default_sw);
    if ro {
        active_default_sw.set_sensitive(false);
        apply_readonly_tooltip(&active_default_sw, ro, ro_tip);
    }
    active_default_row.trailing.append(&active_default_sw);
    core_list.append(&active_default_row.root);

    let core_save_row = build_list_row(
        None,
        tr(loc, "写入核心配置并热重载", "Write Core Config & Reload"),
        Some("~/.config/fcitx5/config"),
        false,
    );
    if let Some(ref sub) = core_save_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let save_core_btn = gtk4::Button::with_label(tr(loc, "保存核心行为", "Save Core Behavior"));
    save_core_btn.add_css_class("nd-action-primary");
    save_core_btn.set_sensitive(false);
    apply_readonly_tooltip(&save_core_btn, ro, ro_tip);
    set_pointer(&save_core_btn);
    core_save_row.trailing.append(&save_core_btn);
    core_list.append(&core_save_row.root);
    tier2_box.append(&core_list);

    CoreImWidgets {
        ims_rows_box,
        add_im_dd,
        add_im_btn,
        hotkey_custom_badge,
        hotkey_seg,
        share_seg,
        preedit_sw,
        focus_info_sw,
        active_default_sw,
        save_core_btn,
    }
}
