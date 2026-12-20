//! Domain 1 Sub-tab 4 (`"identity"`) — System Identity, Hostname, NTP Sync & Dual Timezones
//! (`"appearance-timezone"`) and User Account, Login Shell (`chsh`) & `greetd` Greeter Wallpaper
//! Sync (`"appearance-user-account"`).
//!
//! - **Owns**:
//!   1. Card `"appearance-timezone"`: OS `os-release`, kernel release, arch, system locale,
//!      RFC-1123 hostname (`hostnamectl` via Polkit), NTP toggle (`timedatectl` via Polkit),
//!      independent OS vs status-bar/lockscreen IANA timezone controls, and 1-second live dual
//!      clock preview timer (auto-pauses when hidden/unmapped).
//!   2. Card `"appearance-user-account"`: Current user account, UID, group membership chips,
//!      `/etc/shells` login shell switcher (`chsh` via Polkit), and one-click `greetd` login
//!      screen wallpaper sync (auto-resolving active static/Workshop preview or file picker).
//! - **Does NOT own**: Theme presets (`themes_presets.rs`), rail/language/motion (`shell_layout.rs`),
//!   or fonts/icons/cursors/ecosystem sync (`fonts_sync.rs`).
//! - **Fault-isolation & safety boundaries**: Polkit actions confirm destructive changes where
//!   appropriate and skip mutations cleanly when `runtime.read_only_mode` is set.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    SystemOpsError, UserAccountInfo, WallpaperItem, WallpaperStateFile,
    probe_system_identity, probe_user_account_info, set_ntp_sync,
    set_system_hostname, set_user_login_shell_via_polkit, sync_wallpaper_to_greeter_via_polkit,
    validate_rfc1123_hostname,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, build_group_label, build_list, build_list_row,
    build_section_card, configure_ellipsize, confirm_destructive, make_pill_button,
    set_badge_state, set_pill_active, set_pointer,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

const QUICK_TIMEZONES: &[(&str, &str, &str)] = &[
    ("Asia/Shanghai", "中国上海", "Shanghai"),
    ("America/New_York", "美国纽约", "New York"),
    ("America/Los_Angeles", "美国洛杉矶", "Los Angeles"),
    ("Asia/Tokyo", "日本东京", "Tokyo"),
    ("Asia/Singapore", "新加坡", "Singapore"),
    ("Asia/Hong_Kong", "中国香港", "Hong Kong"),
    ("Europe/London", "英国伦敦", "London"),
    ("UTC", "协调世界时", "UTC"),
];

fn set_flow_children_unfocusable(flow: &gtk4::FlowBox) {
    let mut idx = 0;
    while let Some(child) = flow.child_at_index(idx) {
        child.set_focusable(false);
        idx += 1;
    }
}

pub(super) fn localized_timezone_label(tz_id: &str, loc: UiLocale) -> String {
    for &(iana, zh, en) in QUICK_TIMEZONES {
        if iana == tz_id {
            return match loc {
                UiLocale::ZhCn => format!("{zh} ({iana})"),
                UiLocale::EnUs => format!("{en} ({iana})"),
            };
        }
    }
    tz_id.to_string()
}

pub(super) fn format_live_clock_preview(tz_id: &str, loc: UiLocale) -> String {
    let tz = gtk4::glib::TimeZone::new(Some(tz_id));
    if let Ok(dt) = gtk4::glib::DateTime::now(&tz) {
        let (_, m, d) = dt.ymd();
        let hh = dt.hour();
        let mm = dt.minute();
        let ss = dt.second();
        let offset_secs = dt.utc_offset().as_seconds();
        let sign = if offset_secs >= 0 { '+' } else { '-' };
        let abs_secs = offset_secs.unsigned_abs();
        let off_h = abs_secs / 3600;
        let off_m = (abs_secs % 3600) / 60;
        let utc_str = if off_m == 0 {
            format!("UTC{sign}{off_h}")
        } else {
            format!("UTC{sign}{off_h}:{off_m:02}")
        };
        return match loc {
            UiLocale::ZhCn => format!("{hh:02}:{mm:02}:{ss:02} · {m:02}月{d:02}日 · {utc_str}"),
            UiLocale::EnUs => format!("{hh:02}:{mm:02}:{ss:02} · {m:02}-{d:02} · {utc_str}"),
        };
    }
    "--:--:--".to_string()
}

