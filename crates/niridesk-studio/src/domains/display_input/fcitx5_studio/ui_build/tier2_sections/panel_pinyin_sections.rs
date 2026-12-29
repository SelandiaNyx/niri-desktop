//! Sections 3–4 for `"input-fcitx5"` Tier 2: candidate panel appearance and Pinyin/cloud options.
//!
//! - **Owns**: Widget tree assembly for sections 3 ("Candidate Panel & Appearance") and 4
//!   ("Pinyin & Cloud Options"), including `orient_seg` and `cloud_backend_seg` state mutators.
//! - **Does NOT own**: Signal wiring for save buttons (`tier2_actions.rs`) or snapshot hydration
//!   (`snapshot_sync.rs`).
//! - **Safety**: Candidate page size adjustment values pass through `clamp_page_size_value` so
//!   bounds stay finite (`3.0..=10.0`). Config path subtitles and package names remain verbatim
//!   and marked `.nd-user-content`.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{Fcitx5PinyinConfig, Fcitx5UiConfig};

use super::super::super::helpers::{CloudBackendChoice, make_searchable_dropdown};
use super::sanitize::{
    PAGE_SIZE_DEFAULT, PAGE_SIZE_MAX, PAGE_SIZE_MIN, PAGE_SIZE_STEP, apply_readonly_tooltip,
    clamp_page_size_value,
};
use crate::domains::{
    SegmentedControl, build_group_label, build_list, build_list_row, build_segmented, set_pointer,
};

pub(super) struct PanelPinyinWidgets {
    pub(super) orient_seg: SegmentedControl<bool>,
    pub(super) page_size_spin: gtk4::SpinButton,
    pub(super) follow_theme_sw: gtk4::Switch,
    pub(super) theme_dd: gtk4::DropDown,
    pub(super) per_dpi_sw: gtk4::Switch,
    pub(super) frac_scale_sw: gtk4::Switch,
    pub(super) tray_text_sw: gtk4::Switch,
    pub(super) save_ui_btn: gtk4::Button,
    pub(super) pinyin_missing_list: gtk4::Box,
    pub(super) pinyin_list: gtk4::Box,
    pub(super) cloud_sw: gtk4::Switch,
    pub(super) cloud_backend_seg: SegmentedControl<CloudBackendChoice>,
    pub(super) fuzzy_sw: gtk4::Switch,
    pub(super) emoji_sw: gtk4::Switch,
    pub(super) predict_sw: gtk4::Switch,
    pub(super) save_pinyin_btn: gtk4::Button,
}

