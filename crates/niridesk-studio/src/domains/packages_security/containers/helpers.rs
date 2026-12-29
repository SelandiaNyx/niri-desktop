//! Shared constants, slot aliases, display sanitizers, state formatters, and Waydroid search filter.
//!
//! - **What this file owns**: `CONTAINER_LOG_TAIL_LINES`, `MAX_CONTAINER_NAME_CHARS`, callback
//!   slot type aliases, `sanitize_single_line`, `format_short_container_id`,
//!   `#[cfg(test)] short_container_id`, `format_container_state_label`,
//!   `format_live_containers_badge`, `format_waydroid_count_badge`, and `filter_waydroid_apps`.
//! - **Explicitly does NOT touch**: Never spawns container CLI probes or constructs GTK widgets.

use niridesk_sys::flatpak_containers::{ContainerIssue, LocalRuntime};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ContainerState, LiveContainerInfo, WaydroidAppInfo, sanitize_terminal_text};

use crate::domains::sanitize::is_bidi_or_invisible_format;
use crate::domains::{BadgeKind, score_search_match};

pub(super) const CONTAINER_LOG_TAIL_LINES: usize = 80;
/// Shared scalar cap on container display names across rows, confirmation dialogs, and popovers.
pub(super) const MAX_CONTAINER_NAME_CHARS: usize = 128;
/// Visible scalar cap on container short IDs (matches Docker/Podman's 12-char short ID).
const CONTAINER_SHORT_ID_CHARS: usize = 12;
/// Upper bound of kept scalars when sanitizing a raw container ID prior to short-ID slicing.
const MAX_CONTAINER_ID_RAW_CHARS: usize = 64;
/// Upper byte bound scanned from untrusted single-line metadata before truncation.
const MAX_SINGLE_LINE_SCAN_BYTES: usize = 64 * 1024;

/// A container write must not restart an unrelated Android app discovery.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RefreshRequest {
    Synchronize,
    Manual,
    AfterAction,
}

impl RefreshRequest {
    pub(super) fn probes_containers(self) -> bool {
        matches!(self, Self::Manual | Self::AfterAction)
    }
}

pub(super) type RefreshHandler = Rc<dyn Fn(RefreshRequest)>;
pub(super) type RefreshContainersSlot = Rc<RefCell<Option<RefreshHandler>>>;
pub(super) type WeakRefreshContainersSlot = std::rc::Weak<RefCell<Option<RefreshHandler>>>;

/// A worker generation spans exactly one inventory refresh or lifecycle
/// command. Confirmations and log reads capture the displayed revision. They
/// cannot become valid again after a refresh, even with identical row text.
#[derive(Default)]
pub(super) struct Revision {
    counter: Cell<u64>,
    busy: Cell<bool>,
    retired: Cell<bool>,
}

impl Revision {
    pub fn current(&self) -> u64 {
        self.counter.get()
    }
    pub fn valid(&self, id: u64) -> bool {
        !self.retired.get() && !self.busy.get() && self.current() == id
    }
    pub fn begin(&self, id: u64) -> Option<u64> {
        if !self.valid(id) {
            return None;
        }
        let next = id.checked_add(1)?;
        self.counter.set(next);
        self.busy.set(true);
        Some(next)
    }
    pub fn finish(&self, id: u64) -> bool {
        !self.retired.get() && self.current() == id && self.busy.replace(false)
    }
    pub fn retire(&self) {
        self.retired.set(true);
    }
}

pub(super) fn local_scope(scope: LocalRuntime, loc: UiLocale) -> &'static str {
    match scope {
        LocalRuntime::DockerSystem => tr(loc, "本机 Docker · 系统", "Local Docker · System"),
        LocalRuntime::DockerUser => {
            tr(loc, "本机 Docker · 当前用户", "Local Docker · Current user")
        }
        LocalRuntime::PodmanUser => {
            tr(loc, "本机 Podman · 当前用户", "Local Podman · Current user")
        }
    }
}

pub(super) fn issue_message(reason: ContainerIssue, loc: UiLocale) -> &'static str {
    use ContainerIssue::*;
    match reason {
        Missing => tr(loc, "未安装容器工具。", "Container tool not installed."),
        Offline => tr(
            loc,
            "本机容器服务未连接。",
            "The local container service is not connected.",
        ),
        PermissionDenied => tr(
            loc,
            "当前用户无权访问本机容器服务。",
            "Your account cannot access the local container service.",
        ),
        Remote => tr(
            loc,
            "当前连接不是受支持的本机连接，已跳过。",
            "This connection is not a supported local endpoint and was skipped.",
        ),
        WrongRuntime => tr(
            loc,
            "无法核实本机引擎，已跳过。",
            "The local engine could not be verified and was skipped.",
        ),
        Failed => tr(
            loc,
            "本机引擎查询或操作失败。",
            "The local engine query or action failed.",
        ),
        TimedOut => tr(
            loc,
            "本机引擎响应超时，请刷新后再试。",
            "The local engine timed out. Refresh before trying again.",
        ),
        TooLarge => tr(
            loc,
            "返回内容过多，无法安全显示。",
            "The response is too large to display safely.",
        ),
        Malformed => tr(
            loc,
            "无法核实引擎返回的数据。",
            "Could not verify the engine response.",
        ),
        Ambiguous => tr(
            loc,
            "容器标识不完整或存在冲突，暂时只能查看。",
            "A container ID is incomplete or ambiguous. View only.",
        ),
        Changed => tr(
            loc,
            "容器实例或状态已变化，请刷新后再试。",
            "The container instance or state changed. Refresh and try again.",
        ),
        NotAllowed => tr(
            loc,
            "当前容器状态不支持此操作。",
            "The current state does not allow this action.",
        ),
        Unconfirmed => tr(
            loc,
            "未能确认更改结果，请核对刷新后的状态。",
            "Could not verify the change. Check the refreshed state.",
        ),
    }
}