/// Build Card `"appearance-timezone"` for OS identity, hostname, NTP, and dual timezones.
pub(super) fn build_timezone_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (tz_card, tz_actions, tz_body) = build_section_card(
        tr(loc, "系统身份、主机名与时间同步", "System Identity, Hostname & Time Sync"),
        Some(tr(
            loc,
            "查看操作系统与内核架构标识、配置系统主机名与网络自动校时，并独立控制全局与状态栏时钟时区。",
            "Inspect OS and kernel identity, configure hostname and network time sync, and independently manage OS and status bar timezones.",
        )),
    );

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");

    let init_sys_tz = if !initial.system_timezone.trim().is_empty() {
        initial.system_timezone.trim().to_string()
    } else {
        "UTC".to_string()
    };
    let init_sync = initial.clock_sync_system_tz;
    let init_clock_tz = if !initial.clock_timezone.trim().is_empty() {
        initial.clock_timezone.trim().to_string()
    } else {
        init_sys_tz.clone()
    };

    let all_zones: Rc<Vec<String>> = Rc::new(if initial.available_timezones.is_empty() {
        QUICK_TIMEZONES.iter().map(|(z, _, _)| (*z).to_string()).collect()
    } else {
        initial.available_timezones.clone()
    });

    let active_sys_tz = Rc::new(RefCell::new(init_sys_tz.clone()));
    let selected_sys_tz = Rc::new(RefCell::new(init_sys_tz.clone()));
    let clock_sync_state = Rc::new(Cell::new(init_sync));
    let active_clock_tz = Rc::new(RefCell::new(init_clock_tz.clone()));
    let updating_ui = Rc::new(Cell::new(false));

    let mode_badge = gtk4::Label::new(Some(if init_sync {
        tr(loc, "时钟已同步系统", "Clock Synced")
    } else {
        tr(loc, "时钟独立显示", "Independent Clock")
    }));
    mode_badge.add_css_class("nd-badge");
    if init_sync {
        mode_badge.add_css_class("nd-badge-ok");
    }
    tz_actions.append(&mode_badge);

    // Universal System Identity strip (`.nd-inset`) + Hostname & NTP Sync list (`.nd-list`)
    let id_inset = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    id_inset.add_css_class("nd-inset");

    let id_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_id_cell = |cap_txt: &str, init_val: &str, mono: bool| -> (gtk4::Box, gtk4::Label) {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nd-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some(init_val));
        val.add_css_class(if mono { "nd-metric-sm" } else { "nd-row-title" });
        val.add_css_class("nd-user-content");
        val.set_halign(gtk4::Align::Start);
        configure_ellipsize(&val, 28);
        cell.append(&cap);
        cell.append(&val);
        (cell, val)
    };

    let (os_cell, os_val_lbl) = make_id_cell(tr(loc, "操作系统", "Operating System"), "…", false);
    let (kern_cell, kern_val_lbl) = make_id_cell(tr(loc, "内核版本", "Kernel Release"), "…", true);
    let (arch_cell, arch_val_lbl) =
        make_id_cell(tr(loc, "系统架构", "Architecture"), std::env::consts::ARCH, true);
    let (loc_cell, sys_loc_val_lbl) =
        make_id_cell(tr(loc, "系统区域设置", "System Locale"), "…", true);

    id_grid.attach(&os_cell, 0, 0, 1, 1);
    id_grid.attach(&kern_cell, 1, 0, 1, 1);
    id_grid.attach(&arch_cell, 2, 0, 1, 1);
    id_grid.attach(&loc_cell, 3, 0, 1, 1);
    id_inset.append(&id_grid);
    tz_body.append(&id_inset);

    let identity_list = build_list();

    let host_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    host_row.add_css_class("nd-row");
    host_row.set_hexpand(true);
    let host_lbl = gtk4::Label::new(Some(tr(loc, "系统主机名", "System Hostname")));
    host_lbl.add_css_class("nd-row-title");
    host_lbl.set_halign(gtk4::Align::Start);
    let host_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入主机名（仅限字母、数字与连字符）",
            "Enter hostname (letters, digits, hyphens)",
        ))
        .hexpand(true)
        .build();
    host_entry.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        host_lbl.upcast_ref(),
    ])]);
    host_entry.set_tooltip_text(Some(tr(
        loc,
        "主机名长度 1 到 63 个字符，仅允许字母、数字与连字符且不可首尾使用连字符",
        "Hostname must be 1–63 characters of ASCII letters, digits, or hyphens (no leading/trailing hyphen)",
    )));

    let apply_host_btn = gtk4::Button::with_label(tr(loc, "应用主机名", "Apply Hostname"));
    apply_host_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_host_btn);
    if runtime.read_only_mode {
        host_entry.set_sensitive(false);
        apply_host_btn.set_sensitive(false);
        host_entry.set_tooltip_text(Some(ro_tip));
        apply_host_btn.set_tooltip_text(Some(ro_tip));
    }
    host_row.append(&host_lbl);
    host_row.append(&host_entry);
    host_row.append(&apply_host_btn);
    identity_list.append(&host_row);

    let ntp_lr = build_list_row(
        None,
        tr(loc, "网络自动校时 (NTP)", "Network Time Sync (NTP)"),
        Some(tr(
            loc,
            "开启后系统将自动与网络时间服务器同步校准时钟",
            "Automatically synchronize the OS clock with network time servers",
        )),
        false,
    );
    if let Some(ref sub) = ntp_lr.subtitle {
        sub.set_wrap(true);
    }

    let ntp_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    ntp_badge.add_css_class("nd-badge");
    ntp_badge.set_valign(gtk4::Align::Center);

    let ntp_switch = gtk4::Switch::builder()
        .active(false)
        .sensitive(false)
        .valign(gtk4::Align::Center)
        .build();
    ntp_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        ntp_lr.title.upcast_ref(),
    ])]);
    ntp_switch.set_tooltip_text(Some(if runtime.read_only_mode {
        ro_tip
    } else {
        tr(
            loc,
            "启用或停用系统网络自动校时",
            "Enable or disable OS network time synchronization",
        )
    }));
    set_pointer(&ntp_switch);

    ntp_lr.trailing.append(&ntp_badge);
    ntp_lr.trailing.append(&ntp_switch);
    identity_list.append(&ntp_lr.root);
    tz_body.append(&identity_list);

    // Live Dual-Clock Preview Grid (`.nd-inset`)
    let preview_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let sys_preview = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    sys_preview.add_css_class("nd-inset");
    let sys_p_title = gtk4::Label::new(Some(tr(
        loc,
        "系统全局时间（浏览器与应用）",
        "OS System Time (Browsers & Apps)",
    )));
    sys_p_title.add_css_class("nd-caption");
    sys_p_title.set_halign(gtk4::Align::Start);
    let sys_p_time = gtk4::Label::new(Some(&format_live_clock_preview(&init_sys_tz, loc)));
    sys_p_time.add_css_class("nd-row-title");
    sys_p_time.add_css_class("nd-tabular");
    sys_p_time.set_halign(gtk4::Align::Start);
    let sys_p_tz = gtk4::Label::new(Some(&localized_timezone_label(&init_sys_tz, loc)));
    sys_p_tz.add_css_class("nd-caption");
    sys_p_tz.set_halign(gtk4::Align::Start);
    sys_preview.append(&sys_p_title);
    sys_preview.append(&sys_p_time);
    sys_preview.append(&sys_p_tz);

    let bar_preview = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    bar_preview.add_css_class("nd-inset");
    let bar_p_title = gtk4::Label::new(Some(tr(
        loc,
        "状态栏、日历与锁屏显示时间",
        "Status Bar, Calendar & Lockscreen Time",
    )));
    bar_p_title.add_css_class("nd-caption");
    bar_p_title.set_halign(gtk4::Align::Start);
    let init_eff_bar_tz = if init_sync { &init_sys_tz } else { &init_clock_tz };
    let bar_p_time = gtk4::Label::new(Some(&format_live_clock_preview(init_eff_bar_tz, loc)));
    bar_p_time.add_css_class("nd-row-title");
    bar_p_time.add_css_class("nd-tabular");
    bar_p_time.set_halign(gtk4::Align::Start);
    let bar_p_tz = gtk4::Label::new(Some(&if init_sync {
        match loc {
            UiLocale::ZhCn => format!("跟随系统（{}）", localized_timezone_label(&init_sys_tz, loc)),
            UiLocale::EnUs => format!("Synced ({})", localized_timezone_label(&init_sys_tz, loc)),
        }
    } else {
        localized_timezone_label(&init_clock_tz, loc)
    }));
    bar_p_tz.add_css_class("nd-caption");
    bar_p_tz.set_halign(gtk4::Align::Start);
    bar_preview.append(&bar_p_title);
    bar_preview.append(&bar_p_time);
    bar_preview.append(&bar_p_tz);

    preview_grid.attach(&sys_preview, 0, 0, 1, 1);
    preview_grid.attach(&bar_preview, 1, 0, 1, 1);
    tz_body.append(&preview_grid);

    // Dual Timezone Controls in one hairline-grouped `.nd-list`
    tz_body.append(&build_group_label(tr(loc, "时区配置", "Timezone Controls")));
    let tz_list = build_list();

    // Row A: OS System Timezone Selector
    let sys_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    sys_pane.add_css_class("nd-row");

    let sys_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sys_lbl = gtk4::Label::new(Some(tr(
        loc,
        "系统全局时区",
        "System Global Timezone",
    )));
    sys_lbl.add_css_class("nd-row-title");
    sys_lbl.set_halign(gtk4::Align::Start);
    sys_lbl.set_hexpand(true);

    let apply_sys_btn = gtk4::Button::with_label(tr(
        loc,
        "应用系统时区",
        "Apply System Timezone",
    ));
    apply_sys_btn.add_css_class("nd-action-primary");
    set_pointer(&apply_sys_btn);
    sys_hdr.append(&sys_lbl);
    sys_hdr.append(&apply_sys_btn);
    sys_pane.append(&sys_hdr);

    let sys_pills_flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    let sys_pill_buttons: Rc<RefCell<Vec<(&'static str, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for &(iana, zh, en) in QUICK_TIMEZONES {
        let btn = make_pill_button(tr(loc, zh, en), init_sys_tz == iana);
        sys_pills_flow.insert(&btn, -1);
        sys_pill_buttons.borrow_mut().push((iana, btn));
    }
    set_flow_children_unfocusable(&sys_pills_flow);
    sys_pane.append(&sys_pills_flow);

    let sys_drop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sys_drop_lbl = gtk4::Label::new(Some(tr(loc, "完整时区列表：", "All Timezones:")));
    sys_drop_lbl.add_css_class("nd-caption");
    let zone_strs: Vec<&str> = all_zones.iter().map(String::as_str).collect();
    let sys_model = gtk4::StringList::new(&zone_strs);
    let sys_expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let sys_dropdown = gtk4::DropDown::new(Some(sys_model), Some(sys_expr));
    sys_dropdown.set_enable_search(true);
    sys_dropdown.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    sys_dropdown.set_hexpand(true);
    sys_dropdown.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        sys_drop_lbl.upcast_ref(),
    ])]);
    sys_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择全局系统时区 (需要 Polkit 鉴权)",
        "Select OS system timezone (requires Polkit authentication)",
    )));
    set_pointer(&sys_dropdown);
    if let Some(pos) = all_zones.iter().position(|z| z == &init_sys_tz) {
        sys_dropdown.set_selected(pos as u32);
    }
    sys_drop_row.append(&sys_drop_lbl);
    sys_drop_row.append(&sys_dropdown);
    sys_pane.append(&sys_drop_row);
    tz_list.append(&sys_pane);

    // Row B: Status Bar & Lockscreen Display Timezone
    let bar_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    bar_pane.add_css_class("nd-row");

    let bar_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let bar_hdr_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    bar_hdr_col.set_hexpand(true);
    let bar_lbl = gtk4::Label::new(Some(tr(
        loc,
        "状态栏时钟与系统时区同步",
        "Sync Status Bar Clock with System Timezone",
    )));
    bar_lbl.add_css_class("nd-row-title");
    bar_lbl.set_halign(gtk4::Align::Start);
    let bar_sub = gtk4::Label::new(Some(tr(
        loc,
        "关闭后可手动指定状态栏、日历与锁屏的显示时区，不影响浏览器和应用的系统时区。",
        "Disable to manually choose a display timezone for the status bar, calendar, and lockscreen without affecting browsers.",
    )));
    bar_sub.add_css_class("nd-caption");
    bar_sub.set_halign(gtk4::Align::Start);
    bar_sub.set_wrap(true);
    bar_hdr_col.append(&bar_lbl);
    bar_hdr_col.append(&bar_sub);

    let sync_switch = gtk4::Switch::builder()
        .active(init_sync)
        .valign(gtk4::Align::Center)
        .build();
    sync_switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bar_lbl.upcast_ref(),
    ])]);
    sync_switch.set_tooltip_text(Some(tr(
        loc,
        "开启时状态栏与锁屏时钟自动跟随系统时区",
        "Sync status bar and lockscreen clock with system timezone",
    )));
    set_pointer(&sync_switch);
    bar_hdr.append(&bar_hdr_col);
    bar_hdr.append(&sync_switch);
    bar_pane.append(&bar_hdr);

    let manual_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    manual_box.set_sensitive(!init_sync);

    let bar_pills_flow = gtk4::FlowBox::builder()
        .max_children_per_line(4)
        .min_children_per_line(2)
        .selection_mode(gtk4::SelectionMode::None)
        .column_spacing(6)
        .row_spacing(6)
        .hexpand(true)
        .build();
    let bar_pill_buttons: Rc<RefCell<Vec<(&'static str, gtk4::Button)>>> =
        Rc::new(RefCell::new(Vec::new()));
    for &(iana, zh, en) in QUICK_TIMEZONES {
        let btn = make_pill_button(tr(loc, zh, en), init_clock_tz == iana);
        bar_pills_flow.insert(&btn, -1);
        bar_pill_buttons.borrow_mut().push((iana, btn));
    }
    set_flow_children_unfocusable(&bar_pills_flow);
    manual_box.append(&bar_pills_flow);

    let bar_drop_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let bar_drop_lbl = gtk4::Label::new(Some(tr(
        loc,
        "手动选择时钟时区：",
        "Manual Clock Timezone:",
    )));
    bar_drop_lbl.add_css_class("nd-caption");
    let bar_model = gtk4::StringList::new(&zone_strs);
    let bar_expr = gtk4::PropertyExpression::new(
        gtk4::StringObject::static_type(),
        gtk4::Expression::NONE,
        "string",
    );
    let bar_dropdown = gtk4::DropDown::new(Some(bar_model), Some(bar_expr));
    bar_dropdown.set_enable_search(true);
    bar_dropdown.set_search_match_mode(gtk4::StringFilterMatchMode::Substring);
    bar_dropdown.set_hexpand(true);
    bar_dropdown.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        bar_drop_lbl.upcast_ref(),
    ])]);
    bar_dropdown.set_tooltip_text(Some(tr(
        loc,
        "手动指定状态栏与锁屏显示时区",
        "Manually choose display timezone for status bar and lockscreen",
    )));
    set_pointer(&bar_dropdown);
    if let Some(pos) = all_zones.iter().position(|z| z == &init_clock_tz) {
        bar_dropdown.set_selected(pos as u32);
    }
    bar_drop_row.append(&bar_drop_lbl);
    bar_drop_row.append(&bar_dropdown);
    manual_box.append(&bar_drop_row);
    bar_pane.append(&manual_box);
    tz_list.append(&bar_pane);
    tz_body.append(&tz_list);

    let tz_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "更改主机名、网络自动校时或系统时区将弹出系统鉴权窗口；状态栏时钟时区即时生效。",
        "Changing hostname, network time sync, or OS timezone requests Polkit authentication; status bar clock updates apply immediately.",
    )));
    tz_status_lbl.add_css_class("nd-caption");
    tz_status_lbl.set_halign(gtk4::Align::Start);
    tz_status_lbl.set_wrap(true);
    tz_body.append(&tz_status_lbl);

    let updating_ntp_ui = Rc::new(Cell::new(false));
    let ntp_available = Rc::new(Cell::new(false));
    let apply_ntp_badge = {
        let badge_w = ntp_badge;
        move |enabled: Option<bool>, synced: Option<bool>| match (enabled, synced) {
            (Some(true), Some(true)) => {
                set_badge_state(&badge_w, BadgeKind::Ok, tr(loc, "已同步", "Synchronized"));
            }
            (Some(true), _) => {
                set_badge_state(&badge_w, BadgeKind::Accent, tr(loc, "已开启", "Enabled"));
            }
            (Some(false), _) => {
                set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "已关闭", "Disabled"));
            }
            (None, _) => {
                set_badge_state(&badge_w, BadgeKind::Warn, tr(loc, "不可用", "Unavailable"));
            }
        }
    };

    {
        let os_lbl = os_val_lbl;
        let kern_lbl = kern_val_lbl;
        let arch_lbl = arch_val_lbl;
        let loc_lbl = sys_loc_val_lbl;
        let host_e = host_entry.clone();
        let sw_w = ntp_switch.clone();
        let guard_w = Rc::clone(&updating_ntp_ui);
        let avail_w = Rc::clone(&ntp_available);
        let badge_fn = apply_ntp_badge.clone();
        let ro = runtime.read_only_mode;

        coord.spawn_scoped(
            runtime,
            async move { probe_system_identity().await },
            move |info| {
                os_lbl.set_text(&info.os_pretty_name);
                kern_lbl.set_text(&info.kernel_release);
                arch_lbl.set_text(&info.arch);
                loc_lbl.set_text(&info.system_locale);
                if host_e.text().trim().is_empty() {
                    host_e.set_text(&info.hostname);
                }
                badge_fn(info.ntp_enabled, info.ntp_synchronized);
                if let Some(enabled) = info.ntp_enabled {
                    avail_w.set(true);
                    guard_w.set(true);
                    sw_w.set_active(enabled);
                    sw_w.set_state(enabled);
                    guard_w.set(false);
                    sw_w.set_sensitive(!ro);
                } else {
                    avail_w.set(false);
                    sw_w.set_sensitive(false);
                    if !ro {
                        sw_w.set_tooltip_text(Some(tr(
                            loc,
                            "当前系统未启用可检测的网络时间同步服务",
                            "No supported network time sync service detected on this host",
                        )));
                    }
                }
            },
        );
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let guard_ref = Rc::clone(&updating_ntp_ui);
        let avail_ref = Rc::clone(&ntp_available);
        let st_lbl = tz_status_lbl.clone();
        let badge_fn = apply_ntp_badge;

        ntp_switch.connect_state_set(move |sw, want| {
            if guard_ref.get() {
                return glib::Propagation::Proceed;
            }
            if rt.read_only_mode || !avail_ref.get() {
                return glib::Propagation::Stop;
            }

            sw.set_sensitive(false);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在请求鉴权并切换网络自动校时…",
                "Requesting authentication to toggle network time sync…",
            ));

            let sw_done = sw.clone();
            let guard_done = Rc::clone(&guard_ref);
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            let rt_done = rt.clone();
            let badge_done = badge_fn.clone();

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = set_ntp_sync(want)
                        .await
                        .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                    let info = probe_system_identity().await;
                    (res, info)
                },
                move |(res, info)| {
                    sw_done.set_sensitive(!rt_done.read_only_mode);
                    let effective = info.ntp_enabled.unwrap_or(match res {
                        Ok(()) => want,
                        Err(_) => !want,
                    });
                    guard_done.set(true);
                    sw_done.set_active(effective);
                    sw_done.set_state(effective);
                    guard_done.set(false);
                    badge_done(info.ntp_enabled, info.ntp_synchronized);

                    match res {
                        Ok(()) => {
                            st_done.remove_css_class("error");
                            let msg = if effective {
                                tr(
                                    loc,
                                    "已开启系统网络自动校时。",
                                    "Enabled system network time synchronization.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已关闭系统网络自动校时。",
                                    "Disabled system network time synchronization.",
                                )
                            };
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(true) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，网络校时设置保持不变。",
                                "Polkit authorization cancelled; network time sync unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err(false) => {
                            st_done.add_css_class("error");
                            let msg = tr(
                                loc,
                                "切换网络自动校时失败，请检查系统时间服务状态。",
                                "Failed updating network time synchronization setting.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                    }
                },
            );
            glib::Propagation::Stop
        });
    }

    {
        let btn_act = apply_host_btn.clone();
        host_entry.connect_activate(move |_| {
            if btn_act.is_sensitive() {
                btn_act.emit_clicked();
            }
        });
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let host_e = host_entry;
        let st_lbl = tz_status_lbl.clone();

        apply_host_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                st_lbl.set_text(tr(
                    loc,
                    "预览模式：已跳过主机名变更。",
                    "Preview mode: skipped hostname change.",
                ));
                return;
            }
            host_e.remove_css_class("error");
            let clean = match validate_rfc1123_hostname(&host_e.text()) {
                Ok(h) => h,
                Err(_) => {
                    host_e.add_css_class("error");
                    st_lbl.add_css_class("error");
                    let msg = tr(
                        loc,
                        "主机名格式无效：长度须为 1 至 63 个字符，仅允许字母、数字与连字符且不可首尾使用连字符。",
                        "Invalid hostname: use 1–63 ASCII letters, digits, or hyphens with no leading or trailing hyphen.",
                    );
                    st_lbl.set_text(msg);
                    coord_c.toast(msg);
                    return;
                }
            };

            let body = match loc {
                UiLocale::ZhCn => {
                    format!("即将通过系统鉴权将本机主机名更改为 “{clean}”。是否继续？")
                }
                UiLocale::EnUs => {
                    format!("Change system hostname to \"{clean}\" via Polkit authentication?")
                }
            };

            let btn_w = btn.clone();
            let rt_w = rt.clone();
            let coord_w = coord_c.clone();
            let host_w = host_e.clone();
            let st_w = st_lbl.clone();
            let clean_w = clean;

            confirm_destructive(
                Some(btn),
                tr(loc, "更改系统主机名", "Change System Hostname"),
                &body,
                tr(loc, "鉴权并应用", "Authorize & Apply"),
                move || {
                    btn_w.set_sensitive(false);
                    st_w.remove_css_class("error");
                    st_w.set_text(tr(
                        loc,
                        "正在请求系统鉴权并更新主机名…",
                        "Requesting authentication to update system hostname…",
                    ));

                    let btn_done = btn_w.clone();
                    let rt_done = rt_w.clone();
                    let coord_done = coord_w.clone();
                    let host_done = host_w.clone();
                    let st_done = st_w.clone();
                    let clean_bg = clean_w.clone();

                    coord_w.spawn_scoped(
                        &rt_w,
                        async move {
                            let res = set_system_hostname(&clean_bg)
                                .await
                                .map_err(|e| matches!(e, SystemOpsError::PermissionDenied(_)));
                            let info = probe_system_identity().await;
                            (res, info)
                        },
                        move |(res, info)| {
                            btn_done.set_sensitive(!rt_done.read_only_mode);
                            host_done.set_text(&info.hostname);
                            match res {
                                Ok(()) => {
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "系统主机名已更新生效。",
                                        "System hostname updated.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(true) => {
                                    st_done.remove_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "已取消管理员鉴权，系统主机名保持不变。",
                                        "Polkit authorization cancelled; hostname unchanged.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                                Err(false) => {
                                    st_done.add_css_class("error");
                                    let msg = tr(
                                        loc,
                                        "更改系统主机名失败，请检查系统服务或权限设置。",
                                        "Failed updating system hostname.",
                                    );
                                    st_done.set_text(msg);
                                    coord_done.toast(msg);
                                }
                            }
                        },
                    );
                },
            );
        });
    }

    let refresh_previews: Rc<dyn Fn()> = {
        let sys_tz_ref = Rc::clone(&active_sys_tz);
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_tz_ref = Rc::clone(&active_clock_tz);
        let sys_t = sys_p_time;
        let sys_l = sys_p_tz;
        let bar_t = bar_p_time;
        let bar_l = bar_p_tz;
        let badge = mode_badge;
        Rc::new(move || {
            let sys = sys_tz_ref.borrow().clone();
            let synced = sync_ref.get();
            let clk = clk_tz_ref.borrow().clone();
            let eff_bar = if synced { sys.as_str() } else { clk.as_str() };
            sys_t.set_text(&format_live_clock_preview(&sys, loc));
            sys_l.set_text(&localized_timezone_label(&sys, loc));
            bar_t.set_text(&format_live_clock_preview(eff_bar, loc));
            bar_l.set_text(&if synced {
                match loc {
                    UiLocale::ZhCn => format!("跟随系统（{}）", localized_timezone_label(&sys, loc)),
                    UiLocale::EnUs => format!("Synced ({})", localized_timezone_label(&sys, loc)),
                }
            } else {
                localized_timezone_label(&clk, loc)
            });
            badge.set_text(if synced {
                tr(loc, "时钟已同步系统", "Clock Synced")
            } else {
                tr(loc, "时钟独立显示", "Independent Clock")
            });
            if synced {
                badge.add_css_class("nd-badge-ok");
            } else {
                badge.remove_css_class("nd-badge-ok");
            }
        })
    };

    {
        let card_weak = tz_card.downgrade();
        let refresh = Rc::clone(&refresh_previews);
        gtk4::glib::timeout_add_seconds_local(1, move || {
            let Some(card) = card_weak.upgrade() else {
                return gtk4::glib::ControlFlow::Break;
            };
            if card.is_mapped() {
                refresh();
            }
            gtk4::glib::ControlFlow::Continue
        });
    }

    for &(iana, _, _) in QUICK_TIMEZONES {
        if let Some((_, btn)) = sys_pill_buttons
            .borrow()
            .iter()
            .find(|(z, _)| *z == iana)
            .cloned()
        {
            let sel_sys = Rc::clone(&selected_sys_tz);
            let pills = Rc::clone(&sys_pill_buttons);
            let zones = Rc::clone(&all_zones);
            let dd = sys_dropdown.clone();
            let guard = Rc::clone(&updating_ui);
            btn.connect_clicked(move |_| {
                *sel_sys.borrow_mut() = iana.to_string();
                guard.set(true);
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == iana);
                }
                if let Some(pos) = zones.iter().position(|z| z == iana) {
                    dd.set_selected(pos as u32);
                }
                guard.set(false);
            });
        }
    }

    {
        let sel_sys = Rc::clone(&selected_sys_tz);
        let pills = Rc::clone(&sys_pill_buttons);
        let zones = Rc::clone(&all_zones);
        let guard = Rc::clone(&updating_ui);
        sys_dropdown.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(tz) = zones.get(idx) {
                *sel_sys.borrow_mut() = tz.clone();
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == tz.as_str());
                }
            }
        });
    }

    {
        let rt = runtime.clone();
        let sel_sys = Rc::clone(&selected_sys_tz);
        let act_sys = Rc::clone(&active_sys_tz);
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let st_lbl = tz_status_lbl.clone();
        let refresh = Rc::clone(&refresh_previews);
        let apply_btn_ref = apply_sys_btn.clone();
        apply_sys_btn.connect_clicked(move |_| {
            if rt.read_only_mode {
                st_lbl.set_text(tr(
                    loc,
                    "预览模式：已跳过系统时区变更。",
                    "Preview mode: skipped system timezone change.",
                ));
                return;
            }
            let target = sel_sys.borrow().clone();
            let synced = sync_ref.get();
            let clk = if synced {
                None
            } else {
                Some(clk_ref.borrow().clone())
            };
            apply_btn_ref.set_sensitive(false);
            st_lbl.set_text(tr(
                loc,
                "正在请求鉴权并更新系统时区...",
                "Requesting authentication to update system timezone...",
            ));
            let act_done = Rc::clone(&act_sys);
            let st_done = st_lbl.clone();
            let ref_done = Rc::clone(&refresh);
            let btn_done = apply_btn_ref.clone();
            rt.apply_system_timezone_async(target, synced, clk, move |res| {
                btn_done.set_sensitive(true);
                match res {
                    Ok(live_tz) => {
                        *act_done.borrow_mut() = live_tz.clone();
                        ref_done();
                        let label = localized_timezone_label(&live_tz, loc);
                        st_done.set_text(&match loc {
                            UiLocale::ZhCn => {
                                format!("系统时区已更新为 {label}；重启浏览器后网页即可读取新时区。")
                            }
                            UiLocale::EnUs => {
                                format!("System timezone updated to {label}; restart browsers for web pages to pick it up.")
                            }
                        });
                    }
                    Err(err) => {
                        st_done.set_text(&match loc {
                            UiLocale::ZhCn => {
                                format!("系统时区切换未完成（可能已取消鉴权）：{err}")
                            }
                            UiLocale::EnUs => {
                                format!("System timezone update failed or canceled: {err}")
                            }
                        });
                    }
                }
            });
        });
    }

    {
        let rt = runtime.clone();
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let m_box = manual_box;
        let st_lbl = tz_status_lbl.clone();
        let refresh = Rc::clone(&refresh_previews);
        sync_switch.connect_state_set(move |_sw, synced| {
            sync_ref.set(synced);
            m_box.set_sensitive(!synced);
            let clk = clk_ref.borrow().clone();
            rt.persist_and_broadcast_clock_timezone(synced, if synced { None } else { Some(clk.clone()) });
            refresh();
            st_lbl.set_text(&if synced {
                tr(
                    loc,
                    "状态栏、日历与锁屏时钟已恢复与系统时区同步。",
                    "Status bar, calendar, and lockscreen clock synced with system timezone.",
                )
                .to_string()
            } else {
                let label = localized_timezone_label(&clk, loc);
                match loc {
                    UiLocale::ZhCn => format!("状态栏、日历与锁屏时钟已切换为独立显示：{label}。"),
                    UiLocale::EnUs => format!("Status bar, calendar, and lockscreen clock set independently to {label}."),
                }
            });
            gtk4::glib::Propagation::Proceed
        });
    }

    for &(iana, _, _) in QUICK_TIMEZONES {
        if let Some((_, btn)) = bar_pill_buttons
            .borrow()
            .iter()
            .find(|(z, _)| *z == iana)
            .cloned()
        {
            let rt = runtime.clone();
            let sync_ref = Rc::clone(&clock_sync_state);
            let clk_ref = Rc::clone(&active_clock_tz);
            let pills = Rc::clone(&bar_pill_buttons);
            let zones = Rc::clone(&all_zones);
            let dd = bar_dropdown.clone();
            let guard = Rc::clone(&updating_ui);
            let st_lbl = tz_status_lbl.clone();
            let refresh = Rc::clone(&refresh_previews);
            btn.connect_clicked(move |_| {
                *clk_ref.borrow_mut() = iana.to_string();
                guard.set(true);
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == iana);
                }
                if let Some(pos) = zones.iter().position(|z| z == iana) {
                    dd.set_selected(pos as u32);
                }
                guard.set(false);
                if !sync_ref.get() {
                    rt.persist_and_broadcast_clock_timezone(false, Some(iana.to_string()));
                    refresh();
                    let label = localized_timezone_label(iana, loc);
                    st_lbl.set_text(&match loc {
                        UiLocale::ZhCn => format!("状态栏时钟已即时切换为：{label}。"),
                        UiLocale::EnUs => format!("Status bar clock updated live to {label}."),
                    });
                }
            });
        }
    }

    {
        let rt = runtime.clone();
        let sync_ref = Rc::clone(&clock_sync_state);
        let clk_ref = Rc::clone(&active_clock_tz);
        let pills = Rc::clone(&bar_pill_buttons);
        let zones = Rc::clone(&all_zones);
        let guard = Rc::clone(&updating_ui);
        let st_lbl = tz_status_lbl;
        let refresh = Rc::clone(&refresh_previews);
        bar_dropdown.connect_selected_notify(move |dd| {
            if guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            if let Some(tz) = zones.get(idx) {
                *clk_ref.borrow_mut() = tz.clone();
                for (z, b) in pills.borrow().iter() {
                    set_pill_active(b, *z == tz.as_str());
                }
                if !sync_ref.get() {
                    rt.persist_and_broadcast_clock_timezone(false, Some(tz.clone()));
                    refresh();
                    let label = localized_timezone_label(tz, loc);
                    st_lbl.set_text(&match loc {
                        UiLocale::ZhCn => format!("状态栏时钟已即时切换为：{label}。"),
                        UiLocale::EnUs => format!("Status bar clock updated live to {label}."),
                    });
                }
            }
        });
    }

    tz_card
}

