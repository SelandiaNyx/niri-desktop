//! Pure display helpers for the Flatpak card. Untrusted metadata is bounded,
//! stripped of control characters and never reused as a command argument.
//! The deployment key includes installation, architecture and branch.

use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::domains::score_search_match;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    FlatpakAppInfo, FlatpakAppsReport, FlatpakPermission, FlatpakScope, sanitize_terminal_text,
};
use std::borrow::Cow;

pub(super) const MAX_FLATPAK_LABEL_CHARS: usize = 128;
pub(super) const MAX_FLATPAK_OVERRIDES_CHARS: usize = 8192;
const MAX_FLATPAK_SCAN_BYTES: usize = 64 * 1024;

/// Matches an updated deployment, never just another installation of the app.
pub(super) fn same_target(a: &FlatpakAppInfo, b: &FlatpakAppInfo) -> bool {
    a.app_id == b.app_id && a.scope == b.scope && a.arch == b.arch && a.branch == b.branch
}

pub(super) fn scope_detail(scope: &FlatpakScope, loc: UiLocale) -> String {
    let label = format_flatpak_scope_label(scope.clone(), loc);
    if let FlatpakScope::Named(id) = scope {
        format!("{label} · {}", sanitize_flatpak_single_line(id, 255))
    } else {
        label.into()
    }
}

pub(super) fn target_label(app: &FlatpakAppInfo, loc: UiLocale) -> String {
    format!(
        "{} · {} · {}",
        scope_detail(&app.scope, loc),
        sanitize_flatpak_single_line(&app.arch, 64),
        sanitize_flatpak_single_line(&app.branch, 255)
    )
}

pub(super) fn note(text: &str) -> gtk4::Label {
    use gtk4::prelude::*;
    let label = gtk4::Label::new(Some(text));
    label.add_css_class("nd-caption");
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    label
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
/// Strips ANSI CSI/OSC escapes (preserving `\x0B`/`\x0C`/`\u{0085}` as spaces), collapses all
/// Unicode whitespace (including `\r`, `\n`, `\t`, NEL, NBSP) into a single ASCII `' '` *before*
/// `char::is_control()` runs so line breaks separate tokens instead of fusing them, removes the
/// canonical 17 Bidi/BOM/ZWSP format chars and controls, and truncates safely to `max_chars`
/// scalars reserving `'…'` when cut. **Never** pass the result to backend Flatpak commands.
pub(super) fn sanitize_flatpak_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let slice = bounded_scan_slice(raw);
    let no_ansi: Cow<'_, str> = if slice.contains('\x1b') {
        let normalized: Cow<'_, str> = if slice.contains(['\u{000B}', '\u{000C}', '\u{0085}']) {
            Cow::Owned(slice.replace(['\u{000B}', '\u{000C}', '\u{0085}'], " "))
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

pub(in crate::domains::packages_security) fn format_flatpak_count_badge(
    report: &FlatpakAppsReport,
    loc: UiLocale,
) -> String {
    if !report.flatpak_installed {
        return tr(loc, "未安装 Flatpak", "Flatpak Not Installed").to_string();
    }
    let n = report.apps.len();
    match loc {
        UiLocale::ZhCn => format!("{n} 款 Flatpak 应用"),
        UiLocale::EnUs => format!("{n} Flatpak Apps"),
    }
}

pub(in crate::domains::packages_security) fn format_flatpak_scope_label(
    scope: FlatpakScope,
    loc: UiLocale,
) -> &'static str {
    match scope {
        FlatpakScope::User => tr(loc, "用户", "User"),
        FlatpakScope::System | FlatpakScope::Named(_) => tr(loc, "系统", "System"),
        FlatpakScope::Unknown => tr(loc, "未知来源", "Unknown"),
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
                &[
                    &app.origin,
                    &app.branch,
                    &app.version,
                    &app.arch,
                    &scope_detail(&app.scope, UiLocale::ZhCn),
                    &scope_detail(&app.scope, UiLocale::EnUs),
                ],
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
            tr(
                loc,
                "允许访问互联网与局域网接口",
                "Allow internet and local network access",
            ),
        ),
        FlatpakPermission::Ipc => (
            "applications-system-symbolic",
            tr(loc, "共享内存", "IPC Namespace"),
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
                "允许播放音频和使用麦克风",
                "Allow audio playback and microphone access",
            ),
        ),
        FlatpakPermission::DriGpu => (
            "speedometer-symbolic",
            tr(loc, "显卡加速", "Graphics acceleration"),
            tr(
                loc,
                "允许硬件加速图形渲染",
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
            tr(loc, "蓝牙访问", "Bluetooth"),
            tr(
                loc,
                "允许访问本机蓝牙适配器与无线设备",
                "Allow access to Bluetooth adapters and devices",
            ),
        ),
        FlatpakPermission::FsHome => (
            "user-home-symbolic",
            tr(loc, "主目录访问", "Home Directory"),
            tr(
                loc,
                "允许访问主目录中的文件",
                "Access files inside your home folder",
            ),
        ),
        FlatpakPermission::FsHost => (
            "drive-multidisk-symbolic",
            tr(loc, "主机文件访问", "Host Filesystem"),
            tr(
                loc,
                "允许访问大部分系统目录和个人文件",
                "Access most system and personal files",
            ),
        ),
    }
}
