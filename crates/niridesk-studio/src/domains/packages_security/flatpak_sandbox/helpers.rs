//! Shared state handle, display sanitizers, render-slot helper, formatters, search filter, and
//! permission metadata for Flatpak sandbox UI.
//!
//! - **What this file owns**: `LoadPermsSlot`, `WeakLoadPermsSlot`, `WeakVoidHook`,
//!   `FlatpakSandboxState`, `trigger_render_slot`, `sanitize_flatpak_single_line`,
//!   `sanitize_flatpak_overrides_display`, `format_flatpak_count_badge`,
//!   `format_flatpak_scope_label`, `filter_flatpak_apps`, `flatpak_permission_meta`, and
//!   `permission_value`.
//! - **Explicitly does NOT touch**: Never spawns Flatpak subprocesses or builds GTK containers.
//! - **Lifecycle & safety invariants**: `FlatpakSandboxState` stores only `Weak` / `glib::WeakRef`
//!   handles to widgets and callback slots so async completions and `render_inspector` never form
//!   strong reference cycles. Display sanitizers strip ANSI escapes, the canonical 17-char
//!   Bidi/BOM/ZWSP set, and control chars (collapsing whitespace before `is_control()`) strictly
//!   for UI display; never pass sanitized strings to backend Flatpak commands.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppInfo, FlatpakAppsReport, FlatpakPermission, FlatpakPermissions, FlatpakScope,
    sanitize_terminal_text,
};

use super::super::shared::{AppControlShared, DomainSyncHooks};
use crate::domains::{DomainCoordinator, score_search_match};
use crate::runtime::StudioRuntime;

pub(super) type LoadPermsSlot = Rc<RefCell<Option<Rc<dyn Fn(String)>>>>;
pub(super) type WeakLoadPermsSlot = Weak<RefCell<Option<Rc<dyn Fn(String)>>>>;
pub(super) type WeakVoidHook = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

/// Upper bound on single-line Flatpak display metadata (app names, IDs, versions, origins, sizes).
pub(super) const MAX_FLATPAK_LABEL_CHARS: usize = 128;
/// Upper bound on single-line backend error/summary text rendered in toasts and status labels.
pub(super) const MAX_FLATPAK_ERROR_CHARS: usize = 200;
/// Upper bound on multiline raw user override text rendered inside the disclosure expander.
pub(super) const MAX_FLATPAK_OVERRIDES_CHARS: usize = 8192;
/// Upper byte bound scanned from untrusted display text before UTF-8-safe truncation.
const MAX_FLATPAK_SCAN_BYTES: usize = 64 * 1024;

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
    pub content_host_weak: glib::WeakRef<gtk4::Box>,
    pub count_badge_weak: glib::WeakRef<gtk4::Label>,
    pub inspector_host: Rc<RefCell<Option<glib::WeakRef<gtk4::Box>>>>,
    pub list_host: Rc<RefCell<Option<glib::WeakRef<gtk4::Box>>>>,
    pub load_permissions_fn: WeakLoadPermsSlot,
    pub render_all_fn: WeakVoidHook,
    pub refresh_btn_weak: glib::WeakRef<gtk4::Button>,
    pub update_all_weak: glib::WeakRef<gtk4::Button>,
}

/// Invoke the page render hook if its weak slot and closure are still alive.
///
/// Clones the `Rc` and drops the `RefCell` borrow before invoking `rf()` so re-entrant
/// `connect_destroy` cleanup cannot trigger a `BorrowMutError`.
pub(super) fn trigger_render_slot(render_w: &WeakVoidHook) {
    let hook = render_w
        .upgrade()
        .and_then(|slot| slot.borrow().as_ref().map(Rc::clone));
    if let Some(rf) = hook {
        rf();
    }
}

/// Canonical 17-character set of Unicode Bidi override/isolate/directional marks, ZWSP/ZWNJ/ZWJ,
/// Word Joiner, and BOM that can reorder, disguise, or hide glyphs in UI labels.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Slice `raw` to at most `MAX_FLATPAK_SCAN_BYTES` on a UTF-8 char boundary.
fn bounded_scan_slice(raw: &str) -> &str {
    let mut end = raw.len().min(MAX_FLATPAK_SCAN_BYTES);
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    &raw[..end]
}

