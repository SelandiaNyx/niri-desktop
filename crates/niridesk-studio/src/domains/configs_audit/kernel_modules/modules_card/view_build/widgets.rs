//! GTK widget construction for the `"kernel-modules"` card (`modules_card::view_build`).
//!
//! What this file owns:
//! - Building the card chrome, collapsed drop-in policy disclosure (auto-load & blacklist insets),
//!   protected-module warning label, search/sort bar, and live `/proc/modules` scroll container.
//! - Applying `read_only_mode` sensitivity guards + tooltips and sanitizing displayed drop-in paths.
//!
//! What this file does NOT own: signal wiring (`wiring.rs`), async probing (`probe.rs`),
//! Polkit execution (`polkit_exec.rs`), or row rendering (`modules_rows.rs`).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::copy::{
    MODULE_PATH_MAX_CHARS, initial_count_badge, initial_visible_badge, protected_module_hint_msg,
    sanitize_display_text,
};
use crate::domains::{build_disclosure, build_section_card, configure_ellipsize, make_pill_button};

pub(super) struct ModulesCardWidgets {
    pub(super) card: gtk4::Box,
    pub(super) loaded_badge: gtk4::Label,
    pub(super) refresh_btn: gtk4::Button,
    pub(super) autoload_flow: gtk4::FlowBox,
    pub(super) autoload_count_badge: gtk4::Label,
    pub(super) autoload_entry: gtk4::Entry,
    pub(super) btn_add_autoload: gtk4::Button,
    pub(super) blacklist_flow: gtk4::FlowBox,
    pub(super) blacklist_count_badge: gtk4::Label,
    pub(super) blacklist_entry: gtk4::Entry,
    pub(super) btn_add_blacklist: gtk4::Button,
    pub(super) kmod_status_lbl: gtk4::Label,
    pub(super) mod_search: gtk4::SearchEntry,
    pub(super) btn_sort_name: gtk4::Button,
    pub(super) btn_sort_mem: gtk4::Button,
    pub(super) visible_badge: gtk4::Label,
    pub(super) list_box: gtk4::Box,
}

struct DropinInsetSpec<'a> {
    title: &'a str,
    path: &'a str,
    placeholder: &'a str,
    a11y_label: &'a str,
    button_label: &'a str,
    primary_button: bool,
    danger_button: bool,
}

struct DropinInsetWidgets {
    container: gtk4::Box,
    count_badge: gtk4::Label,
    flow: gtk4::FlowBox,
    entry: gtk4::Entry,
    add_btn: gtk4::Button,
}

fn build_dropin_inset(
    spec: DropinInsetSpec<'_>,
    read_only_mode: bool,
    ro_tip: &str,
    loc: UiLocale,
) -> DropinInsetWidgets {
    let container = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    container.add_css_class("nd-inset");

    let hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let title_lbl = gtk4::Label::new(Some(spec.title));
    title_lbl.add_css_class("nd-row-title");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    let count_badge = gtk4::Label::new(Some(initial_count_badge(loc)));
    count_badge.add_css_class("nd-badge");
    count_badge.add_css_class("nd-tabular");
    hdr.append(&title_lbl);
    hdr.append(&count_badge);
    container.append(&hdr);

    let safe_path = sanitize_display_text(spec.path, MODULE_PATH_MAX_CHARS);
    let path_lbl = gtk4::Label::new(Some(&safe_path));
    path_lbl.add_css_class("nd-caption");
    path_lbl.add_css_class("nd-user-content");
    path_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&path_lbl, 46);
    container.append(&path_lbl);

    let flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    container.append(&flow);

    let add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let entry = gtk4::Entry::builder()
        .placeholder_text(spec.placeholder)
        .hexpand(true)
        .build();
    entry.update_property(&[gtk4::accessible::Property::Label(spec.a11y_label)]);
    let add_btn = make_pill_button(spec.button_label, spec.primary_button);
    if spec.danger_button {
        add_btn.add_css_class("nd-action-danger");
    }
    if read_only_mode {
        entry.set_sensitive(false);
        add_btn.set_sensitive(false);
        entry.set_tooltip_text(Some(ro_tip));
        add_btn.set_tooltip_text(Some(ro_tip));
    }
    add_row.append(&entry);
    add_row.append(&add_btn);
    container.append(&add_row);

    DropinInsetWidgets {
        container,
        count_badge,
        flow,
        entry,
        add_btn,
    }
}

