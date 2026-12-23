//! Card `"input-fcitx5"` layout builder (`build_fcitx5_studio_card`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    Fcitx5BundlePreset, Fcitx5CoreConfig, Fcitx5FullState, Fcitx5PinyinConfig,
    Fcitx5ShareInputState, Fcitx5UiConfig,
};

use super::handles::Fcitx5Ui;
use super::helpers::{
    CloudBackendChoice, RefreshHook, TriggerHotkeyChoice, bundle_cta_label,
    make_searchable_dropdown,
};
use super::snapshot_sync::wire_snapshot_and_probe;
use super::tier1_actions::wire_tier1_actions;
use super::tier2_actions::wire_tier2_actions;
use crate::domains::{
    DomainCoordinator, append_tile_to_grid, build_group_label, build_list, build_list_row,
    build_section_card, build_segmented, build_tile_grid, configure_ellipsize, safe_icon,
    set_pointer,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::display_input) fn build_fcitx5_studio_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(loc, "Fcitx5 输入法控制中心", "Fcitx5 Input Method Studio"),
        Some(tr(
            loc,
            "一键安装并配好中文拼音或中州韵方案，精细调节输入法顺序、切换快捷键、候选框外观与 Wayland 输入协议。",
            "One-click setup for Chinese Pinyin or Rime bundles, plus active IM order, trigger hotkeys, candidate panel styling, and Wayland IME.",
        )),
    );

    let ro = runtime.read_only_mode;
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    // Header Actions
    let status_badge = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    status_badge.add_css_class("nd-badge");
    status_badge.add_css_class("nd-tabular");

    let refresh_btn = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    refresh_btn.add_css_class("nd-pill-btn");
    set_pointer(&refresh_btn);

    let reload_btn = gtk4::Button::with_label(tr(loc, "重载/重启", "Reload / Restart"));
    reload_btn.add_css_class("nd-pill-btn");
    reload_btn.set_sensitive(false);
    set_pointer(&reload_btn);

    let prefs_btn = gtk4::Button::with_label(tr(loc, "系统配置器", "Preferences"));
    prefs_btn.add_css_class("nd-pill-btn");
    prefs_btn.set_sensitive(false);
    set_pointer(&prefs_btn);

    if ro {
        reload_btn.set_tooltip_text(Some(ro_tip));
        prefs_btn.set_tooltip_text(Some(ro_tip));
    } else {
        reload_btn.set_tooltip_text(Some(tr(
            loc,
            "热重载运行中的 Fcitx5 守护进程，或在未启动时安全拉起",
            "Reload running Fcitx5 configuration or start daemon safely",
        )));
        prefs_btn.set_tooltip_text(Some(tr(
            loc,
            "启动系统原生 Fcitx5 图形配置工具",
            "Launch native Fcitx5 configuration tool",
        )));
    }

    actions.append(&status_badge);
    actions.append(&refresh_btn);
    actions.append(&reload_btn);
    actions.append(&prefs_btn);

    // ========================================================================
    // Tier 1: Live Daemon Status Strip + 2-Column Beginner Bundle Tiles
    // ========================================================================
    let hero_strip = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    hero_strip.add_css_class("nd-inset");
    hero_strip.set_hexpand(true);
    hero_strip.set_valign(gtk4::Align::Center);

    let hero_icon = safe_icon(Some("input-keyboard-symbolic"), "emblem-system-symbolic");
    hero_icon.set_pixel_size(24);
    hero_icon.add_css_class("nd-nav-icon");
    hero_icon.set_valign(gtk4::Align::Center);

    let hero_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    hero_col.set_hexpand(true);

    let hero_primary_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hero_title = gtk4::Label::new(Some(tr(loc, "当前方案组与默认引擎", "Active Group & Default IM")));
    hero_title.add_css_class("nd-row-title");
    let hero_group_val = gtk4::Label::new(Some(tr(loc, "探测中…", "Probing…")));
    hero_group_val.add_css_class("nd-caption");
    hero_group_val.add_css_class("nd-user-content");
    configure_ellipsize(&hero_group_val, 36);
    hero_primary_row.append(&hero_title);
    hero_primary_row.append(&hero_group_val);

    let hero_pkg_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let hero_pkg_caption = gtk4::Label::new(Some(tr(loc, "核心组件：", "Core Runtime:")));
    hero_pkg_caption.add_css_class("nd-caption");
    let hero_pkg_badges = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    hero_pkg_row.append(&hero_pkg_caption);
    hero_pkg_row.append(&hero_pkg_badges);

    hero_col.append(&hero_primary_row);
    hero_col.append(&hero_pkg_row);
    hero_strip.append(&hero_icon);
    hero_strip.append(&hero_col);
    body.append(&hero_strip);

    // 2-Column 1-Click Beginner Bundles
    let bundle_grid = build_tile_grid(2);

    let build_bundle_tile = |is_rime: bool| -> (gtk4::Box, gtk4::Label, gtk4::Button) {
        let tile = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        tile.add_css_class("nd-tile");
        tile.set_hexpand(true);

        let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let title_lbl = gtk4::Label::new(Some(if is_rime {
            tr(loc, "中州韵定制方案", "Rime Engine Bundle")
        } else {
            tr(loc, "中文拼音标准方案", "Chinese Pinyin Bundle")
        }));
        title_lbl.add_css_class("nd-row-title");
        title_lbl.set_halign(gtk4::Align::Start);
        title_lbl.set_hexpand(true);
        configure_ellipsize(&title_lbl, 24);

        let tag_lbl = gtk4::Label::new(Some(if is_rime {
            "rime"
        } else {
            tr(loc, "推荐", "Recommended")
        }));
        tag_lbl.add_css_class("nd-badge");
        if is_rime {
            tag_lbl.add_css_class("nd-user-content");
        } else {
            tag_lbl.add_css_class("nd-badge-accent");
        }

        let state_lbl = gtk4::Label::new(Some(tr(loc, "检测中", "Checking")));
        state_lbl.add_css_class("nd-badge");

        hdr.append(&title_lbl);
        hdr.append(&tag_lbl);
        hdr.append(&state_lbl);

        let desc_lbl = gtk4::Label::new(Some(if is_rime {
            tr(
                loc,
                "安装中州韵引擎与明月拼音词库，支持高度自定义码表与方案，自动配置 Wayland 集成。",
                "Installs Rime engine and Luna Pinyin schema with full keyboard fallback and Wayland integration.",
            )
        } else {
            tr(
                loc,
                "安装官方中文拼音附加组件与维基词库，开箱即用支持云拼音、表情候选与 Wayland 协议。",
                "Installs official Chinese Pinyin addons and zhwiki lexicon with ready-to-type Wayland defaults.",
            )
        }));
        desc_lbl.add_css_class("nd-caption");
        desc_lbl.set_halign(gtk4::Align::Start);
        desc_lbl.set_xalign(0.0);
        desc_lbl.set_wrap(true);

        let pkgs_lbl = gtk4::Label::new(Some(&if is_rime {
            Fcitx5BundlePreset::ChineseRime.packages().join(" · ")
        } else {
            Fcitx5BundlePreset::ChinesePinyin.packages().join(" · ")
        }));
        pkgs_lbl.add_css_class("nd-caption");
        pkgs_lbl.add_css_class("nd-user-content");
        pkgs_lbl.set_halign(gtk4::Align::Start);
        pkgs_lbl.set_xalign(0.0);
        pkgs_lbl.set_wrap(true);

        let cta = gtk4::Button::with_label(bundle_cta_label(false, is_rime, loc));
        cta.add_css_class(if is_rime { "nd-pill-btn" } else { "nd-action-primary" });
        cta.set_halign(gtk4::Align::Start);
        cta.set_sensitive(false);
        if ro {
            cta.set_tooltip_text(Some(ro_tip));
        }
        set_pointer(&cta);

        tile.append(&hdr);
        tile.append(&desc_lbl);
        tile.append(&pkgs_lbl);
        tile.append(&cta);
        (tile, state_lbl, cta)
    };

    let (pinyin_tile, pinyin_tile_badge, pinyin_tile_btn) = build_bundle_tile(false);
    let (rime_tile, rime_tile_badge, rime_tile_btn) = build_bundle_tile(true);
    append_tile_to_grid(&bundle_grid, &pinyin_tile, 220);
    append_tile_to_grid(&bundle_grid, &rime_tile, 220);
    body.append(&bundle_grid);

    // Inline hint when Fcitx5 is not installed yet
    let tier2_missing_hint = gtk4::Label::new(Some(tr(
        loc,
        "完成上方一键安装后可微调以下参数。",
        "Fine-grained settings below unlock after installing Fcitx5 above.",
    )));
    tier2_missing_hint.add_css_class("nd-caption");
    tier2_missing_hint.set_halign(gtk4::Align::Start);
    tier2_missing_hint.set_visible(false);
    body.append(&tier2_missing_hint);

    let updating_ui = Rc::new(Cell::new(false));
    let busy = Rc::new(Cell::new(false));
    let current_state: Rc<RefCell<Option<Fcitx5FullState>>> = Rc::new(RefCell::new(None));
    let core_state = Rc::new(RefCell::new(Fcitx5CoreConfig::default()));
    let ui_state = Rc::new(RefCell::new(Fcitx5UiConfig::default()));
    let pinyin_state = Rc::new(RefCell::new(Fcitx5PinyinConfig::default()));
    let theme_options: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let add_im_candidates: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
    let refresh_hook: RefreshHook = Rc::new(RefCell::new(None));

    // ========================================================================
    // Tier 2 Container (Sections 1..5)
    // ========================================================================
    let tier2_box = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    tier2_box.set_hexpand(true);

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
    if ro {
        add_im_btn.set_tooltip_text(Some(ro_tip));
    }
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
        let core_c = Rc::clone(&core_state);
        let hk_custom_c = hotkey_custom_badge.clone();
        build_segmented(&hotkey_opts, TriggerHotkeyChoice::CtrlSpace, move |choice| {
            core_c.borrow_mut().trigger_keys = vec![choice.as_fcitx_key().to_string()];
            hk_custom_c.set_visible(false);
        })
    };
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
        let core_c = Rc::clone(&core_state);
        build_segmented(&share_opts, Fcitx5ShareInputState::Program, move |share| {
            core_c.borrow_mut().share_input_state = share;
        })
    };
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
    preedit_row.trailing.append(&preedit_sw);
    core_list.append(&preedit_row.root);

    let focus_info_row = build_list_row(
        None,
        tr(loc, "切换焦点显示输入法提示", "Show IM Info on Focus"),
        Some(tr(
            loc,
            "切换窗口或输入法时短暂提示当前方案名称",
            "Briefly show active input method tooltip on focus change",
        )),
        false,
    );
    let focus_info_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&focus_info_sw);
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
    if ro {
        save_core_btn.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&save_core_btn);
    core_save_row.trailing.append(&save_core_btn);
    core_list.append(&core_save_row.root);
    tier2_box.append(&core_list);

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
        let ui_c = Rc::clone(&ui_state);
        build_segmented(&orient_opts, false, move |vert| {
            ui_c.borrow_mut().vertical_candidate_list = vert;
        })
    };
    orient_row.trailing.append(&orient_seg.container);
    ui_list.append(&orient_row.root);

    let page_size_row = build_list_row(
        None,
        tr(loc, "每页候选词数量", "Candidates Per Page"),
        Some(tr(loc, "支持范围 3 至 10 个候选词", "Range 3 to 10 candidates")),
        false,
    );
    let page_size_adj = gtk4::Adjustment::new(7.0, 3.0, 10.0, 1.0, 1.0, 0.0);
    let page_size_spin = gtk4::SpinButton::new(Some(&page_size_adj), 1.0, 0);
    page_size_spin.set_width_chars(3);
    set_pointer(&page_size_spin);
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
    follow_theme_row.trailing.append(&follow_theme_sw);
    follow_theme_row.trailing.append(&theme_dd);
    ui_list.append(&follow_theme_row.root);

    let per_dpi_row = build_list_row(
        None,
        tr(loc, "每显示器独立 DPI", "Per-Screen DPI"),
        None,
        false,
    );
    let per_dpi_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&per_dpi_sw);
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
    if ro {
        save_ui_btn.set_tooltip_text(Some(ro_tip));
    }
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
            "在第二候选位补充云端长句联想结果",
            "Fetch cloud-assisted phrase suggestions as second candidate",
        )),
        false,
    );
    let cloud_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&cloud_sw);
    cloud_sw_row.trailing.append(&cloud_sw);
    pinyin_list.append(&cloud_sw_row.root);

    let cloud_backend_row = build_list_row(
        None,
        tr(loc, "云拼音服务商", "Cloud Backend"),
        None,
        false,
    );
    let backend_opts: [(CloudBackendChoice, &str, Option<&str>); 2] = [
        (
            CloudBackendChoice::Baidu,
            tr(loc, "百度云", "Baidu"),
            None,
        ),
        (
            CloudBackendChoice::Google,
            tr(loc, "谷歌云", "Google"),
            None,
        ),
    ];
    let cloud_backend_seg = {
        let py_c = Rc::clone(&pinyin_state);
        build_segmented(&backend_opts, CloudBackendChoice::Baidu, move |b| {
            py_c.borrow_mut().cloud_backend = b.as_fcitx_value().to_string();
        })
    };
    cloud_backend_row.trailing.append(&cloud_backend_seg.container);
    pinyin_list.append(&cloud_backend_row.root);

    let fuzzy_row = build_list_row(
        None,
        tr(loc, "启用模糊音容错", "Fuzzy Pinyin"),
        None,
        false,
    );
    let fuzzy_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&fuzzy_sw);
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
    predict_row.trailing.append(&predict_sw);
    pinyin_list.append(&predict_row.root);

    let emoji_row = build_list_row(
        None,
        tr(loc, "输入拼音时联想表情符号", "Emoji Suggestions"),
        None,
        false,
    );
    let emoji_sw = gtk4::Switch::builder()
        .active(true)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&emoji_sw);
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
    if ro {
        save_pinyin_btn.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&save_pinyin_btn);
    pinyin_save_row.trailing.append(&save_pinyin_btn);
    pinyin_list.append(&pinyin_save_row.root);
    tier2_box.append(&pinyin_list);

    // 5. Wayland & Electron Diagnostics
    tier2_box.append(&build_group_label(tr(
        loc,
        "Wayland 与跨框架应用输入协议诊断",
        "Wayland & Electron IME Diagnostics",
    )));
    let diag_list = build_list();

    let wayland_proto_row = build_list_row(
        Some("video-display-symbolic"),
        tr(loc, "Wayland 原生输入协议状态", "Wayland Native IME Protocol"),
        Some(tr(
            loc,
            "在 Niri 会话下原生桌面应用无需强制覆盖传统输入法变量",
            "Native Wayland apps use text-input-v3 directly without forcing GTK_IM_MODULE",
        )),
        false,
    );
    let wayland_proto_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    wayland_proto_badge.add_css_class("nd-badge");
    wayland_proto_row.trailing.append(&wayland_proto_badge);
    diag_list.append(&wayland_proto_row.root);

    let env_vars_row = build_list_row(
        None,
        tr(loc, "当前会话环境变量", "Session IM Environment"),
        Some("XMODIFIERS / GTK_IM_MODULE / QT_IM_MODULE"),
        false,
    );
    if let Some(ref sub) = env_vars_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let env_vars_val = gtk4::Label::new(Some("…"));
    env_vars_val.add_css_class("nd-caption");
    env_vars_val.add_css_class("nd-user-content");
    configure_ellipsize(&env_vars_val, 38);
    env_vars_row.trailing.append(&env_vars_val);
    diag_list.append(&env_vars_row.root);

    let electron_row = build_list_row(
        None,
        tr(
            loc,
            "为跨框架桌面应用启用 Wayland 输入法参数",
            "Enable Electron & Chromium Wayland IME Flags",
        ),
        Some("electron / chromium / chrome · --enable-wayland-ime"),
        false,
    );
    if let Some(ref sub) = electron_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let electron_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    if ro {
        electron_sw.set_sensitive(false);
        electron_sw.set_tooltip_text(Some(ro_tip));
    }
    set_pointer(&electron_sw);
    electron_row.trailing.append(&electron_sw);
    diag_list.append(&electron_row.root);

    tier2_box.append(&diag_list);
    body.append(&tier2_box);


    let ui = Fcitx5Ui {
        card, status_badge, refresh_btn, reload_btn, prefs_btn, hero_group_val, hero_pkg_badges,
        pinyin_tile_badge, pinyin_tile_btn, rime_tile_badge, rime_tile_btn, tier2_missing_hint,
        ims_rows_box, add_im_dd, add_im_btn, hotkey_custom_badge, hotkey_seg, share_seg,
        preedit_sw, focus_info_sw, active_default_sw, save_core_btn, orient_seg, page_size_spin,
        follow_theme_sw, theme_dd, per_dpi_sw, frac_scale_sw, tray_text_sw, save_ui_btn,
        pinyin_missing_list, pinyin_list, cloud_sw, cloud_backend_seg, fuzzy_sw, emoji_sw,
        predict_sw, save_pinyin_btn, wayland_proto_badge, env_vars_val, electron_sw,
        updating_ui, busy, current_state, core_state, ui_state, pinyin_state, theme_options,
        add_im_candidates, refresh_hook, ro,
    };
    let trigger_probe = wire_snapshot_and_probe(&ui, runtime, coord, loc);
    wire_tier1_actions(&ui, &trigger_probe, runtime, coord, loc);
    wire_tier2_actions(&ui, runtime, coord, loc);
    trigger_probe();
    ui.card
}