/// Sanitize untrusted single-line Flatpak metadata/errors strictly for UI display.
///
/// Strips ANSI CSI/OSC escapes (preserving `\x0B`/`\x0C` as spaces), collapses all Unicode
/// whitespace (including `\r`, `\n`, `\t`, NBSP) into a single ASCII `' '` *before*
/// `char::is_control()` runs so line breaks separate tokens instead of fusing them, removes the
/// canonical 17 Bidi/BOM/ZWSP format chars and controls, and truncates safely to `max_chars`
/// scalars reserving `'…'` when cut. **Never** pass the result to backend Flatpak commands.
pub(super) fn sanitize_flatpak_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let slice = bounded_scan_slice(raw);
    let no_ansi: Cow<'_, str> = if slice.contains('\x1b') {
        let normalized: Cow<'_, str> = if slice.contains(['\u{000B}', '\u{000C}']) {
            Cow::Owned(slice.replace(['\u{000B}', '\u{000C}'], " "))
        } else {
            Cow::Borrowed(slice)
        };
        Cow::Owned(sanitize_terminal_text(&normalized))
    } else {
        Cow::Borrowed(slice)
    };
    let mut out = String::with_capacity(no_ansi.len().min(max_chars.saturating_mul(4)));
    let (mut count, mut pending_space, mut truncated) = (0_usize, false, false);
    for ch in no_ansi.chars() {
        // Collapse whitespace BEFORE char::is_control() so CR/LF/TAB separate adjacent tokens.
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if count.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            count += 1;
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        while count >= max_chars && out.pop().is_some() {
            count -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Sanitize multiline `flatpak override --show` output strictly for display in the expander label.
///
/// Strips ANSI CSI/OSC escapes, normalizes `\r\n`/`\r` to `\n`, preserves `\t` and line breaks,
/// removes the canonical 17 Bidi/BOM/ZWSP format chars and all other C0/C1 controls, trims outer
/// whitespace, and caps output to `MAX_FLATPAK_OVERRIDES_CHARS` scalars reserving `'…'` when cut.
pub(super) fn sanitize_flatpak_overrides_display(raw: &str) -> String {
    let slice = bounded_scan_slice(raw);
    let no_ansi: Cow<'_, str> = if slice.contains('\x1b') {
        Cow::Owned(sanitize_terminal_text(slice))
    } else {
        Cow::Borrowed(slice)
    };
    let mut out = String::with_capacity(
        no_ansi
            .len()
            .min(MAX_FLATPAK_OVERRIDES_CHARS.saturating_mul(4)),
    );
    let (mut count, mut prev_cr, mut truncated) = (0_usize, false, false);
    for ch in no_ansi.chars() {
        if ch == '\r' {
            if !out.is_empty() {
                if count >= MAX_FLATPAK_OVERRIDES_CHARS {
                    truncated = true;
                    break;
                }
                out.push('\n');
                count += 1;
            }
            prev_cr = true;
            continue;
        }
        if ch == '\n' {
            if !prev_cr && !out.is_empty() {
                if count >= MAX_FLATPAK_OVERRIDES_CHARS {
                    truncated = true;
                    break;
                }
                out.push('\n');
                count += 1;
            }
            prev_cr = false;
            continue;
        }
        prev_cr = false;
        if is_bidi_or_invisible_format(ch) || (ch != '\t' && ch.is_control()) {
            continue;
        }
        if out.is_empty() && ch.is_whitespace() {
            continue;
        }
        if count >= MAX_FLATPAK_OVERRIDES_CHARS {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }
    let mut result = out.trim_end().to_string();
    if truncated {
        let mut len = result.chars().count();
        while len >= MAX_FLATPAK_OVERRIDES_CHARS && result.pop().is_some() {
            len -= 1;
        }
        let trimmed_len = result.trim_end().len();
        result.truncate(trimmed_len);
        result.push('…');
    }
    result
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
