//! Widget construction and weak-ref-broken signal wiring for `"kernel-modules"`.
//!
//! What this file owns:
//! - Building the auto-load / blacklist drop-in policy disclosure and live `/proc/modules`
//!   explorer list.
//! - Breaking all 4 strong widget cycles via `glib::WeakRef`:
//!   `btn_add_autoload <-> autoload_entry`, `btn_add_blacklist <-> blacklist_entry`,
//!   `btn_sort_name <-> btn_sort_mem`, and `refresh_btn -> trigger_probe -> refresh_btn`.
//!
//! What this file does NOT own: Polkit transaction execution (`polkit_exec.rs`) or row rendering
//! (`modules_rows.rs`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    KernelModulesSnapshot, SystemOpsError, probe_kernel_modules, validate_blacklist_module_name,
    validate_kernel_module_name,
};

use super::super::super::{ConfigsAuditHooks, VoidSyncHook};
use super::super::helpers::{ModuleSortMode, toggle_module_in_list};
use super::super::modules_rows::{ModulesRenderCtx, build_modules_render_fn};
use super::polkit_exec::{PolkitExecCtx, build_autoload_executor, build_blacklist_executor};
use crate::domains::{
    DomainCoordinator, build_disclosure, build_section_card, configure_ellipsize, make_pill_button,
    set_pill_active,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::configs_audit) fn build_kernel_modules_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
) -> gtk4::Box {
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

    // Auto-Load inset
    let autoload_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    autoload_card.add_css_class("nd-inset");

    let autoload_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let autoload_title = gtk4::Label::new(Some(tr(
        loc,
        "开机自动加载模块",
        "Boot Auto-Load Modules",
    )));
    autoload_title.add_css_class("nd-row-title");
    autoload_title.set_halign(gtk4::Align::Start);
    autoload_title.set_hexpand(true);
    let autoload_count_badge = gtk4::Label::new(Some(if loc.is_zh() { "0 项" } else { "0" }));
    autoload_count_badge.add_css_class("nd-badge");
    autoload_count_badge.add_css_class("nd-tabular");
    autoload_hdr.append(&autoload_title);
    autoload_hdr.append(&autoload_count_badge);
    autoload_card.append(&autoload_hdr);

    let autoload_path_lbl = gtk4::Label::new(Some(niridesk_sys::MODULES_LOAD_STUDIO_PATH));
    autoload_path_lbl.add_css_class("nd-caption");
    autoload_path_lbl.add_css_class("nd-user-content");
    autoload_path_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&autoload_path_lbl, 46);
    autoload_card.append(&autoload_path_lbl);

    let autoload_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    autoload_card.append(&autoload_flow);

    let autoload_add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let autoload_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入要开机自动加载的模块名",
            "Module name (e.g. ntsync)",
        ))
        .hexpand(true)
        .build();
    autoload_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "输入开机自动加载的内核模块名称",
        "Enter kernel module name for boot auto-load",
    ))]);
    let btn_add_autoload = make_pill_button(tr(loc, "添加自启", "Add Auto-Load"), true);
    if runtime.read_only_mode {
        autoload_entry.set_sensitive(false);
        btn_add_autoload.set_sensitive(false);
        autoload_entry.set_tooltip_text(Some(ro_tip));
        btn_add_autoload.set_tooltip_text(Some(ro_tip));
    }
    autoload_add_row.append(&autoload_entry);
    autoload_add_row.append(&btn_add_autoload);
    autoload_card.append(&autoload_add_row);

    // Blacklist inset
    let blacklist_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    blacklist_card.add_css_class("nd-inset");

    let blacklist_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let blacklist_title = gtk4::Label::new(Some(tr(
        loc,
        "安全受控模块黑名单",
        "Protected Module Blacklist",
    )));
    blacklist_title.add_css_class("nd-row-title");
    blacklist_title.set_halign(gtk4::Align::Start);
    blacklist_title.set_hexpand(true);
    let blacklist_count_badge = gtk4::Label::new(Some(if loc.is_zh() { "0 项" } else { "0" }));
    blacklist_count_badge.add_css_class("nd-badge");
    blacklist_count_badge.add_css_class("nd-tabular");
    blacklist_hdr.append(&blacklist_title);
    blacklist_hdr.append(&blacklist_count_badge);
    blacklist_card.append(&blacklist_hdr);

    let blacklist_path_lbl = gtk4::Label::new(Some(niridesk_sys::MODPROBE_BLACKLIST_STUDIO_PATH));
    blacklist_path_lbl.add_css_class("nd-caption");
    blacklist_path_lbl.add_css_class("nd-user-content");
    blacklist_path_lbl.set_halign(gtk4::Align::Start);
    configure_ellipsize(&blacklist_path_lbl, 46);
    blacklist_card.append(&blacklist_path_lbl);

    let blacklist_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(6)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .build();
    blacklist_card.append(&blacklist_flow);

    let blacklist_add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let blacklist_entry = gtk4::Entry::builder()
        .placeholder_text(tr(
            loc,
            "输入要加入黑名单的模块名",
            "Module name (e.g. pcspkr)",
        ))
        .hexpand(true)
        .build();
    blacklist_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "输入加入黑名单的内核模块名称",
        "Enter kernel module name to blacklist",
    ))]);
    let btn_add_blacklist = make_pill_button(tr(loc, "加入黑名单", "Add Blacklist"), false);
    btn_add_blacklist.add_css_class("nd-action-danger");
    if runtime.read_only_mode {
        blacklist_entry.set_sensitive(false);
        btn_add_blacklist.set_sensitive(false);
        blacklist_entry.set_tooltip_text(Some(ro_tip));
        btn_add_blacklist.set_tooltip_text(Some(ro_tip));
    }
    blacklist_add_row.append(&blacklist_entry);
    blacklist_add_row.append(&btn_add_blacklist);
    blacklist_card.append(&blacklist_add_row);

    policy_stack.append(&autoload_card);
    policy_stack.append(&blacklist_card);
    body.append(&policy_disc);

    let kmod_status_lbl = gtk4::Label::new(Some(tr(
        loc,
        "核心引导、磁盘文件系统与 USB/HID 输入设备关键内核模块受安全锁保护，禁止加入黑名单。",
        "Critical boot, storage, and input modules (ext4, btrfs, nvme, usbcore, hid, evdev, etc.) are protected against accidental blacklisting.",
    )));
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
    let visible_badge = gtk4::Label::new(Some(if loc.is_zh() { "0 项" } else { "0 Items" }));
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

    let snapshot_rc: Rc<RefCell<KernelModulesSnapshot>> =
        Rc::new(RefCell::new(KernelModulesSnapshot::default()));
    let probed_once = Rc::new(Cell::new(false));
    let sort_mode = Rc::new(Cell::new(ModuleSortMode::Name));
    let op_busy = Rc::new(Cell::new(false));
    let render_slot: VoidSyncHook = Rc::new(RefCell::new(None));
    let weak_render_slot = Rc::downgrade(&render_slot);

    let exec_ctx = PolkitExecCtx {
        runtime: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        snapshot_rc: Rc::clone(&snapshot_rc),
        op_busy: Rc::clone(&op_busy),
        status_lbl_weak: kmod_status_lbl.downgrade(),
        weak_render_slot,
        loc,
    };
    let apply_autoload_list = build_autoload_executor(&exec_ctx);
    let apply_blacklist_list = build_blacklist_executor(&exec_ctx);

    let render_fn = build_modules_render_fn(ModulesRenderCtx {
        snapshot_rc: &snapshot_rc,
        probed_once: &probed_once,
        op_busy: &op_busy,
        sort_mode: &sort_mode,
        mod_search: &mod_search,
        refresh_btn: &refresh_btn,
        autoload_entry: &autoload_entry,
        blacklist_entry: &blacklist_entry,
        btn_add_autoload: &btn_add_autoload,
        btn_add_blacklist: &btn_add_blacklist,
        list_box: &list_box,
        loaded_badge: &loaded_badge,
        visible_badge: &visible_badge,
        autoload_flow: &autoload_flow,
        blacklist_flow: &blacklist_flow,
        autoload_count_badge: &autoload_count_badge,
        blacklist_count_badge: &blacklist_count_badge,
        apply_autoload_list: &apply_autoload_list,
        apply_blacklist_list: &apply_blacklist_list,
        ro: runtime.read_only_mode,
        loc,
    });

    *render_slot.borrow_mut() = Some(Rc::clone(&render_fn));
    {
        let slot_clear = Rc::clone(&render_slot);
        card.connect_destroy(move |_| {
            *slot_clear.borrow_mut() = None;
        });
    }
    render_fn();

    // Wire entry add buttons (weak refs break `btn_add_* <-> *_entry` mutual cycles).
    {
        let entry_al_w = autoload_entry.downgrade();
        let snap_r = Rc::clone(&snapshot_rc);
        let st_lbl_w = kmod_status_lbl.downgrade();
        let coord_a = coord.clone();
        let busy_a = Rc::clone(&op_busy);
        let exec_al = Rc::clone(&apply_autoload_list);
        let rt_ro = runtime.read_only_mode;
        btn_add_autoload.connect_clicked(move |b| {
            if rt_ro || busy_a.get() {
                return;
            }
            let Some(entry_al) = entry_al_w.upgrade() else {
                return;
            };
            let raw = entry_al.text();
            match validate_kernel_module_name(&raw) {
                Ok(valid) => {
                    let cur = snap_r.borrow().autoload_configured.clone();
                    let next = toggle_module_in_list(&cur, &valid, true);
                    let body = if loc.is_zh() {
                        format!("将把内核模块“{valid}”添加到 /etc/modules-load.d/99-niridesk-studio.conf 并备份原有文件。是否继续？")
                    } else {
                        format!("Add module {valid} to /etc/modules-load.d/99-niridesk-studio.conf via Polkit?")
                    };
                    exec_al(
                        b.upcast_ref::<gtk4::Widget>(),
                        next,
                        body,
                        Some(entry_al_w.clone()),
                    );
                }
                Err(_) => {
                    let msg = tr(
                        loc,
                        "模块名称无效：请填写 1 至 64 个字母、数字、下划线或连字符。",
                        "Invalid module name: expected 1..=64 characters matching [a-zA-Z0-9_-].",
                    );
                    if let Some(st_lbl) = st_lbl_w.upgrade() {
                        st_lbl.add_css_class("error");
                        st_lbl.set_text(msg);
                    }
                    coord_a.toast(msg);
                }
            }
        });

        let btn_al_w = btn_add_autoload.downgrade();
        autoload_entry.connect_activate(move |_| {
            if let Some(btn_al_act) = btn_al_w.upgrade()
                && btn_al_act.is_sensitive()
            {
                btn_al_act.emit_clicked();
            }
        });
    }

    {
        let entry_bl_w = blacklist_entry.downgrade();
        let snap_r = Rc::clone(&snapshot_rc);
        let st_lbl_w = kmod_status_lbl.downgrade();
        let coord_b = coord.clone();
        let busy_b = Rc::clone(&op_busy);
        let exec_bl = Rc::clone(&apply_blacklist_list);
        let rt_ro = runtime.read_only_mode;
        btn_add_blacklist.connect_clicked(move |b| {
            if rt_ro || busy_b.get() {
                return;
            }
            let Some(entry_bl) = entry_bl_w.upgrade() else {
                return;
            };
            let raw = entry_bl.text();
            match validate_blacklist_module_name(&raw) {
                Ok(valid) => {
                    let cur = snap_r.borrow().blacklisted_configured.clone();
                    let next = toggle_module_in_list(&cur, &valid, true);
                    let body = if loc.is_zh() {
                        format!("将把模块“{valid}”添加到 /etc/modprobe.d/99-niridesk-blacklist.conf 禁止开机加载并备份原有文件。是否继续？")
                    } else {
                        format!("Add module {valid} to /etc/modprobe.d/99-niridesk-blacklist.conf via Polkit?")
                    };
                    exec_bl(
                        b.upcast_ref::<gtk4::Widget>(),
                        next,
                        body,
                        Some(entry_bl_w.clone()),
                    );
                }
                Err(SystemOpsError::PermissionDenied(_)) => {
                    let msg = tr(
                        loc,
                        "已拦截：核心引导、存储或输入设备模块受安全锁保护，禁止加入黑名单。",
                        "Blocked: critical boot, storage, or input module cannot be blacklisted.",
                    );
                    if let Some(st_lbl) = st_lbl_w.upgrade() {
                        st_lbl.add_css_class("error");
                        st_lbl.set_text(msg);
                    }
                    coord_b.toast(msg);
                }
                Err(_) => {
                    let msg = tr(
                        loc,
                        "模块名称无效：请填写 1 至 64 个字母、数字、下划线或连字符。",
                        "Invalid module name: expected 1..=64 characters matching [a-zA-Z0-9_-].",
                    );
                    if let Some(st_lbl) = st_lbl_w.upgrade() {
                        st_lbl.add_css_class("error");
                        st_lbl.set_text(msg);
                    }
                    coord_b.toast(msg);
                }
            }
        });

        let btn_bl_w = btn_add_blacklist.downgrade();
        blacklist_entry.connect_activate(move |_| {
            if let Some(btn_bl_act) = btn_bl_w.upgrade()
                && btn_bl_act.is_sensitive()
            {
                btn_bl_act.emit_clicked();
            }
        });
    }

    // Wire search & sort controls (weak refs break `btn_sort_name <-> btn_sort_mem` cycle).
    {
        let r_s = Rc::clone(&render_fn);
        mod_search.connect_search_changed(move |_| r_s());
    }
    {
        let sm = Rc::clone(&sort_mode);
        let bn_w = btn_sort_name.downgrade();
        let bm_w = btn_sort_mem.downgrade();
        let r_n = Rc::clone(&render_fn);
        btn_sort_name.connect_clicked(move |_| {
            sm.set(ModuleSortMode::Name);
            if let Some(bn) = bn_w.upgrade() {
                set_pill_active(&bn, true);
            }
            if let Some(bm) = bm_w.upgrade() {
                set_pill_active(&bm, false);
            }
            r_n();
        });
    }
    {
        let sm = sort_mode;
        let bn_w = btn_sort_name.downgrade();
        let bm_w = btn_sort_mem.downgrade();
        let r_m = Rc::clone(&render_fn);
        btn_sort_mem.connect_clicked(move |_| {
            sm.set(ModuleSortMode::MemoryDesc);
            if let Some(bn) = bn_w.upgrade() {
                set_pill_active(&bn, false);
            }
            if let Some(bm) = bm_w.upgrade() {
                set_pill_active(&bm, true);
            }
            r_m();
        });
    }

    // Wire background `/proc/modules` probe (weak refs break `refresh_btn -> trigger_probe -> refresh_btn`).
    let trigger_probe: Rc<dyn Fn(bool)> = {
        let rt = runtime.clone();
        let coord_p = coord.clone();
        let snap_r = Rc::clone(&snapshot_rc);
        let probed_r = Rc::clone(&probed_once);
        let busy_r = Rc::clone(&op_busy);
        let r_fn = Rc::clone(&render_fn);
        let ref_btn_w = refresh_btn.downgrade();
        let st_lbl_w = kmod_status_lbl.downgrade();

        Rc::new(move |notify_toast: bool| {
            if busy_r.get() {
                return;
            }
            if let Some(rb) = ref_btn_w.upgrade() {
                rb.set_sensitive(false);
            }
            let snap_done = Rc::clone(&snap_r);
            let probed_done = Rc::clone(&probed_r);
            let busy_done = Rc::clone(&busy_r);
            let r_done = Rc::clone(&r_fn);
            let btn_done_w = ref_btn_w.clone();
            let st_done_w = st_lbl_w.clone();
            let coord_done = coord_p.clone();
            coord_p.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(probe_kernel_modules)
                        .await
                        .map_err(|e| e.to_string())
                },
                move |res| {
                    if let Some(btn_done) = btn_done_w.upgrade() {
                        btn_done.set_sensitive(!busy_done.get());
                    }
                    probed_done.set(true);
                    match res {
                        Ok(snap) => {
                            *snap_done.borrow_mut() = snap;
                            r_done();
                            if notify_toast {
                                coord_done.toast(tr(
                                    loc,
                                    "已刷新内核模块运行状态与规则列表。",
                                    "Refreshed loaded kernel modules and drop-in policies.",
                                ));
                            }
                        }
                        Err(err) => {
                            r_done();
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取内核模块列表失败：{err}"),
                                UiLocale::EnUs => format!("Failed probing kernel modules: {err}"),
                            };
                            if let Some(st_done) = st_done_w.upgrade() {
                                st_done.add_css_class("error");
                                st_done.set_text(&msg);
                            }
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };

    {
        let tp = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| tp(true));
    }
    trigger_probe(false);

    card
}
