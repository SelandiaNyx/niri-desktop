//! Domain 8 Submodule — Built-in Flatseal-Style Flatpak Apps & Visual Sandbox Permissions
//! Governance (`"pkg-flatpak-sandbox"` inside the `"installed"` sub-tab):
//!
//! - **Owns**:
//!   1. Installed Flatpak application browser (user & system scopes, search filter, `Update All`,
//!      `Refresh`, detached `Launch`, and confirmed `Uninstall`).
//!   2. Visual Flatseal-style sandbox permission toggles (`Network`, `IPC`, `Wayland`, `X11`,
//!      `Audio`, `GPU DRI`, `All Devices`, `Bluetooth`, `Home FS`, `Host FS`) backed by
//!      non-privileged `flatpak override --user ...`, plus `Reset Overrides` and raw override
//!      inspection.
//! - **Does NOT own**: Arch pacman/AUR store (`app_store.rs`, `repo_upgrade.rs`), XDG autostart
//!   (`installed_autostart.rs`), or Docker/Podman/Waydroid (`containers.rs`).
//! - **Fault-isolation & degradation**:
//!   - When `flatpak` is absent on the host, renders a calm, zero-error guidance subcard with a
//!     direct shortcut to `"pkg-repo-search"`.
//!   - All mutating controls honor `runtime.read_only_mode`; every subprocess probe and override
//!     write runs asynchronously off the GTK main thread via `coord.spawn_scoped`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use selandia_design::tr;
use selandia_ipc::UiLocale;
use selandia_sys::{
    FlatpakAppInfo, FlatpakAppsReport, FlatpakPermission, FlatpakPermissions, FlatpakScope,
    SystemOpsError, launch_flatpak_app, probe_flatpak_apps, probe_flatpak_permissions,
    reset_flatpak_overrides, scan_desktop_apps, set_flatpak_permission, uninstall_flatpak_app,
    update_all_flatpaks,
};

use super::shared::{AppControlShared, DomainSyncHooks, VoidHook};
use crate::domains::{
    BadgeKind, DesktopAppIndex, DomainCoordinator, app_icon_widget, build_section_card,
    clear_box_children, confirm_destructive, configure_ellipsize, make_pill_button, safe_icon,
    score_search_match, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

type LoadPermsSlot = Rc<RefCell<Option<Rc<dyn Fn(String)>>>>;

pub(super) fn format_flatpak_count_badge(report: &FlatpakAppsReport, loc: UiLocale) -> String {
    if !report.flatpak_installed {
        return tr(loc, "未安装 Flatpak", "Flatpak Not Installed").to_string();
    }
    let n = report.apps.len();
    match loc {
        UiLocale::ZhCn => format!("{n} 款 Flatpak 应用"),
        UiLocale::EnUs => format!("{n} Flatpak Apps"),
    }
}

pub(super) fn format_flatpak_scope_label(scope: FlatpakScope, loc: UiLocale) -> &'static str {
    match scope {
        FlatpakScope::User => tr(loc, "用户", "User"),
        FlatpakScope::System => tr(loc, "系统", "System"),
    }
}

pub(super) fn filter_flatpak_apps<'a>(
    apps: &'a [FlatpakAppInfo],
    query: &str,
) -> Vec<&'a FlatpakAppInfo> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return apps.iter().collect();
    }
    let mut scored: Vec<(u32, usize, &'a FlatpakAppInfo)> = apps
        .iter()
        .enumerate()
        .filter_map(|(idx, app)| {
            let score = score_search_match(
                trimmed,
                &[&app.name, &app.app_id],
                &[&app.origin, &app.branch, &app.version],
            )?;
            Some((score, idx, app))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, a)| a).collect()
}

pub(super) fn flatpak_permission_meta(
    perm: FlatpakPermission,
    loc: UiLocale,
) -> (&'static str, &'static str, &'static str) {
    match perm {
        FlatpakPermission::Network => (
            "network-workgroup-symbolic",
            tr(loc, "网络访问", "Network Access"),
            tr(loc, "允许访问互联网与局域网接口", "Allow internet and local network access"),
        ),
        FlatpakPermission::Ipc => (
            "applications-system-symbolic",
            tr(loc, "IPC 共享内存", "IPC Namespace"),
            tr(
                loc,
                "允许跨进程共享内存通信（部分桌面应用需要）",
                "Allow inter-process shared memory (needed by X11/SHM)",
            ),
        ),
        FlatpakPermission::Wayland => (
            "video-display-symbolic",
            tr(loc, "Wayland 原生显示", "Wayland Display"),
            tr(
                loc,
                "允许直连 Wayland 合成器输出画面",
                "Allow native Wayland compositor display access",
            ),
        ),
        FlatpakPermission::X11 => (
            "preferences-desktop-display-symbolic",
            tr(loc, "X11 兼容显示", "X11 / XWayland"),
            tr(
                loc,
                "允许通过 XWayland 兼容协议显示窗口",
                "Allow legacy X11 / XWayland window rendering",
            ),
        ),
        FlatpakPermission::PulseAudio => (
            "audio-speakers-symbolic",
            tr(loc, "音频输出与录音", "Audio (PulseAudio)"),
            tr(
                loc,
                "允许连接 PipeWire 与音频输入输出设备",
                "Allow audio playback and microphone access via PipeWire",
            ),
        ),
        FlatpakPermission::DriGpu => (
            "speedometer-symbolic",
            tr(loc, "GPU DRI 硬件加速", "GPU Acceleration (DRI)"),
            tr(
                loc,
                "允许访问显卡 DRM/DRI 渲染节点",
                "Allow hardware graphics acceleration via DRI render nodes",
            ),
        ),
        FlatpakPermission::AllDevices => (
            "drive-harddisk-symbolic",
            tr(loc, "全部硬件设备", "All Devices"),
            tr(
                loc,
                "开放全部设备节点访问（含游戏手柄与摄像头）",
                "Expose all host device nodes (controllers, webcams, USB)",
            ),
        ),
        FlatpakPermission::Bluetooth => (
            "bluetooth-symbolic",
            tr(loc, "Bluetooth 蓝牙", "Bluetooth"),
            tr(
                loc,
                "允许访问本机蓝牙适配器与无线设备",
                "Allow access to Bluetooth adapters and devices",
            ),
        ),
        FlatpakPermission::FsHome => (
            "user-home-symbolic",
            tr(loc, "Home 主目录读写", "Home Directory"),
            tr(
                loc,
                "允许读写当前用户主目录下的文件",
                "Allow reading and writing files inside your Home folder",
            ),
        ),
        FlatpakPermission::FsHost => (
            "drive-multidisk-symbolic",
            tr(loc, "宿主机全盘访问", "Host Filesystem"),
            tr(
                loc,
                "允许访问宿主机完整目录树（高权限）",
                "Allow access to the entire host filesystem (elevated)",
            ),
        ),
    }
}