/// Strip ANSI escapes, Bidi format controls, BOM, and C0/C1 controls for single-line UI display.
///
/// Collapses whitespace (including `\r`, `\n`, `\t`, `\x0B`, `\x0C`, NBSP) into a single ASCII
/// `' '` *before* filtering `char::is_control()` so line breaks separate tokens instead of fusing
/// them, bounds scanning to `MAX_SINGLE_LINE_SCAN_BYTES` on a UTF-8 boundary, and performs
/// scalar-safe truncation reserving one slot for `'…'` when visible text exceeds `max_chars`.
///
/// **Never** pass the returned string to Docker/Podman/Waydroid CLI commands.
pub(super) fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut end = raw.len().min(MAX_SINGLE_LINE_SCAN_BYTES);
    while end > 0 && !raw.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &raw[..end];
    let no_ansi: Cow<'_, str> = if slice.contains('\x1b') {
        // Preserve VT/FF/NEL as word separators before `sanitize_terminal_text` drops control chars.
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
        // Collapse whitespace BEFORE char::is_control() so CR/LF/TAB/VT/FF separate tokens.
        if ch.is_whitespace() {
            pending_space |= !out.is_empty();
            continue;
        }
        if is_bidi_or_invisible_format(ch) || ch.is_control() {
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
        // Reserve one scalar slot for the trailing ellipsis so output never exceeds `max_chars`.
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

/// Sanitize a container ID first, then slice up to 12 Unicode scalar values without ellipsis.
pub(super) fn format_short_container_id(raw_id: &str) -> String {
    let clean = sanitize_single_line(raw_id, MAX_CONTAINER_ID_RAW_CHARS);
    match clean.char_indices().nth(CONTAINER_SHORT_ID_CHARS) {
        Some((idx, _)) => clean[..idx].trim_end().to_string(),
        None => clean.trim_end().to_string(),
    }
}

#[cfg(test)]
pub(in crate::domains::packages_security) fn short_container_id(id: &str) -> &str {
    if id.len() > 12 && id.is_char_boundary(12) {
        &id[..12]
    } else {
        id
    }
}

pub(in crate::domains::packages_security) fn format_container_state_label(
    state: ContainerState,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    match state {
        ContainerState::Running => (BadgeKind::Ok, tr(loc, "运行中", "Running")),
        ContainerState::Paused => (BadgeKind::Warn, tr(loc, "已暂停", "Paused")),
        ContainerState::Exited => (BadgeKind::Neutral, tr(loc, "已停止", "Stopped")),
        ContainerState::Other => (BadgeKind::Neutral, tr(loc, "状态待确认", "Unverified")),
    }
}

pub(in crate::domains::packages_security) fn format_live_containers_badge(
    containers: &[LiveContainerInfo],
    loc: UiLocale,
) -> String {
    if containers.is_empty() {
        return tr(loc, "暂无容器", "No Containers").to_string();
    }
    let running = containers
        .iter()
        .filter(|c| c.state == ContainerState::Running)
        .count();
    let total = containers.len();
    match loc {
        UiLocale::ZhCn => format!("{running} 运行中 · 共 {total} 个"),
        UiLocale::EnUs => format!("{running} Running · {total} Total"),
    }
}

pub(in crate::domains::packages_security) fn format_waydroid_count_badge(
    count: usize,
    loc: UiLocale,
) -> String {
    match loc {
        UiLocale::ZhCn => format!("{count} 款应用"),
        UiLocale::EnUs => format!("{count} Apps"),
    }
}

pub(in crate::domains::packages_security) fn filter_waydroid_apps<'a>(
    apps: &'a [WaydroidAppInfo],
    query: &str,
) -> Vec<&'a WaydroidAppInfo> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return apps.iter().collect();
    }
    // A paste containing thousands of tokens must not trigger an unbounded
    // token-by-app loop on the GTK thread. Never search a truncated package.
    if trimmed.chars().nth(256).is_some() {
        return Vec::new();
    }
    let mut scored: Vec<(u32, usize, &'a WaydroidAppInfo)> = apps
        .iter()
        .enumerate()
        .filter_map(|(idx, app)| {
            let score = score_search_match(trimmed, &[&app.name, &app.package_name], &[])?;
            Some((score, idx, app))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, app)| app).collect()
}