pub(super) fn build_panel_pinyin_sections(
    tier2_box: &gtk4::Box,
    ui_state: &Rc<RefCell<Fcitx5UiConfig>>,
    pinyin_state: &Rc<RefCell<Fcitx5PinyinConfig>>,
    ro: bool,
    ro_tip: &str,
    loc: UiLocale,
) -> PanelPinyinWidgets {
    // 3. Candidate Panel & Appearance
    tier2_box.append(&build_group_label(tr(
        loc,
        "候选栏外观与高分屏",
        "Candidate Panel & Appearance",
    )));
    let ui_list = build_list();

    let orient_row = build_list_row(
        None,
        tr(loc, "候选词排列方向", "Candidate Orientation"),
        None,
        false,
    );
    let orient_opts: [(bool, &str, Option<&str>); 2] = [
        (false, tr(loc, "横排", "Horizontal"), None),
        (true, tr(loc, "竖排", "Vertical"), None),
    ];
    let orient_seg = {
        let ui_c = Rc::clone(ui_state);
        build_segmented(&orient_opts, false, move |vert| {
            if ro {
                return;
            }
            ui_c.borrow_mut().vertical_candidate_list = vert;
        })
    };
    if ro {
        orient_seg.set_sensitive(false);
        apply_readonly_tooltip(&orient_seg.container, ro, ro_tip);
    }
    orient_row.trailing.append(&orient_seg.container);
    ui_list.append(&orient_row.root);

    let page_size_row = build_list_row(
        None,
        tr(loc, "每页候选词数量", "Candidates Per Page"),
        Some(tr(loc, "全局范围为 1 至 10，拼音可有单独设置", "Global range 1–10. Pinyin can override this setting.")),
        false,
    );
    let page_size_adj = gtk4::Adjustment::new(
        clamp_page_size_value(PAGE_SIZE_DEFAULT),
        PAGE_SIZE_MIN,
        PAGE_SIZE_MAX,
        PAGE_SIZE_STEP,
        PAGE_SIZE_STEP,
        0.0,
    );
    let page_size_spin = gtk4::SpinButton::new(Some(&page_size_adj), 1.0, 0);
    page_size_spin.set_width_chars(3);
    set_pointer(&page_size_spin);
    if ro {
        page_size_spin.set_sensitive(false);
        apply_readonly_tooltip(&page_size_spin, ro, ro_tip);
    }
    page_size_row.trailing.append(&page_size_spin);
    ui_list.append(&page_size_row.root);

    let follow_theme_row = build_list_row(
        None,
        tr(loc, "跟随 NiriDesk 配色主题", "Follow NiriDesk Theme"),
        Some(tr(
            loc,
            "开启后自动使用随主主题同步生成的候选项皮肤",
            "Automatically track the active NiriDesk palette theme",
        )),
        false,
    );
    let follow_theme_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&follow_theme_sw);
    let theme_dd = make_searchable_dropdown();
    theme_dd.set_hexpand(false);
    theme_dd.set_size_request(160, -1);
    if ro {
        follow_theme_sw.set_sensitive(false);
        theme_dd.set_sensitive(false);
        apply_readonly_tooltip(&follow_theme_sw, ro, ro_tip);
        apply_readonly_tooltip(&theme_dd, ro, ro_tip);
    }
    follow_theme_row.trailing.append(&follow_theme_sw);
    follow_theme_row.trailing.append(&theme_dd);
    ui_list.append(&follow_theme_row.root);

    let per_dpi_row = build_list_row(
        None,
        tr(loc, "按屏幕调整密度（X11）", "Per-screen DPI on X11"),
        None,
        false,
    );
    let per_dpi_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&per_dpi_sw);
    if ro {
        per_dpi_sw.set_sensitive(false);
        apply_readonly_tooltip(&per_dpi_sw, ro, ro_tip);
    }
    per_dpi_row.trailing.append(&per_dpi_sw);
    ui_list.append(&per_dpi_row.root);

    let frac_scale_row = build_list_row(
        None,
        tr(loc, "启用小数缩放支持", "Fractional Scale"),
        None,
        false,
    );
    let frac_scale_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&frac_scale_sw);
    if ro {
        frac_scale_sw.set_sensitive(false);
        apply_readonly_tooltip(&frac_scale_sw, ro, ro_tip);
    }
    frac_scale_row.trailing.append(&frac_scale_sw);
    ui_list.append(&frac_scale_row.root);

    let tray_text_row = build_list_row(
        None,
        tr(loc, "托盘优先使用文字图标", "Prefer Text Tray Icon"),
        None,
        false,
    );
    let tray_text_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&tray_text_sw);
    if ro {
        tray_text_sw.set_sensitive(false);
        apply_readonly_tooltip(&tray_text_sw, ro, ro_tip);
    }
    tray_text_row.trailing.append(&tray_text_sw);
    ui_list.append(&tray_text_row.root);

    let ui_save_row = build_list_row(
        None,
        tr(loc, "写入候选栏样式并热重载", "Write Panel Style & Reload"),
        Some("~/.config/fcitx5/conf/classicui.conf"),
        false,
    );
    if let Some(ref sub) = ui_save_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let save_ui_btn = gtk4::Button::with_label(tr(loc, "保存候选栏样式", "Save Panel Style"));
    save_ui_btn.add_css_class("nd-action-primary");
    save_ui_btn.set_sensitive(false);
    apply_readonly_tooltip(&save_ui_btn, ro, ro_tip);
    set_pointer(&save_ui_btn);
    ui_save_row.trailing.append(&save_ui_btn);
    ui_list.append(&ui_save_row.root);
    tier2_box.append(&ui_list);

    // 4. Pinyin & Cloud Options
    tier2_box.append(&build_group_label(tr(
        loc,
        "拼音与云输入选项",
        "Pinyin & Cloud Options",
    )));
    let pinyin_missing_list = build_list();
    let pinyin_missing_row = build_list_row(
        Some("dialog-information-symbolic"),
        tr(
            loc,
            "未安装中文拼音扩展包时自动跳过",
            "Skipped when fcitx5-chinese-addons is not installed",
        ),
        None,
        false,
    );
    let pinyin_missing_badge = gtk4::Label::new(Some("fcitx5-chinese-addons"));
    pinyin_missing_badge.add_css_class("nd-badge");
    pinyin_missing_badge.add_css_class("nd-user-content");
    pinyin_missing_row.trailing.append(&pinyin_missing_badge);
    pinyin_missing_list.append(&pinyin_missing_row.root);
    tier2_box.append(&pinyin_missing_list);

    let pinyin_list = build_list();
    let cloud_sw_row = build_list_row(
        None,
        tr(loc, "启用云拼音候选", "Cloud Pinyin"),
        Some(tr(
            loc,
            "启用后可能向所选服务发送输入的拼音",
            "May send typed Pinyin to the selected service",
        )),
        false,
    );
    let cloud_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&cloud_sw);
    if ro {
        cloud_sw.set_sensitive(false);
        apply_readonly_tooltip(&cloud_sw, ro, ro_tip);
    }
    cloud_sw_row.trailing.append(&cloud_sw);
    pinyin_list.append(&cloud_sw_row.root);

    let cloud_backend_row = build_list_row(
        None,
        tr(loc, "云拼音服务商", "Cloud Backend"),
        Some(tr(loc,"未选中表示服务商未核实。首次启用时请选择接收方。","An empty selection means the provider is unverified. Choose one before enabling.")),
        false,
    );
    let backend_opts: [(CloudBackendChoice, &str, Option<&str>); 3] = [
        (
            CloudBackendChoice::Baidu,
            tr(loc, "百度", "Baidu"),
            None,
        ),
        (
            CloudBackendChoice::Google,
            tr(loc, "谷歌", "Google"),
            None,
        ),
        (CloudBackendChoice::GoogleCn,tr(loc,"谷歌中国","GoogleCN"),None),
    ];
    let cloud_backend_seg = {
        let py_c = Rc::clone(pinyin_state);
        build_segmented(&backend_opts, CloudBackendChoice::Custom, move |b| {
            if ro {
                return;
            }
            py_c.borrow_mut().cloud_backend = b.as_fcitx_value().to_string();
        })
    };
    if ro {
        cloud_backend_seg.set_sensitive(false);
        apply_readonly_tooltip(&cloud_backend_seg.container, ro, ro_tip);
    }
    cloud_backend_row.trailing.append(&cloud_backend_seg.container);
    pinyin_list.append(&cloud_backend_row.root);

    let fuzzy_row = build_list_row(
        None,
        tr(loc, "模糊音（擦、插不分）", "Fuzzy Pinyin (c and ch)"),
        None,
        false,
    );
    let fuzzy_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&fuzzy_sw);
    if ro {
        fuzzy_sw.set_sensitive(false);
        apply_readonly_tooltip(&fuzzy_sw, ro, ro_tip);
    }
    fuzzy_row.trailing.append(&fuzzy_sw);
    pinyin_list.append(&fuzzy_row.root);

    let predict_row = build_list_row(
        None,
        tr(loc, "启用整句与上下文联想", "Next-Word Prediction"),
        None,
        false,
    );
    let predict_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&predict_sw);
    if ro {
        predict_sw.set_sensitive(false);
        apply_readonly_tooltip(&predict_sw, ro, ro_tip);
    }
    predict_row.trailing.append(&predict_sw);
    pinyin_list.append(&predict_row.root);

    let emoji_row = build_list_row(
        None,
        tr(loc, "显示符号候选", "Show symbol candidates"),
        None,
        false,
    );
    let emoji_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&emoji_sw);
    if ro {
        emoji_sw.set_sensitive(false);
        apply_readonly_tooltip(&emoji_sw, ro, ro_tip);
    }
    emoji_row.trailing.append(&emoji_sw);
    pinyin_list.append(&emoji_row.root);

    let pinyin_save_row = build_list_row(
        None,
        tr(loc, "保存拼音与云输入设置", "Save Pinyin & Cloud Config"),
        Some("~/.config/fcitx5/conf/pinyin.conf"),
        false,
    );
    if let Some(ref sub) = pinyin_save_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let save_pinyin_btn = gtk4::Button::with_label(tr(loc, "保存拼音选项", "Save Pinyin Options"));
    save_pinyin_btn.add_css_class("nd-action-primary");
    save_pinyin_btn.set_sensitive(false);
    apply_readonly_tooltip(&save_pinyin_btn, ro, ro_tip);
    set_pointer(&save_pinyin_btn);
    pinyin_save_row.trailing.append(&save_pinyin_btn);
    pinyin_list.append(&pinyin_save_row.root);
    tier2_box.append(&pinyin_list);

    PanelPinyinWidgets {
        orient_seg,
        page_size_spin,
        follow_theme_sw,
        theme_dd,
        per_dpi_sw,
        frac_scale_sw,
        tray_text_sw,
        save_ui_btn,
        pinyin_missing_list,
        pinyin_list,
        cloud_sw,
        cloud_backend_seg,
        fuzzy_sw,
        emoji_sw,
        predict_sw,
        save_pinyin_btn,
    }
}