pub(super) fn build_card_widgets(read_only_mode: bool, loc: UiLocale) -> ModulesCardWidgets {
    let ro_tip = tr(loc, "只读预览模式", "Read-only preview");
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "内核模块检查与开机加载/黑名单策略",
            "Kernel Modules Inspector & Drop-In Policy",
        ),
        Some(tr(
            loc,
            "实时读取 /proc/modules 加载状态，并通过独立规则文件 /etc/modules-load.d/99-niridesk-studio.conf 与 /etc/modprobe.d/99-niridesk-blacklist.conf 安全管控模块自启与黑名单。",
            "Inspect live /proc/modules state and manage isolated /etc/modules-load.d/99-niridesk-studio.conf and /etc/modprobe.d/99-niridesk-blacklist.conf drop-ins.",
        )),
    );

    let loaded_badge = gtk4::Label::new(Some(tr(loc, "扫描中…", "Scanning...")));
    loaded_badge.add_css_class("nd-badge");
    loaded_badge.add_css_class("nd-tabular");
    let refresh_btn = make_pill_button(tr(loc, "刷新模块", "Refresh"), false);
    actions.append(&loaded_badge);
    actions.append(&refresh_btn);

    // Section 1: Isolated Drop-In Policies (collapsed disclosure so live modules sit above fold)
    let policy_stack = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    policy_stack.set_hexpand(true);
    let policy_disc = build_disclosure(
        tr(
            loc,
            "开机自动加载与模块黑名单策略",
            "Boot Auto-Load & Blacklist Drop-In Policies",
        ),
        None,
        false,
        &policy_stack,
    );

    let autoload = build_dropin_inset(
        DropinInsetSpec {
            title: tr(loc, "开机自动加载模块", "Boot Auto-Load Modules"),
            path: niridesk_sys::MODULES_LOAD_STUDIO_PATH,
            placeholder: tr(
                loc,
                "输入要开机自动加载的模块名",
                "Module name (e.g. ntsync)",
            ),
            a11y_label: tr(
                loc,
                "输入开机自动加载的内核模块名称",
                "Enter kernel module name for boot auto-load",
            ),
            button_label: tr(loc, "添加自启", "Add Auto-Load"),
            primary_button: true,
            danger_button: false,
        },
        read_only_mode,
        ro_tip,
        loc,
    );

    let blacklist = build_dropin_inset(
        DropinInsetSpec {
            title: tr(loc, "安全受控模块黑名单", "Protected Module Blacklist"),
            path: niridesk_sys::MODPROBE_BLACKLIST_STUDIO_PATH,
            placeholder: tr(
                loc,
                "输入要加入黑名单的模块名",
                "Module name (e.g. pcspkr)",
            ),
            a11y_label: tr(
                loc,
                "输入加入黑名单的内核模块名称",
                "Enter kernel module name to blacklist",
            ),
            button_label: tr(loc, "加入黑名单", "Add Blacklist"),
            primary_button: false,
            danger_button: true,
        },
        read_only_mode,
        ro_tip,
        loc,
    );

    policy_stack.append(&autoload.container);
    policy_stack.append(&blacklist.container);
    body.append(&policy_disc);

    let kmod_status_lbl = gtk4::Label::new(Some(protected_module_hint_msg(loc)));
    kmod_status_lbl.add_css_class("nd-caption");
    kmod_status_lbl.set_halign(gtk4::Align::Start);
    kmod_status_lbl.set_wrap(true);
    kmod_status_lbl.set_xalign(0.0);
    body.append(&kmod_status_lbl);

    // Section 2: Live `/proc/modules` Explorer
    let search_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    search_bar.set_hexpand(true);
    let mod_search = gtk4::SearchEntry::builder()
        .placeholder_text(tr(
            loc,
            "搜索已加载内核模块名称或依赖方…",
            "Filter loaded kernel modules by name or holder...",
        ))
        .hexpand(true)
        .build();
    mod_search.set_search_delay(150);
    mod_search.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "搜索已加载内核模块",
        "Search loaded kernel modules",
    ))]);

    let btn_sort_name = make_pill_button(tr(loc, "按名称", "By Name"), true);
    let btn_sort_mem = make_pill_button(tr(loc, "按内存", "By Memory"), false);
    let visible_badge = gtk4::Label::new(Some(initial_visible_badge(loc)));
    visible_badge.add_css_class("nd-badge");
    visible_badge.add_css_class("nd-tabular");

    search_bar.append(&mod_search);
    search_bar.append(&btn_sort_name);
    search_bar.append(&btn_sort_mem);
    search_bar.append(&visible_badge);
    body.append(&search_bar);

    let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let init_lbl = gtk4::Label::new(Some(tr(
        loc,
        "正在后台读取 /proc/modules 与内核模块配置…",
        "Reading /proc/modules and module drop-ins in the background...",
    )));
    init_lbl.add_css_class("nd-caption");
    init_lbl.set_halign(gtk4::Align::Start);
    list_box.append(&init_lbl);

    let list_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .min_content_height(210)
        .max_content_height(350)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&list_box)
        .build();
    body.append(&list_scroller);

    ModulesCardWidgets {
        card,
        loaded_badge,
        refresh_btn,
        autoload_flow: autoload.flow,
        autoload_count_badge: autoload.count_badge,
        autoload_entry: autoload.entry,
        btn_add_autoload: autoload.add_btn,
        blacklist_flow: blacklist.flow,
        blacklist_count_badge: blacklist.count_badge,
        blacklist_entry: blacklist.entry,
        btn_add_blacklist: blacklist.add_btn,
        kmod_status_lbl,
        mod_search,
        btn_sort_name,
        btn_sort_mem,
        visible_badge,
        list_box,
    }
}