fn is_supported_greeter_image_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

pub(super) fn resolve_active_greeter_wallpaper_image(
    state: &WallpaperStateFile,
    library_items: &[WallpaperItem],
) -> Option<PathBuf> {
    let sel = state.selection.as_ref()?;
    let raw_path = sel.path.trim();
    if !raw_path.is_empty() {
        let direct = Path::new(raw_path);
        if is_supported_greeter_image_file(direct) {
            return Some(direct.to_path_buf());
        }
    }

    if let Some(item) = library_items.iter().find(|item| {
        (!raw_path.is_empty() && item.canonical_key == raw_path)
            || (!raw_path.is_empty() && item.media_path == Path::new(raw_path))
    }) && let Some(preview) = item.effective_preview_image()
        && is_supported_greeter_image_file(preview)
    {
        return Some(preview.to_path_buf());
    }

    if let Some(ref fb) = sel.fallback {
        let fb_path = Path::new(fb.trim());
        if is_supported_greeter_image_file(fb_path) {
            return Some(fb_path.to_path_buf());
        }
    }

    if !raw_path.is_empty() {
        let dir = Path::new(raw_path);
        if dir.is_dir() {
            let project_json = dir.join("project.json");
            if let Ok(raw_json) = std::fs::read_to_string(&project_json)
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(
                    raw_json.strip_prefix('\u{feff}').unwrap_or(&raw_json),
                )
                && let Some(prev_rel) = val.get("preview").and_then(|v| v.as_str())
            {
                let rel = Path::new(prev_rel.trim());
                if !rel.is_absolute()
                    && !rel
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    let cand = dir.join(rel);
                    if is_supported_greeter_image_file(&cand) {
                        return Some(cand);
                    }
                }
            }
            for fallback_name in ["preview.jpg", "preview.png", "preview.webp", "preview.jpeg"] {
                let cand = dir.join(fallback_name);
                if is_supported_greeter_image_file(&cand) {
                    return Some(cand);
                }
            }
        }
    }

    None
}

