//! Shared state handle, formatters, search filter, and permission metadata for Flatpak sandbox UI.
//!
//! - **What this file owns**: `LoadPermsSlot`, `FlatpakSandboxState`,
//!   `format_flatpak_count_badge`, `format_flatpak_scope_label`, `filter_flatpak_apps`,
//!   `flatpak_permission_meta`, and `permission_value`.
//! - **Explicitly does NOT touch**: Never spawns Flatpak subprocesses or builds GTK containers.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{FlatpakAppInfo, FlatpakAppsReport, FlatpakPermission, FlatpakPermissions, FlatpakScope};

use super::super::shared::{AppControlShared, DomainSyncHooks, VoidHook};
use crate::domains::{DomainCoordinator, score_search_match};
use crate::runtime::StudioRuntime;

pub(super) type LoadPermsSlot = Rc<RefCell<Option<Rc<dyn Fn(String)>>>>;

#[derive(Clone)]
pub(super) struct FlatpakSandboxState {
    pub runtime: StudioRuntime,
    pub coord: DomainCoordinator,
    pub shared: AppControlShared,
    pub hooks: DomainSyncHooks,
    pub report_state: Rc<RefCell<FlatpakAppsReport>>,
    pub probed_once: Rc<Cell<bool>>,
    pub selected_app: Rc<RefCell<Option<(String, FlatpakScope)>>>,
    pub selected_perms: Rc<RefCell<Option<FlatpakPermissions>>>,
    pub busy_flag: Rc<Cell<bool>>,
    pub filter_query: Rc<RefCell<String>>,
    pub content_host: gtk4::Box,
    pub count_badge: gtk4::Label,
    pub inspector_host: Rc<RefCell<Option<glib::WeakRef<gtk4::Box>>>>,
    pub list_host: Rc<RefCell<Option<glib::WeakRef<gtk4::Box>>>>,
    pub load_permissions_fn: LoadPermsSlot,
    pub render_all_fn: VoidHook,
    pub refresh_btn_weak: glib::WeakRef<gtk4::Button>,
    pub update_all_weak: glib::WeakRef<gtk4::Button>,
}

pub(in crate::domains::packages_security) fn format_flatpak_count_badge(report: &FlatpakAppsReport, loc: UiLocale) -> String {
    if !report.flatpak_installed {
        return tr(loc, "未安装 Flatpak", "Flatpak Not Installed").to_string();
    }
    let n = report.apps.len();
    match loc {
        UiLocale::ZhCn => format!("{n} 款 Flatpak 应用"),
        UiLocale::EnUs => format!("{n} Flatpak Apps"),
    }
}

pub(in crate::domains::packages_security) fn format_flatpak_scope_label(scope: FlatpakScope, loc: UiLocale) -> &'static str {
    match scope {
        FlatpakScope::User => tr(loc, "用户", "User"),
        FlatpakScope::System => tr(loc, "系统", "System"),
    }
}

pub(in crate::domains::packages_security) fn filter_flatpak_apps<'a>(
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

pub(in crate::domains::packages_security) fn flatpak_permission_meta(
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

pub(super) fn permission_value(perms: &FlatpakPermissions, perm: FlatpakPermission) -> bool {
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