fn permission_value(perms: &FlatpakPermissions, perm: FlatpakPermission) -> bool {
    match perm {
        FlatpakPermission::Network => perms.network,
        FlatpakPermission::Ipc => perms.ipc,
        FlatpakPermission::Wayland => perms.wayland,
        FlatpakPermission::X11 => perms.x11,
        FlatpakPermission::PulseAudio => perms.pulseaudio,
        FlatpakPermission::DriGpu => perms.dri_gpu,
        FlatpakPermission::AllDevices => perms.all_devices,
        FlatpakPermission::Bluetooth => perms.bluetooth,
        FlatpakPermission::FsHome => perms.fs_home,
        FlatpakPermission::FsHost => perms.fs_host,
    }
}

/// Build `"pkg-flatpak-sandbox"` card for Domain 8.
pub(super) fn build_flatpak_sandbox_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "Flatpak 应用与沙盒权限控制",
            "Flatpak Apps & Sandbox Permissions",
        ),
        Some(tr(
            loc,
            "可视化管理 Flatpak 应用的网络、显示协议、GPU 与文件系统权限覆写，无需手动编辑配置。",
            "Visually toggle Flatpak network, display, GPU, and filesystem sandbox overrides per app.",
        )),
    );

    let count_badge = gtk4::Label::new(None);
    count_badge.add_css_class("nyx-badge");
    count_badge.add_css_class("nyx-tabular");

    let update_all_btn = make_pill_button(tr(loc, "全部更新", "Update All"), false);
    update_all_btn.set_tooltip_text(Some(tr(
        loc,
        "更新全部已安装的 Flatpak 应用与运行时",
        "Update all installed Flatpak apps and runtimes",
    )));
    update_all_btn.set_sensitive(false);

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新扫描已安装的 Flatpak 应用列表与权限状态",
        "Rescan installed Flatpak apps and sandbox permissions",
    )));

    actions.append(&count_badge);
    actions.append(&update_all_btn);
    actions.append(&refresh_btn);

    let report_state: Rc<RefCell<FlatpakAppsReport>> =
        Rc::new(RefCell::new(FlatpakAppsReport::default()));
    let selected_app: Rc<RefCell<Option<(String, FlatpakScope)>>> = Rc::new(RefCell::new(None));
    let selected_perms: Rc<RefCell<Option<FlatpakPermissions>>> = Rc::new(RefCell::new(None));
    let busy_flag: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let filter_query: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

    let content_host = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    content_host.set_hexpand(true);
    body.append(&content_host);

    let inspector_host = Rc::new(RefCell::new(None::<gtk4::Box>));
    let list_host = Rc::new(RefCell::new(None::<gtk4::Box>));

    let load_permissions_fn: LoadPermsSlot = Rc::new(RefCell::new(None));
    let render_all_fn: VoidHook = Rc::new(RefCell::new(None));

    let render_inspector: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let hooks_c = hooks.clone();
        let rep_ref = Rc::clone(&report_state);
        let sel_ref = Rc::clone(&selected_app);
        let perms_ref = Rc::clone(&selected_perms);
        let busy_ref = Rc::clone(&busy_flag);
        let insp_slot = Rc::clone(&inspector_host);
        let load_perms_slot = Rc::clone(&load_permissions_fn);
        let render_all_slot = Rc::clone(&render_all_fn);

        Rc::new(move || {
            let Some(insp_box) = insp_slot.borrow().clone() else {
                return;
            };
            clear_box_children(&insp_box);

            let sel_opt = sel_ref.borrow().clone();
            let Some((sel_id, sel_scope)) = sel_opt else {
                let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                empty_box.add_css_class("nyx-subcard");
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "请从左侧列表选择一款 Flatpak 应用以查看并调整其沙盒权限。",
                    "Select a Flatpak app from the list to inspect and toggle its sandbox permissions.",
                )));
                empty_lbl.add_css_class("nyx-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_wrap(true);
                empty_lbl.set_xalign(0.0);
                empty_box.append(&empty_lbl);
                insp_box.append(&empty_box);
                return;
            };

            let app_info_opt = rep_ref
                .borrow()
                .apps
                .iter()
                .find(|a| a.app_id == sel_id && a.scope == sel_scope)
                .cloned();
            let Some(app_info) = app_info_opt else {
                return;
            };

            // Selected app summary header
            let head_card = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            head_card.add_css_class("nyx-subcard");

            let top_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
            let icon_w = app_icon_widget(
                Some(app_info.app_id.as_str()),
                "application-x-executable-symbolic",
                32,
            );
            top_row.append(&icon_w);

            let meta_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
            meta_col.add_css_class("nyx-user-content");
            meta_col.set_hexpand(true);

            let title_lbl = gtk4::Label::new(Some(&app_info.name));
            title_lbl.add_css_class("nyx-nav-title");
            title_lbl.add_css_class("nyx-user-content");
            title_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&title_lbl, 34);

            let mut detail_parts = vec![app_info.app_id.clone()];
            if !app_info.version.is_empty() {
                detail_parts.push(app_info.version.clone());
            }
            if !app_info.origin.is_empty() {
                detail_parts.push(app_info.origin.clone());
            }
            if !app_info.size.is_empty() {
                detail_parts.push(app_info.size.clone());
            }
            let sub_lbl = gtk4::Label::new(Some(&detail_parts.join(" · ")));
            sub_lbl.add_css_class("nyx-caption");
            sub_lbl.add_css_class("nyx-user-content");
            sub_lbl.set_halign(gtk4::Align::Start);
            configure_ellipsize(&sub_lbl, 48);

            meta_col.append(&title_lbl);
            meta_col.append(&sub_lbl);
            top_row.append(&meta_col);

            let perms_opt = perms_ref
                .borrow()
                .as_ref()
                .filter(|p| p.app_id == app_info.app_id)
                .cloned();

            let ovr_badge = gtk4::Label::new(None);
            match &perms_opt {
                Some(p) if p.has_user_overrides => {
                    set_badge_state(
                        &ovr_badge,
                        BadgeKind::Warn,
                        tr(loc, "已覆写", "Overridden"),
                    );
                }
                Some(_) => {
                    set_badge_state(
                        &ovr_badge,
                        BadgeKind::Ok,
                        tr(loc, "默认权限", "Default"),
                    );
                }
                None => {
                    set_badge_state(
                        &ovr_badge,
                        BadgeKind::Neutral,
                        tr(loc, "读取中…", "Loading..."),
                    );
                }
            }
            ovr_badge.set_valign(gtk4::Align::Center);
            top_row.append(&ovr_badge);
            head_card.append(&top_row);

            // Action row: Launch, Reset Overrides, Uninstall
            let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            let launch_btn = gtk4::Button::with_label(tr(loc, "启动", "Launch"));
            launch_btn.add_css_class("nyx-action-primary");
            set_pointer(&launch_btn);

            let reset_btn = make_pill_button(tr(loc, "重置权限", "Reset Overrides"), false);
            let uninstall_btn = gtk4::Button::with_label(tr(loc, "卸载", "Uninstall"));
            uninstall_btn.add_css_class("nyx-action-danger");
            set_pointer(&uninstall_btn);

            let ro = rt_c.read_only_mode;
            let busy_now = busy_ref.get();
            if ro {
                for b in [&launch_btn, &reset_btn, &uninstall_btn] {
                    b.set_sensitive(false);
                    b.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
                }
            } else {
                launch_btn.set_sensitive(!busy_now);
                reset_btn.set_sensitive(
                    !busy_now && perms_opt.as_ref().is_some_and(|p| p.has_user_overrides),
                );
                uninstall_btn.set_sensitive(!busy_now);
            }

            {
                let rt_l = rt_c.clone();
                let coord_l = coord_c.clone();
                let app_id = app_info.app_id.clone();
                let app_name = app_info.name.clone();
                launch_btn.connect_clicked(move |btn| {
                    if rt_l.read_only_mode {
                        return;
                    }
                    btn.set_sensitive(false);
                    let btn_done = btn.clone();
                    let coord_done = coord_l.clone();
                    let id_bg = app_id.clone();
                    let name_done = app_name.clone();
                    coord_l.spawn_scoped(
                        &rt_l,
                        async move {
                            tokio::task::spawn_blocking(move || launch_flatpak_app(&id_bg))
                                .await
                                .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
                        },
                        move |res| {
                            btn_done.set_sensitive(true);
                            match res {
                                Ok(_) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => {
                                            format!("已启动 Flatpak 应用：{name_done}")
                                        }
                                        UiLocale::EnUs => format!("Launched {name_done}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                                Err(err) => {
                                    let msg = match loc {
                                        UiLocale::ZhCn => format!("启动失败：{err}"),
                                        UiLocale::EnUs => format!("Launch failed: {err}"),
                                    };
                                    coord_done.toast(&msg);
                                }
                            }
                        },
                    );
                });
            }

            {
                let rt_r = rt_c.clone();
                let coord_r = coord_c.clone();
                let app_id = app_info.app_id.clone();
                let app_name = app_info.name.clone();
                let busy_r = Rc::clone(&busy_ref);
                let load_slot = Rc::clone(&load_perms_slot);
                reset_btn.connect_clicked(move |btn| {
                    if rt_r.read_only_mode || busy_r.get() {
                        return;
                    }
                    let heading = match loc {
                        UiLocale::ZhCn => format!("重置 {app_name} 的沙盒权限覆写？"),
                        UiLocale::EnUs => format!("Reset sandbox overrides for {app_name}?"),
                    };
                    let body = match loc {
                        UiLocale::ZhCn => {
                            format!("将清除 {app_id} 的全部用户级沙盒覆写并恢复应用默认权限。")
                        }
                        UiLocale::EnUs => {
                            format!("Clears all user sandbox overrides for {app_id} and restores defaults.")
                        }
                    };
                    let rt_go = rt_r.clone();
                    let coord_go = coord_r.clone();
                    let id_go = app_id.clone();
                    let name_go = app_name.clone();
                    let busy_go = Rc::clone(&busy_r);
                    let load_go = Rc::clone(&load_slot);
                    confirm_destructive(
                        Some(btn),
                        &heading,
                        &body,
                        tr(loc, "重置权限", "Reset Overrides"),
                        move || {
                            busy_go.set(true);
                            let id_bg = id_go.clone();
                            let id_done = id_go.clone();
                            let busy_done = Rc::clone(&busy_go);
                            let coord_done = coord_go.clone();
                            let load_done = Rc::clone(&load_go);
                            coord_go.spawn_scoped(
                                &rt_go,
                                async move { reset_flatpak_overrides(&id_bg).await },
                                move |res| {
                                    busy_done.set(false);
                                    match res {
                                        Ok(()) => {
                                            let msg = match loc {
                                                UiLocale::ZhCn => {
                                                    format!("已重置 {name_go} 的用户沙盒权限")
                                                }
                                                UiLocale::EnUs => {
                                                    format!("Reset sandbox overrides for {name_go}")
                                                }
                                            };
                                            coord_done.toast(&msg);
                                            if let Some(ref load_fn) = *load_done.borrow() {
                                                load_fn(id_done);
                                            }
                                        }
                                        Err(err) => {
                                            let msg = match loc {
                                                UiLocale::ZhCn => format!("重置权限失败：{err}"),
                                                UiLocale::EnUs => format!("Reset failed: {err}"),
                                            };
                                            coord_done.toast(&msg);
                                        }
                                    }
                                },
                            );
                        },
                    );
                });
            }

            {
                let rt_u = rt_c.clone();
                let coord_u = coord_c.clone();
                let shared_u = shared_c.clone();
                let hooks_u = hooks_c.clone();
                let app_id = app_info.app_id.clone();
                let app_name = app_info.name.clone();
                let scope = app_info.scope;
                let busy_u = Rc::clone(&busy_ref);
                let rep_u = Rc::clone(&rep_ref);
                let sel_u = Rc::clone(&sel_ref);
                let perms_u = Rc::clone(&perms_ref);
                let render_slot = Rc::clone(&render_all_slot);
                uninstall_btn.connect_clicked(move |btn| {
                    if rt_u.read_only_mode || busy_u.get() {
                        return;
                    }
                    let scope_lbl = format_flatpak_scope_label(scope, loc);
                    let heading = match loc {
                        UiLocale::ZhCn => format!("卸载 Flatpak 应用 {app_name}？"),
                        UiLocale::EnUs => format!("Uninstall Flatpak app {app_name}?"),
                    };
                    let body = match loc {
                        UiLocale::ZhCn => {
                            format!("将从{scope_lbl}范围卸载 {app_name} ({app_id})。")
                        }
                        UiLocale::EnUs => {
                            format!("Uninstalls {app_name} ({app_id}) from {scope_lbl} scope.")
                        }
                    };
                    let rt_go = rt_u.clone();
                    let coord_go = coord_u.clone();
                    let shared_go = shared_u.clone();
                    let hooks_go = hooks_u.clone();
                    let id_go = app_id.clone();
                    let name_go = app_name.clone();
                    let busy_go = Rc::clone(&busy_u);
                    let rep_go = Rc::clone(&rep_u);
                    let sel_go = Rc::clone(&sel_u);
                    let perms_go = Rc::clone(&perms_u);
                    let render_go = Rc::clone(&render_slot);

                    confirm_destructive(
                        Some(btn),
                        &heading,
                        &body,
                        tr(loc, "确认卸载", "Uninstall"),
                        move || {
                            busy_go.set(true);
                            let id_bg = id_go.clone();
                            let busy_done = Rc::clone(&busy_go);
                            let coord_done = coord_go.clone();
                            let shared_done = shared_go.clone();
                            let hooks_done = hooks_go.clone();
                            let rep_done = Rc::clone(&rep_go);
                            let sel_done = Rc::clone(&sel_go);
                            let perms_done = Rc::clone(&perms_go);
                            let render_done = Rc::clone(&render_go);

                            coord_go.spawn_scoped(
                                &rt_go,
                                async move {
                                    uninstall_flatpak_app(&id_bg, scope).await?;
                                    let (new_rep, apps_res) = tokio::join!(
                                        probe_flatpak_apps(),
                                        tokio::task::spawn_blocking(scan_desktop_apps),
                                    );
                                    Ok::<_, SystemOpsError>((
                                        new_rep,
                                        apps_res.unwrap_or_default(),
                                    ))
                                },
                                move |res| {
                                    busy_done.set(false);
                                    match res {
                                        Ok((new_rep, desktop_apps)) => {
                                            let next_sel = new_rep
                                                .apps
                                                .first()
                                                .map(|a| (a.app_id.clone(), a.scope));
                                            *rep_done.borrow_mut() = new_rep;
                                            *sel_done.borrow_mut() = next_sel;
                                            *perms_done.borrow_mut() = None;

                                            let new_idx = DesktopAppIndex::from_apps(&desktop_apps);
                                            *shared_done.desktop_apps.borrow_mut() = desktop_apps;
                                            *shared_done.app_index.borrow_mut() = new_idx;
                                            hooks_done.trigger_browser();

                                            let msg = match loc {
                                                UiLocale::ZhCn => {
                                                    format!("已卸载 Flatpak 应用：{name_go}")
                                                }
                                                UiLocale::EnUs => format!("Uninstalled {name_go}"),
                                            };
                                            coord_done.toast(&msg);
                                            if let Some(ref rf) = *render_done.borrow() {
                                                rf();
                                            }
                                        }
                                        Err(SystemOpsError::PermissionDenied(_)) => {
                                            coord_done.toast(tr(
                                                loc,
                                                "已取消卸载授权，应用状态未变更。",
                                                "Authorization cancelled; Flatpak app unchanged.",
                                            ));
                                        }
                                        Err(err) => {
                                            let msg = match loc {
                                                UiLocale::ZhCn => format!("卸载失败：{err}"),
                                                UiLocale::EnUs => format!("Uninstall failed: {err}"),
                                            };
                                            coord_done.toast(&msg);
                                        }
                                    }
                                },
                            );
                        },
                    );
                });
            }

            btn_row.append(&launch_btn);
            btn_row.append(&reset_btn);
            btn_row.append(&uninstall_btn);
            head_card.append(&btn_row);
            insp_box.append(&head_card);

            let raw_exp = gtk4::Expander::builder()
                .label(tr(loc, "查看原始用户覆写", "Raw User Overrides"))
                .expanded(false)
                .build();
            let raw_lbl = gtk4::Label::new(None);
            raw_lbl.add_css_class("nyx-caption");
            raw_lbl.set_halign(gtk4::Align::Start);
            raw_lbl.set_selectable(true);
            raw_lbl.set_wrap(true);
            raw_lbl.set_xalign(0.0);
            if let Some(ref perms) = perms_opt {
                if perms.raw_overrides.is_empty() {
                    raw_lbl.set_text(tr(
                        loc,
                        "当前无用户级覆写条目。",
                        "No user override entries.",
                    ));
                } else {
                    raw_lbl.add_css_class("nyx-user-content");
                    raw_lbl.set_text(&perms.raw_overrides);
                }
            }
            let raw_wrap = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
            raw_wrap.add_css_class("nyx-subcard");
            raw_wrap.append(&raw_lbl);
            raw_exp.set_child(Some(&raw_wrap));

            // 10 visual Flatseal-style sandbox switches
            if let Some(perms) = perms_opt {
                let perm_grid = gtk4::Grid::builder()
                    .column_spacing(8)
                    .row_spacing(8)
                    .column_homogeneous(true)
                    .hexpand(true)
                    .build();

                for (idx, perm) in FlatpakPermission::ALL.into_iter().enumerate() {
                    let (icon_name, title, desc) = flatpak_permission_meta(perm, loc);
                    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                    row.add_css_class("nyx-subcard");

                    let ic = safe_icon(Some(icon_name), "security-high-symbolic");
                    ic.set_pixel_size(18);
                    ic.set_valign(gtk4::Align::Center);
                    row.append(&ic);

                    let txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                    txt_col.set_hexpand(true);
                    let t_lbl = gtk4::Label::new(Some(title));
                    t_lbl.add_css_class("nyx-nav-title");
                    t_lbl.set_halign(gtk4::Align::Start);
                    let d_lbl = gtk4::Label::new(Some(desc));
                    d_lbl.add_css_class("nyx-caption");
                    d_lbl.set_halign(gtk4::Align::Start);
                    d_lbl.set_wrap(true);
                    d_lbl.set_xalign(0.0);
                    txt_col.append(&t_lbl);
                    txt_col.append(&d_lbl);
                    row.append(&txt_col);

                    let active_val = permission_value(&perms, perm);
                    let sw = gtk4::Switch::builder()
                        .active(active_val)
                        .state(active_val)
                        .valign(gtk4::Align::Center)
                        .build();
                    set_pointer(&sw);
                    if rt_c.read_only_mode || busy_now {
                        sw.set_sensitive(false);
                        if rt_c.read_only_mode {
                            sw.set_tooltip_text(Some(tr(
                                loc,
                                "只读预览模式",
                                "Read-only preview",
                            )));
                        }
                    }

                    let sw_guard = Rc::new(Cell::new(false));
                    let rt_s = rt_c.clone();
                    let coord_s = coord_c.clone();
                    let app_id_s = app_info.app_id.clone();
                    let perms_s = Rc::clone(&perms_ref);
                    let busy_s = Rc::clone(&busy_ref);
                    let ovr_badge_s = ovr_badge.clone();
                    let reset_btn_s = reset_btn.clone();
                    let raw_lbl_s = raw_lbl.clone();
                    sw.connect_state_set(move |widget, want| {
                        if sw_guard.get() {
                            return glib::Propagation::Proceed;
                        }
                        if rt_s.read_only_mode {
                            return glib::Propagation::Stop;
                        }
                        widget.set_sensitive(false);
                        let id_bg = app_id_s.clone();
                        let sw_done = widget.clone();
                        let guard_done = Rc::clone(&sw_guard);
                        let perms_done = Rc::clone(&perms_s);
                        let busy_done = Rc::clone(&busy_s);
                        let ovr_done = ovr_badge_s.clone();
                        let reset_done = reset_btn_s.clone();
                        let raw_done = raw_lbl_s.clone();
                        let coord_done = coord_s.clone();
                        let rt_done = rt_s.clone();

                        coord_s.spawn_scoped(
                            &rt_s,
                            async move {
                                set_flatpak_permission(&id_bg, perm, want).await?;
                                probe_flatpak_permissions(&id_bg).await
                            },
                            move |res| {
                                sw_done.set_sensitive(!rt_done.read_only_mode);
                                match res {
                                    Ok(updated) => {
                                        let actual = permission_value(&updated, perm);
                                        guard_done.set(true);
                                        sw_done.set_active(actual);
                                        sw_done.set_state(actual);
                                        guard_done.set(false);

                                        if updated.has_user_overrides {
                                            set_badge_state(
                                                &ovr_done,
                                                BadgeKind::Warn,
                                                tr(loc, "已覆写", "Overridden"),
                                            );
                                        } else {
                                            set_badge_state(
                                                &ovr_done,
                                                BadgeKind::Ok,
                                                tr(loc, "默认权限", "Default"),
                                            );
                                        }
                                        reset_done.set_sensitive(
                                            !rt_done.read_only_mode
                                                && !busy_done.get()
                                                && updated.has_user_overrides,
                                        );
                                        if updated.raw_overrides.is_empty() {
                                            raw_done.remove_css_class("nyx-user-content");
                                            raw_done.set_text(tr(
                                                loc,
                                                "当前无用户级覆写条目。",
                                                "No user override entries.",
                                            ));
                                        } else {
                                            raw_done.add_css_class("nyx-user-content");
                                            raw_done.set_text(&updated.raw_overrides);
                                        }
                                        *perms_done.borrow_mut() = Some(updated);

                                        let msg = match (actual, loc) {
                                            (true, UiLocale::ZhCn) => format!("已允许：{title}"),
                                            (false, UiLocale::ZhCn) => format!("已禁止：{title}"),
                                            (true, UiLocale::EnUs) => format!("Allowed: {title}"),
                                            (false, UiLocale::EnUs) => format!("Denied: {title}"),
                                        };
                                        coord_done.toast(&msg);
                                    }
                                    Err(err) => {
                                        guard_done.set(true);
                                        sw_done.set_active(!want);
                                        sw_done.set_state(!want);
                                        guard_done.set(false);
                                        let msg = match loc {
                                            UiLocale::ZhCn => format!("修改沙盒权限失败：{err}"),
                                            UiLocale::EnUs => {
                                                format!("Failed updating permission: {err}")
                                            }
                                        };
                                        coord_done.toast(&msg);
                                    }
                                }
                            },
                        );
                        glib::Propagation::Stop
                    });

                    row.append(&sw);
                    perm_grid.attach(&row, (idx % 2) as i32, (idx / 2) as i32, 1, 1);
                }
                insp_box.append(&perm_grid);
                insp_box.append(&raw_exp);
            }
        })
    };

    // Separate callback for refreshing inspector cleanly after a switch mutation
    let render_inspector_post_switch = Rc::clone(&render_inspector);

    let load_permissions: Rc<dyn Fn(String)> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let perms_ref = Rc::clone(&selected_perms);
        let sel_ref = Rc::clone(&selected_app);
        let insp_render = Rc::clone(&render_inspector);
        Rc::new(move |app_id: String| {
            *perms_ref.borrow_mut() = None;
            insp_render();
            if rt_c.read_only_mode {
                return;
            }
            let id_bg = app_id.clone();
            let id_done = app_id;
            let perms_done = Rc::clone(&perms_ref);
            let sel_done = Rc::clone(&sel_ref);
            let coord_done = coord_c.clone();
            let insp_done = Rc::clone(&insp_render);
            coord_c.spawn_scoped(
                &rt_c,
                async move { probe_flatpak_permissions(&id_bg).await },
                move |res| {
                    let still_selected = sel_done
                        .borrow()
                        .as_ref()
                        .is_some_and(|(id, _)| id == &id_done);
                    if !still_selected {
                        return;
                    }
                    match res {
                        Ok(perms) => {
                            *perms_done.borrow_mut() = Some(perms);
                            insp_done();
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("读取 Flatpak 权限失败：{err}"),
                                UiLocale::EnUs => {
                                    format!("Failed reading Flatpak permissions: {err}")
                                }
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        })
    };
    *load_permissions_fn.borrow_mut() = Some(Rc::clone(&load_permissions));

    let render_list: Rc<dyn Fn()> = {
        let rep_ref = Rc::clone(&report_state);
        let sel_ref = Rc::clone(&selected_app);
        let query_ref = Rc::clone(&filter_query);
        let list_slot = Rc::clone(&list_host);
        let load_fn = Rc::clone(&load_permissions);
        let sel_btn_map: Rc<RefCell<Vec<(String, FlatpakScope, gtk4::Button)>>> =
            Rc::new(RefCell::new(Vec::new()));

        Rc::new(move || {
            let Some(list_box) = list_slot.borrow().clone() else {
                return;
            };
            clear_box_children(&list_box);
            sel_btn_map.borrow_mut().clear();

            let rep = rep_ref.borrow();
            let q = query_ref.borrow().clone();
            let filtered = filter_flatpak_apps(&rep.apps, &q);
            if filtered.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "未找到匹配的 Flatpak 应用。",
                    "No matching Flatpak applications found.",
                )));
                empty.add_css_class("nyx-caption");
                empty.set_halign(gtk4::Align::Start);
                list_box.append(&empty);
                return;
            }

            let cur_sel = sel_ref.borrow().clone();
            for app in filtered {
                let is_sel = cur_sel
                    .as_ref()
                    .is_some_and(|(id, sc)| id == &app.app_id && *sc == app.scope);

                let row_inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                let ic = app_icon_widget(
                    Some(app.app_id.as_str()),
                    "application-x-executable-symbolic",
                    24,
                );
                row_inner.append(&ic);

                let col = gtk4::Box::new(gtk4::Orientation::Vertical, 1);
                col.add_css_class("nyx-user-content");
                col.set_hexpand(true);
                let n_lbl = gtk4::Label::new(Some(&app.name));
                n_lbl.add_css_class("nyx-nav-title");
                n_lbl.add_css_class("nyx-user-content");
                n_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&n_lbl, 22);

                let id_lbl = gtk4::Label::new(Some(&app.app_id));
                id_lbl.add_css_class("nyx-caption");
                id_lbl.add_css_class("nyx-user-content");
                id_lbl.set_halign(gtk4::Align::Start);
                configure_ellipsize(&id_lbl, 26);

                col.append(&n_lbl);
                col.append(&id_lbl);
                row_inner.append(&col);

                let sc_badge = gtk4::Label::new(Some(format_flatpak_scope_label(app.scope, loc)));
                sc_badge.add_css_class("nyx-badge");
                sc_badge.set_valign(gtk4::Align::Center);
                row_inner.append(&sc_badge);

                let btn = gtk4::Button::builder().child(&row_inner).build();
                btn.add_css_class("nyx-subcard");
                if is_sel {
                    btn.add_css_class("selected");
                }
                set_pointer(&btn);

                sel_btn_map
                    .borrow_mut()
                    .push((app.app_id.clone(), app.scope, btn.clone()));

                let target_id = app.app_id.clone();
                let target_scope = app.scope;
                let sel_c = Rc::clone(&sel_ref);
                let load_c = Rc::clone(&load_fn);
                let map_c = Rc::clone(&sel_btn_map);
                btn.connect_clicked(move |_| {
                    *sel_c.borrow_mut() = Some((target_id.clone(), target_scope));
                    for (id, sc, b) in map_c.borrow().iter() {
                        if *id == target_id && *sc == target_scope {
                            b.add_css_class("selected");
                        } else {
                            b.remove_css_class("selected");
                        }
                    }
                    load_c(target_id.clone());
                });

                list_box.append(&btn);
            }
        })
    };

    let render_all: Rc<dyn Fn()> = {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let rep_ref = Rc::clone(&report_state);
        let sel_ref = Rc::clone(&selected_app);
        let query_ref = Rc::clone(&filter_query);
        let busy_ref = Rc::clone(&busy_flag);
        let badge_w = count_badge.clone();
        let upd_w = update_all_btn.clone();
        let host = content_host.clone();
        let insp_slot = Rc::clone(&inspector_host);
        let list_slot = Rc::clone(&list_host);
        let list_render = Rc::clone(&render_list);
        let insp_render = Rc::clone(&render_inspector_post_switch);
        let load_fn = Rc::clone(&load_permissions);

        Rc::new(move || {
            let rep = rep_ref.borrow().clone();
            badge_w.set_text(&format_flatpak_count_badge(&rep, loc));
            if rep.flatpak_installed && !rep.apps.is_empty() {
                badge_w.add_css_class("nyx-badge-accent");
            } else {
                badge_w.remove_css_class("nyx-badge-accent");
            }

            if rt_c.read_only_mode {
                upd_w.set_sensitive(false);
                upd_w.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
            } else {
                upd_w.set_sensitive(
                    rep.flatpak_installed && !rep.apps.is_empty() && !busy_ref.get(),
                );
            }

            clear_box_children(&host);
            *insp_slot.borrow_mut() = None;
            *list_slot.borrow_mut() = None;

            if !rep.flatpak_installed {
                let guide = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
                guide.add_css_class("nyx-subcard");
                let ic = safe_icon(Some("package-x-generic-symbolic"), "emblem-system-symbolic");
                ic.set_pixel_size(24);
                ic.set_valign(gtk4::Align::Center);
                guide.append(&ic);

                let txt_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
                txt_col.set_hexpand(true);
                let h_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "当前系统尚未安装 Flatpak 运行时",
                    "Flatpak is not installed on this system",
                )));
                h_lbl.add_css_class("nyx-nav-title");
                h_lbl.set_halign(gtk4::Align::Start);

                let d_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "如需运行沙盒化桌面软件并在此管理权限，可前往仓库与滚更工作区搜索安装 flatpak 软件包，随后点击刷新。",
                    "To run sandboxed desktop apps and toggle permissions here, install the flatpak package from Repos & Upgrade and click Refresh.",
                )));
                d_lbl.add_css_class("nyx-caption");
                d_lbl.set_halign(gtk4::Align::Start);
                d_lbl.set_wrap(true);
                d_lbl.set_xalign(0.0);
                txt_col.append(&h_lbl);
                txt_col.append(&d_lbl);
                guide.append(&txt_col);

                let jump_btn = make_pill_button(tr(loc, "前往搜索安装", "Open Repo Search"), false);
                jump_btn.set_tooltip_text(Some(tr(
                    loc,
                    "跳转到软件仓库搜索安装 flatpak 软件包",
                    "Switch to Repo Search to install flatpak package",
                )));
                let coord_j = coord_c.clone();
                jump_btn.connect_clicked(move |_| {
                    coord_j.navigate_to(
                        selandia_ipc::StudioTab::PackagesSecurity,
                        "pkg-repo-search",
                    );
                });
                guide.append(&jump_btn);
                host.append(&guide);
                return;
            }

            if let Some(ref err) = rep.error {
                let err_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                err_box.add_css_class("nyx-subcard");
                let err_lbl = gtk4::Label::new(Some(err));
                err_lbl.add_css_class("nyx-caption");
                err_lbl.add_css_class("nyx-user-content");
                err_lbl.set_halign(gtk4::Align::Start);
                err_lbl.set_wrap(true);
                err_box.append(&err_lbl);
                host.append(&err_box);
                return;
            }

            if rep.apps.is_empty() {
                let empty_box = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                empty_box.add_css_class("nyx-subcard");
                let empty_lbl = gtk4::Label::new(Some(tr(
                    loc,
                    "已检测到 Flatpak 运行时，当前尚未安装任何应用。",
                    "Flatpak runtime detected, with no Flatpak applications installed yet.",
                )));
                empty_lbl.add_css_class("nyx-caption");
                empty_lbl.set_halign(gtk4::Align::Start);
                empty_lbl.set_wrap(true);
                empty_box.append(&empty_lbl);
                host.append(&empty_box);
                return;
            }

            // Ensure valid selection
            if sel_ref.borrow().is_none()
                && let Some(first) = rep.apps.first()
            {
                *sel_ref.borrow_mut() = Some((first.app_id.clone(), first.scope));
                load_fn(first.app_id.clone());
            }

            let split = gtk4::Box::new(gtk4::Orientation::Horizontal, 12);
            split.set_hexpand(true);

            let left_col = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
            left_col.set_size_request(280, -1);

            let search_entry = gtk4::SearchEntry::builder()
                .placeholder_text(tr(
                    loc,
                    "筛选 Flatpak 应用名称或标识…",
                    "Filter Flatpak apps by name or ID...",
                ))
                .text(query_ref.borrow().as_str())
                .build();
            left_col.append(&search_entry);

            let list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 5);
            let list_scroll = gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .vscrollbar_policy(gtk4::PolicyType::Automatic)
                .min_content_height(300)
                .max_content_height(460)
                .child(&list_box)
                .build();
            left_col.append(&list_scroll);

            let right_col = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            right_col.set_hexpand(true);

            *list_slot.borrow_mut() = Some(list_box);
            *insp_slot.borrow_mut() = Some(right_col.clone());

            {
                let q_ref = Rc::clone(&query_ref);
                let rl = Rc::clone(&list_render);
                search_entry.connect_search_changed(move |entry| {
                    *q_ref.borrow_mut() = entry.text().to_string();
                    rl();
                });
            }

            split.append(&left_col);
            split.append(&right_col);
            host.append(&split);

            list_render();
            insp_render();
        })
    };
    *render_all_fn.borrow_mut() = Some(Rc::clone(&render_all));

    // Initial state (non-blocking)
    render_all();

    if !runtime.read_only_mode {
        let rep_ref = Rc::clone(&report_state);
        let ra = Rc::clone(&render_all);
        coord.spawn_scoped(runtime, probe_flatpak_apps(), move |rep| {
            *rep_ref.borrow_mut() = rep;
            ra();
        });
    }

    // Refresh button
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let rep_ref = Rc::clone(&report_state);
        let sel_ref = Rc::clone(&selected_app);
        let perms_ref = Rc::clone(&selected_perms);
        let ra = Rc::clone(&render_all);
        refresh_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode {
                return;
            }
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let rep_done = Rc::clone(&rep_ref);
            let sel_done = Rc::clone(&sel_ref);
            let perms_done = Rc::clone(&perms_ref);
            let ra_done = Rc::clone(&ra);
            let coord_done = coord_c.clone();
            let cur_sel_id = sel_ref.borrow().as_ref().map(|(id, _)| id.clone());

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let rep = probe_flatpak_apps().await;
                    let perms = if let Some(id) = cur_sel_id
                        && rep.apps.iter().any(|a| a.app_id == id)
                    {
                        probe_flatpak_permissions(&id).await.ok()
                    } else {
                        None
                    };
                    (rep, perms)
                },
                move |(rep, perms)| {
                    btn_done.set_sensitive(true);
                    let keep_sel = sel_done
                        .borrow()
                        .as_ref()
                        .is_some_and(|(id, sc)| rep.apps.iter().any(|a| a.app_id == *id && a.scope == *sc));
                    if !keep_sel {
                        *sel_done.borrow_mut() = None;
                    }
                    *rep_done.borrow_mut() = rep;
                    *perms_done.borrow_mut() = perms;
                    ra_done();
                    coord_done.toast(tr(
                        loc,
                        "已刷新 Flatpak 应用与权限状态。",
                        "Refreshed Flatpak apps and permissions.",
                    ));
                },
            );
        });
    }

    // Update All button
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let rep_ref = Rc::clone(&report_state);
        let sel_ref = Rc::clone(&selected_app);
        let perms_ref = Rc::clone(&selected_perms);
        let busy_ref = Rc::clone(&busy_flag);
        let ra = Rc::clone(&render_all);
        update_all_btn.connect_clicked(move |btn| {
            if rt_c.read_only_mode || busy_ref.get() {
                return;
            }
            busy_ref.set(true);
            btn.set_sensitive(false);
            let btn_done = btn.clone();
            let busy_done = Rc::clone(&busy_ref);
            let rep_done = Rc::clone(&rep_ref);
            let sel_done = Rc::clone(&sel_ref);
            let perms_done = Rc::clone(&perms_ref);
            let ra_done = Rc::clone(&ra);
            let coord_done = coord_c.clone();
            let cur_sel_id = sel_ref.borrow().as_ref().map(|(id, _)| id.clone());

            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let summary = update_all_flatpaks().await?;
                    let rep = probe_flatpak_apps().await;
                    let perms = if let Some(id) = cur_sel_id
                        && rep.apps.iter().any(|a| a.app_id == id)
                    {
                        probe_flatpak_permissions(&id).await.ok()
                    } else {
                        None
                    };
                    Ok::<_, SystemOpsError>((summary, rep, perms))
                },
                move |res| {
                    busy_done.set(false);
                    btn_done.set_sensitive(true);
                    match res {
                        Ok((_summary, rep, perms)) => {
                            let keep_sel = sel_done
                                .borrow()
                                .as_ref()
                                .is_some_and(|(id, sc)| {
                                    rep.apps.iter().any(|a| a.app_id == *id && a.scope == *sc)
                                });
                            if !keep_sel {
                                *sel_done.borrow_mut() = None;
                            }
                            *rep_done.borrow_mut() = rep;
                            *perms_done.borrow_mut() = perms;
                            ra_done();
                            coord_done.toast(tr(
                                loc,
                                "已完成全部 Flatpak 应用更新。",
                                "Updated all Flatpak applications.",
                            ));
                        }
                        Err(SystemOpsError::PermissionDenied(_)) => {
                            coord_done.toast(tr(
                                loc,
                                "已取消 Flatpak 更新授权。",
                                "Flatpak update authorization cancelled.",
                            ));
                        }
                        Err(err) => {
                            let msg = match loc {
                                UiLocale::ZhCn => format!("Flatpak 更新失败：{err}"),
                                UiLocale::EnUs => format!("Flatpak update failed: {err}"),
                            };
                            coord_done.toast(&msg);
                        }
                    }
                },
            );
        });
    }

    card
}