fn format_shell_display_label(shell_path: &str) -> String {
    let base = Path::new(shell_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(shell_path);
    match base {
        "fish" => format!("Fish ({shell_path})"),
        "bash" => format!("Bash ({shell_path})"),
        "zsh" => format!("Zsh ({shell_path})"),
        _ => shell_path.to_string(),
    }
}

fn clear_box_children_flow(flow: &gtk4::FlowBox) {
    while let Some(child) = flow.first_child() {
        flow.remove(&child);
    }
}

/// Build Card `"appearance-user-account"` for user account info, login shell `chsh`, and
/// `greetd` login screen wallpaper sync.
pub(super) fn build_user_account_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "账户、登录终端与登录界面壁纸",
            "User Account, Login Shell & Greeter Wallpaper",
        ),
        Some(tr(
            loc,
            "查看当前账户身份与用户组权限，切换默认登录终端，并将桌面壁纸或本地图片一键同步至 greetd 登录界面。",
            "Inspect current user identity and group memberships, switch your default login shell, and sync wallpaper to the greetd login screen.",
        )),
    );

    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let role_badge = gtk4::Label::new(Some(tr(loc, "读取中…", "Loading...")));
    role_badge.add_css_class("nd-badge");
    actions.append(&role_badge);

    // 1. Account identity & groups inset strip
    let id_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    id_pane.add_css_class("nd-inset");

    let id_grid = gtk4::Grid::builder()
        .column_spacing(12)
        .row_spacing(6)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let make_cell = |cap_txt: &str| -> (gtk4::Box, gtk4::Label) {
        let cell = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
        let cap = gtk4::Label::new(Some(cap_txt));
        cap.add_css_class("nd-caption");
        cap.set_halign(gtk4::Align::Start);
        let val = gtk4::Label::new(Some("…"));
        val.add_css_class("nd-metric-sm");
        val.add_css_class("nd-user-content");
        val.set_halign(gtk4::Align::Start);
        configure_ellipsize(&val, 28);
        cell.append(&cap);
        cell.append(&val);
        (cell, val)
    };

    let (user_cell, user_val_lbl) = make_cell(tr(loc, "当前账户", "Username"));
    let (uid_cell, uid_val_lbl) = make_cell(tr(loc, "用户 UID", "User UID"));
    let (shell_cell, shell_val_lbl) = make_cell(tr(loc, "当前登录终端", "Current Login Shell"));
    id_grid.attach(&user_cell, 0, 0, 1, 1);
    id_grid.attach(&uid_cell, 1, 0, 1, 1);
    id_grid.attach(&shell_cell, 2, 0, 1, 1);
    id_pane.append(&id_grid);

    let groups_hdr = gtk4::Label::new(Some(tr(loc, "所属用户组：", "Group Memberships:")));
    groups_hdr.add_css_class("nd-caption");
    groups_hdr.set_halign(gtk4::Align::Start);

    let groups_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .min_children_per_line(2)
        .max_children_per_line(10)
        .column_spacing(6)
        .row_spacing(6)
        .homogeneous(false)
        .hexpand(true)
        .build();

    let groups_row = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    groups_row.append(&groups_hdr);
    groups_row.append(&groups_flow);
    id_pane.append(&groups_row);
    body.append(&id_pane);

    // 2. Login Shell & greetd Greeter Wallpaper Sync in one hairline `.nd-list`
    let account_list = build_list();

    let shell_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    shell_pane.add_css_class("nd-row");

    let shell_title = gtk4::Label::new(Some(tr(loc, "默认登录终端切换", "Default Login Shell")));
    shell_title.add_css_class("nd-row-title");
    shell_title.set_halign(gtk4::Align::Start);
    let shell_sub = gtk4::Label::new(Some(tr(
        loc,
        "从 /etc/shells 已注册的合法终端中选择 Fish、Bash 或 Zsh，修改后将在下次登录会话生效。",
        "Choose Fish, Bash, Zsh, or any shell listed in /etc/shells; takes effect on your next login session.",
    )));
    shell_sub.add_css_class("nd-caption");
    shell_sub.set_halign(gtk4::Align::Start);
    shell_sub.set_xalign(0.0);
    shell_sub.set_wrap(true);
    shell_pane.append(&shell_title);
    shell_pane.append(&shell_sub);

    let shell_ctrl_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    shell_ctrl_row.set_hexpand(true);

    let shell_dropdown = gtk4::DropDown::from_strings(&["/bin/bash"]);
    shell_dropdown.add_css_class("nd-user-content");
    shell_dropdown.set_hexpand(true);
    shell_dropdown.set_sensitive(false);
    set_pointer(&shell_dropdown);
    shell_dropdown.set_tooltip_text(Some(tr(
        loc,
        "选择目标登录终端路径",
        "Select target login shell executable",
    )));

    let apply_shell_btn =
        gtk4::Button::with_label(tr(loc, "应用登录终端", "Apply Login Shell"));
    apply_shell_btn.add_css_class("nd-action-primary");
    apply_shell_btn.set_sensitive(false);
    set_pointer(&apply_shell_btn);
    if runtime.read_only_mode {
        apply_shell_btn.set_tooltip_text(Some(ro_tip));
    } else {
        apply_shell_btn.set_tooltip_text(Some(tr(
            loc,
            "通过 Polkit 鉴权更新用户默认登录终端",
            "Update your login shell via Polkit authentication",
        )));
    }

    shell_ctrl_row.append(&shell_dropdown);
    shell_ctrl_row.append(&apply_shell_btn);
    shell_pane.append(&shell_ctrl_row);
    account_list.append(&shell_pane);

    let greeter_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    greeter_pane.add_css_class("nd-row");

    let greeter_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let greeter_title = gtk4::Label::new(Some(tr(
        loc,
        "greetd 登录界面壁纸同步",
        "greetd Login Screen Wallpaper Sync",
    )));
    greeter_title.add_css_class("nd-row-title");
    greeter_title.set_halign(gtk4::Align::Start);
    greeter_title.set_hexpand(true);

    let greetd_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking...")));
    greetd_badge.add_css_class("nd-badge");
    let greeter_bg_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking...")));
    greeter_bg_badge.add_css_class("nd-badge");

    greeter_hdr.append(&greeter_title);
    greeter_hdr.append(&greetd_badge);
    greeter_hdr.append(&greeter_bg_badge);

    let greeter_sub = gtk4::Label::new(Some(tr(
        loc,
        "将当前桌面静态壁纸（或工坊静态预览图）或自选 PNG / JPG / WEBP 图片复制到 /usr/share/backgrounds/niridesk-greeter.jpg，供登录器开机读取。",
        "Copy your active desktop wallpaper (or static preview) or a chosen PNG / JPG / WEBP image to /usr/share/backgrounds/niridesk-greeter.jpg for greetd.",
    )));
    greeter_sub.add_css_class("nd-caption");
    greeter_sub.set_halign(gtk4::Align::Start);
    greeter_sub.set_xalign(0.0);
    greeter_sub.set_wrap(true);

    let greeter_btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let sync_wp_btn = gtk4::Button::with_label(tr(
        loc,
        "同步当前壁纸到登录界面",
        "Sync Current Wallpaper to Login Screen",
    ));
    sync_wp_btn.add_css_class("nd-action-primary");
    set_pointer(&sync_wp_btn);

    let pick_wp_btn = gtk4::Button::with_label(tr(
        loc,
        "选择图片作为登录壁纸",
        "Choose Image for Login Screen",
    ));
    pick_wp_btn.add_css_class("nd-pill-btn");
    set_pointer(&pick_wp_btn);

    if runtime.read_only_mode {
        sync_wp_btn.set_sensitive(false);
        pick_wp_btn.set_sensitive(false);
        sync_wp_btn.set_tooltip_text(Some(ro_tip));
        pick_wp_btn.set_tooltip_text(Some(ro_tip));
    } else {
        sync_wp_btn.set_tooltip_text(Some(tr(
            loc,
            "自动读取当前桌面壁纸或工坊静态预览图并同步至登录界面",
            "Resolve active wallpaper image or static preview and sync to greetd",
        )));
        pick_wp_btn.set_tooltip_text(Some(tr(
            loc,
            "从本地文件选择 PNG / JPG / WEBP 图片作为登录壁纸",
            "Pick a PNG, JPG, or WEBP image file for the login screen",
        )));
    }

    greeter_btn_row.append(&sync_wp_btn);
    greeter_btn_row.append(&pick_wp_btn);
    greeter_pane.append(&greeter_hdr);
    greeter_pane.append(&greeter_sub);
    greeter_pane.append(&greeter_btn_row);
    account_list.append(&greeter_pane);
    body.append(&account_list);

    let status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "修改登录终端或同步登录界面壁纸将弹出 Polkit 管理员鉴权窗口。",
        "Changing your login shell or syncing greeter wallpaper requests Polkit authentication.",
    )));
    status_lbl.add_css_class("nd-caption");
    status_lbl.set_halign(gtk4::Align::Start);
    status_lbl.set_xalign(0.0);
    status_lbl.set_wrap(true);
    body.append(&status_lbl);

    let account_username: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));
    let available_shell_paths: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));

    let apply_account_info: Rc<dyn Fn(&UserAccountInfo)> = {
        let r_badge = role_badge;
        let u_lbl = user_val_lbl;
        let uid_lbl = uid_val_lbl;
        let sh_lbl = shell_val_lbl;
        let g_flow = groups_flow;
        let sh_dd = shell_dropdown.clone();
        let sh_btn = apply_shell_btn.clone();
        let gd_badge = greetd_badge;
        let bg_badge = greeter_bg_badge;
        let sw_btn = sync_wp_btn.clone();
        let pw_btn = pick_wp_btn.clone();
        let uname_ref = Rc::clone(&account_username);
        let shells_ref = Rc::clone(&available_shell_paths);
        let ro = runtime.read_only_mode;

        Rc::new(move |info: &UserAccountInfo| {
            *uname_ref.borrow_mut() = info.username.clone();
            *shells_ref.borrow_mut() = info.available_shells.clone();

            if info.is_admin_wheel {
                set_badge_state(
                    &r_badge,
                    BadgeKind::Accent,
                    tr(loc, "管理员权限", "Administrator"),
                );
            } else {
                set_badge_state(
                    &r_badge,
                    BadgeKind::Neutral,
                    tr(loc, "标准账户", "Standard User"),
                );
            }

            let user_disp = if !info.real_name.trim().is_empty() && info.real_name != info.username
            {
                format!("{} ({})", info.username, info.real_name)
            } else {
                info.username.clone()
            };
            u_lbl.set_text(&user_disp);
            u_lbl.set_tooltip_text(Some(&user_disp));
            uid_lbl.set_text(&info.uid.to_string());
            sh_lbl.set_text(&info.login_shell);
            sh_lbl.set_tooltip_text(Some(&info.login_shell));

            clear_box_children_flow(&g_flow);
            if info.groups.is_empty() {
                let empty_g = gtk4::Label::new(Some(tr(loc, "无附加组信息", "No groups")));
                empty_g.add_css_class("nd-caption");
                g_flow.insert(&empty_g, -1);
            } else {
                for g in &info.groups {
                    let chip = gtk4::Label::new(Some(g));
                    chip.add_css_class("nd-badge");
                    if g == "wheel" || g == "sudo" {
                        chip.add_css_class("nd-badge-accent");
                    }
                    chip.add_css_class("nd-user-content");
                    g_flow.insert(&chip, -1);
                }
            }
            let mut f_idx = 0;
            while let Some(child) = g_flow.child_at_index(f_idx) {
                child.set_focusable(false);
                f_idx += 1;
            }

            if info.available_shells.is_empty() {
                let empty_model = gtk4::StringList::new(&[info.login_shell.as_str()]);
                sh_dd.set_model(Some(&empty_model));
                sh_dd.set_selected(0);
                sh_dd.set_sensitive(false);
                sh_btn.set_sensitive(false);
            } else {
                let labels: Vec<String> = info
                    .available_shells
                    .iter()
                    .map(|p| format_shell_display_label(p))
                    .collect();
                let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                let model = gtk4::StringList::new(&label_refs);
                sh_dd.set_model(Some(&model));
                if let Some(pos) = info
                    .available_shells
                    .iter()
                    .position(|s| s == &info.login_shell)
                {
                    sh_dd.set_selected(pos as u32);
                } else {
                    sh_dd.set_selected(0);
                }
                sh_dd.set_sensitive(!ro);
                sh_btn.set_sensitive(!ro && !info.username.trim().is_empty());
            }

            if info.greetd_installed {
                set_badge_state(
                    &gd_badge,
                    BadgeKind::Ok,
                    tr(loc, "greetd 已配置", "greetd Configured"),
                );
                sw_btn.set_sensitive(!ro);
                pw_btn.set_sensitive(!ro);
                if !ro {
                    sw_btn.set_tooltip_text(Some(tr(
                        loc,
                        "将当前活动壁纸复制为 greetd 登录背景",
                        "Copy the active wallpaper to greetd login background",
                    )));
                    pw_btn.set_tooltip_text(Some(tr(
                        loc,
                        "手动选择 PNG / JPG / WEBP 图片作为登录壁纸",
                        "Pick a PNG / JPG / WEBP image as the login wallpaper",
                    )));
                }
            } else {
                set_badge_state(
                    &gd_badge,
                    BadgeKind::Neutral,
                    tr(loc, "未检测到 greetd", "greetd Not Found"),
                );
                sw_btn.set_sensitive(false);
                pw_btn.set_sensitive(false);
                let missing_tip = tr(
                    loc,
                    "当前系统未检测到 greetd 显示管理器，已禁用登录壁纸同步。",
                    "greetd display manager was not detected on this system; login wallpaper sync is disabled.",
                );
                sw_btn.set_tooltip_text(Some(missing_tip));
                pw_btn.set_tooltip_text(Some(missing_tip));
            }

            if info.greeter_bg_synced {
                set_badge_state(
                    &bg_badge,
                    BadgeKind::Ok,
                    tr(loc, "已同步登录壁纸", "Greeter Wallpaper Synced"),
                );
                bg_badge.set_tooltip_text(Some("/usr/share/backgrounds/niridesk-greeter.jpg"));
            } else {
                set_badge_state(
                    &bg_badge,
                    BadgeKind::Neutral,
                    tr(loc, "未同步登录壁纸", "No Greeter Wallpaper"),
                );
                bg_badge.set_tooltip_text(Some(tr(
                    loc,
                    "尚未创建 /usr/share/backgrounds/niridesk-greeter.jpg",
                    "/usr/share/backgrounds/niridesk-greeter.jpg has not been created yet",
                )));
            }
        })
    };

    let refresh_account: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let applier = Rc::clone(&apply_account_info);
        Rc::new(move || {
            let applier_done = Rc::clone(&applier);
            coord_c.spawn_scoped(&rt, probe_user_account_info(), move |info| {
                applier_done(&info);
            });
        })
    };
    refresh_account();

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let uname_ref = Rc::clone(&account_username);
        let shells_ref = Rc::clone(&available_shell_paths);
        let dd_w = shell_dropdown;
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(&apply_account_info);

        apply_shell_btn.connect_clicked(move |btn| {
            if rt.read_only_mode {
                return;
            }
            let username = uname_ref.borrow().clone();
            let shell_path = {
                let list = shells_ref.borrow();
                list.get(dd_w.selected() as usize).cloned()
            };
            let Some(target_shell) = shell_path else {
                return;
            };
            if username.trim().is_empty() {
                return;
            }

            let heading = tr(loc, "确认更改默认登录终端", "Confirm Login Shell Change");
            let body = match loc {
                UiLocale::ZhCn => format!(
                    "将账户 {username} 的默认登录 Shell 更改为 {target_shell}？错误配置可能影响下次登录。"
                ),
                UiLocale::EnUs => format!(
                    "Change the default login shell for {username} to {target_shell}? A misconfigured shell may affect your next login."
                ),
            };
            let accept = tr(loc, "更改 Shell", "Change Shell");
            let btn_c = btn.clone();
            let rt_c = rt.clone();
            let coord_cf = coord_c.clone();
            let st_cf = st_lbl.clone();
            let applier_cf = Rc::clone(&applier);
            let username_cf = username.clone();
            let target_cf = target_shell.clone();
            confirm_destructive(Some(btn), heading, &body, accept, move || {
                btn_c.set_sensitive(false);
                st_cf.remove_css_class("error");
                st_cf.set_text(tr(
                    loc,
                    "正在请求 Polkit 鉴权并更改默认登录终端…",
                    "Requesting Polkit authentication to update login shell...",
                ));

                let btn_done = btn_c.clone();
                let rt_done = rt_c.clone();
                let coord_done = coord_cf.clone();
                let st_done = st_cf.clone();
                let applier_done = Rc::clone(&applier_cf);
                let shell_disp = target_cf.clone();

                coord_cf.spawn_scoped(
                    &rt_c,
                    async move {
                        let res = set_user_login_shell_via_polkit(&username_cf, &target_cf)
                            .await
                            .map_err(|e| {
                                (
                                    matches!(e, SystemOpsError::PermissionDenied(_)),
                                    e.to_string(),
                                )
                            });
                        let info = probe_user_account_info().await;
                        (res, info)
                    },
                    move |(res, info)| {
                        btn_done.set_sensitive(!rt_done.read_only_mode);
                        applier_done(&info);
                        match res {
                            Ok(()) => {
                                st_done.remove_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => {
                                        format!("已将登录终端更改为 {shell_disp}，下次登录生效。")
                                    }
                                    UiLocale::EnUs => {
                                        format!("Login shell changed to {shell_disp}; takes effect on next login.")
                                    }
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                            Err((true, _)) => {
                                st_done.remove_css_class("error");
                                let msg = tr(
                                    loc,
                                    "已取消管理员鉴权，登录终端保持不变。",
                                    "Polkit authorization cancelled; login shell unchanged.",
                                );
                                st_done.set_text(msg);
                                coord_done.toast(msg);
                            }
                            Err((false, err)) => {
                                st_done.add_css_class("error");
                                let msg = match loc {
                                    UiLocale::ZhCn => format!("更改登录终端失败：{err}"),
                                    UiLocale::EnUs => format!("Failed updating login shell: {err}"),
                                };
                                st_done.set_text(&msg);
                                coord_done.toast(&msg);
                            }
                        }
                    },
                );
            });
        });
    }

    let dispatch_greeter_sync: Rc<dyn Fn(PathBuf, gtk4::Button)> = {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl.clone();
        let applier = Rc::clone(&apply_account_info);

        Rc::new(move |img_path: PathBuf, btn: gtk4::Button| {
            if rt.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            st_lbl.remove_css_class("error");
            st_lbl.set_text(tr(
                loc,
                "正在请求 Polkit 鉴权并同步登录界面壁纸…",
                "Requesting Polkit authentication to sync greeter wallpaper...",
            ));

            let btn_done = btn.clone();
            let rt_done = rt.clone();
            let coord_done = coord_c.clone();
            let st_done = st_lbl.clone();
            let applier_done = Rc::clone(&applier);

            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = sync_wallpaper_to_greeter_via_polkit(&img_path)
                        .await
                        .map_err(|e| (matches!(e, SystemOpsError::PermissionDenied(_)), e.to_string()));
                    let info = probe_user_account_info().await;
                    (res, info)
                },
                move |(res, info)| {
                    btn_done.set_sensitive(!rt_done.read_only_mode);
                    applier_done(&info);
                    match res {
                        Ok(target) => {
                            st_done.remove_css_class("error");
                            let target_str = target.display();
                            let msg = match loc {
                                UiLocale::ZhCn => {
                                    format!("已成功将壁纸同步至 {target_str}")
                                }
                                UiLocale::EnUs => {
                                    format!("Synced greeter wallpaper to {target_str}")
                                }
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                        Err((true, _)) => {
                            st_done.remove_css_class("error");
                            let msg = tr(
                                loc,
                                "已取消管理员鉴权，登录界面壁纸未更改。",
                                "Polkit authorization cancelled; greeter wallpaper unchanged.",
                            );
                            st_done.set_text(msg);
                            coord_done.toast(msg);
                        }
                        Err((false, err)) => {
                            st_done.add_css_class("error");
                            let msg = match loc {
                                UiLocale::ZhCn => format!("同步登录壁纸失败：{err}"),
                                UiLocale::EnUs => format!("Failed syncing greeter wallpaper: {err}"),
                            };
                            st_done.set_text(&msg);
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let lib_items = initial.wallpaper_library.items.clone();
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let st_lbl = status_lbl;
        let sync_fn = Rc::clone(&dispatch_greeter_sync);
        let ro = runtime.read_only_mode;

        sync_wp_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let items = lib_items.clone();
            let btn_c = btn.clone();
            let st_done = st_lbl.clone();
            let coord_done = coord_c.clone();
            let sync_done = Rc::clone(&sync_fn);
            coord_c.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let live_wp_state = WallpaperStateFile::load_default();
                        resolve_active_greeter_wallpaper_image(&live_wp_state, &items)
                    })
                    .await
                    .ok()
                    .flatten()
                },
                move |img_opt| {
                    if let Some(img_path) = img_opt {
                        sync_done(img_path, btn_c);
                    } else {
                        st_done.remove_css_class("error");
                        let msg = tr(
                            loc,
                            "当前壁纸没有可用的 PNG / JPG / WEBP 静态图片或预览图，请点击右侧“选择图片作为登录壁纸”。",
                            "Active wallpaper has no static PNG / JPG / WEBP image or preview; please choose an image manually.",
                        );
                        st_done.set_text(msg);
                        coord_done.toast(msg);
                    }
                },
            );
        });
    }

    {
        let sync_fn = Rc::clone(&dispatch_greeter_sync);
        let ro = runtime.read_only_mode;

        pick_wp_btn.connect_clicked(move |btn| {
            if ro {
                return;
            }
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some(tr(
                loc,
                "登录壁纸图片 (PNG / JPG / WEBP)",
                "Greeter Wallpaper Images (PNG / JPG / WEBP)",
            )));
            for pat in [
                "*.png", "*.PNG", "*.jpg", "*.JPG", "*.jpeg", "*.JPEG", "*.webp", "*.WEBP",
            ] {
                filter.add_pattern(pat);
            }
            let filters = gtk4::gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);

            let dialog = gtk4::FileDialog::builder()
                .title(tr(
                    loc,
                    "选择图片作为登录壁纸",
                    "Choose Image for Login Screen",
                ))
                .modal(true)
                .filters(&filters)
                .default_filter(&filter)
                .build();
            let parent_win = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok());
            let btn_c = btn.clone();
            let sync_done = Rc::clone(&sync_fn);
            dialog.open(parent_win.as_ref(), gtk4::gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res
                    && let Some(path) = file.path()
                {
                    sync_done(path, btn_c);
                }
            });
        });
    }

    card
}
