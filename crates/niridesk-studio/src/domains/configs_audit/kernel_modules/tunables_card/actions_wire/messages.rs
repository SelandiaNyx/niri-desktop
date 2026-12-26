//! Pure `zh_CN`/`en_US` copy formatters, Bidi/control-char display sanitization, and VM preset
//! specs for `tunables_card::actions_wire`.
//!
//! Kept free of GTK imports so confirmation bodies, progress copy, probe diagnostics, and Polkit
//! outcome severity flags can be unit-tested cleanly on headless runners.
//!
//! Safety: collapses whitespace (`\r`/`\n`/`\t`/non-control Unicode whitespace) before dropping
//! remaining C0/C1 controls so adjacent tokens never merge, strips all 17 canonical Unicode
//! Bidi/ZWSP/BOM format chars, and caps displayed detail strings to `TUNABLE_ERROR_MAX_CHARS`.

use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::configs_audit::PolkitOpError;

/// Identifies which Polkit-guarded tunable mutation produced a progress or outcome message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::domains::configs_audit::kernel_modules::tunables_card) enum PolkitMutationKind {
    Thp,
    VmPreset,
    Pacman,
}

/// Static sysctl triplet written to `/etc/sysctl.d/99-niridesk-studio.conf` by a VM preset button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct VmPresetSpec {
    pub(super) swappiness: u32,
    pub(super) max_map_count: u64,
    pub(super) vfs_cache_pressure: u32,
}

pub(super) const VM_PRESET_BALANCED: VmPresetSpec = VmPresetSpec {
    swappiness: 60,
    max_map_count: 262_144,
    vfs_cache_pressure: 100,
};

pub(super) const VM_PRESET_GAMING: VmPresetSpec = VmPresetSpec {
    swappiness: 60,
    max_map_count: 1_048_576,
    vfs_cache_pressure: 50,
};

pub(super) fn probe_ok_status(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "已实时读取当前内核参数与 Pacman 配置，所有改动支持在配置编辑器随时撤销。",
        "Live kernel parameters and /etc/pacman.conf loaded. All changes create local backups for undo.",
    )
}

/// Maximum displayed character count (including trailing `'…'`) for probe and Polkit detail copy.
const TUNABLE_ERROR_MAX_CHARS: usize = 240;

/// Returns `true` for the canonical 17 Unicode Bidi overrides, isolates, directional marks,
/// zero-width joiners/spaces, word joiner, and BOM chars that can spoof GTK label rendering.
const fn is_bidi_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Sanitize probe and Polkit `detail` strings for single-line GTK status labels and toasts.
///
/// Order matters: `\r`, `\n`, `\t`, and non-control Unicode whitespace collapse into a single
/// ASCII space **before** `c.is_control()` drops remaining C0/C1 controls so adjacent tokens
/// never glue together. All 17 canonical Bidi/ZWSP/BOM format chars are stripped unconditionally.
/// Truncation caps at `max_chars` Unicode scalar values ending with `'…'`, trimming any trailing
/// space before `'…'`.
fn sanitize_detail_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let mut cleaned = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    // Start true so leading whitespace is skipped without an extra trim_start pass.
    let mut prev_space = true;

    for c in raw.chars() {
        if matches!(c, '\r' | '\n' | '\t') || (!c.is_control() && c.is_whitespace()) {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
            continue;
        }
        if is_bidi_format_char(c) || c.is_control() {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
    }

    while cleaned.ends_with(' ') {
        cleaned.pop();
    }

    if cleaned.chars().count() <= max_chars {
        return cleaned;
    }
    if max_chars == 1 {
        return "…".to_string();
    }

    let mut truncated: String = cleaned.chars().take(max_chars - 1).collect();
    while truncated.ends_with(' ') {
        truncated.pop();
    }
    truncated.push('…');
    truncated
}

pub(super) fn format_probe_error(err: &str, loc: UiLocale) -> String {
    let safe = sanitize_detail_text(err, TUNABLE_ERROR_MAX_CHARS);
    match loc {
        UiLocale::ZhCn => format!("读取当前内核调优参数失败：{safe}"),
        UiLocale::EnUs => format!("Failed probing kernel tunables: {safe}"),
    }
}

pub(super) fn format_polkit_progress(kind: PolkitMutationKind, loc: UiLocale) -> &'static str {
    match kind {
        PolkitMutationKind::Thp => tr(
            loc,
            "正在请求管理员鉴权并更新透明大页配置…",
            "Requesting Polkit authorization to apply THP policy...",
        ),
        PolkitMutationKind::VmPreset => tr(
            loc,
            "正在请求管理员鉴权并加载内核内存参数…",
            "Requesting Polkit authorization to load kernel VM tunables...",
        ),
        PolkitMutationKind::Pacman => tr(
            loc,
            "正在备份 /etc/pacman.conf 并请求管理员鉴权写入…",
            "Backing up /etc/pacman.conf and requesting Polkit authorization...",
        ),
    }
}

/// Format a Polkit mutation result into `(status_and_toast_text, is_error)`.
///
/// User cancellations and policy denials stay non-error (`false`) so the UI informs without
/// painting the status label red.
pub(super) fn format_polkit_outcome(
    kind: PolkitMutationKind,
    res: &Result<(), PolkitOpError>,
    loc: UiLocale,
) -> (String, bool) {
    match (kind, res) {
        (PolkitMutationKind::Thp, Ok(())) => (
            tr(
                loc,
                "透明大页策略已更新并即时生效。",
                "Transparent Huge Pages policy updated and applied live.",
            )
            .to_string(),
            false,
        ),
        (PolkitMutationKind::Thp, Err(PolkitOpError::CancelledOrDenied(detail))) => {
            let safe = sanitize_detail_text(detail, TUNABLE_ERROR_MAX_CHARS);
            (
                match loc {
                    UiLocale::ZhCn => {
                        format!("已取消管理员鉴权或受安全限制，透明大页配置保持不变：{safe}")
                    }
                    UiLocale::EnUs => {
                        format!("Polkit cancelled or denied; THP configuration unchanged: {safe}")
                    }
                },
                false,
            )
        }
        (PolkitMutationKind::Thp, Err(PolkitOpError::Failed(detail))) => {
            let safe = sanitize_detail_text(detail, TUNABLE_ERROR_MAX_CHARS);
            (
                match loc {
                    UiLocale::ZhCn => format!("应用透明大页策略失败：{safe}"),
                    UiLocale::EnUs => format!("Failed applying THP policy: {safe}"),
                },
                true,
            )
        }
        (PolkitMutationKind::VmPreset, Ok(())) => (
            tr(
                loc,
                "内存与游戏映射预设已持久化并即时生效。",
                "VM and game mapping preset persisted and applied live.",
            )
            .to_string(),
            false,
        ),
        (PolkitMutationKind::VmPreset, Err(PolkitOpError::CancelledOrDenied(detail))) => {
            let safe = sanitize_detail_text(detail, TUNABLE_ERROR_MAX_CHARS);
            (
                match loc {
                    UiLocale::ZhCn => {
                        format!("已取消管理员鉴权或受安全限制，内核内存参数保持不变：{safe}")
                    }
                    UiLocale::EnUs => {
                        format!("Polkit cancelled or denied; VM tunables unchanged: {safe}")
                    }
                },
                false,
            )
        }
        (PolkitMutationKind::VmPreset, Err(PolkitOpError::Failed(detail))) => {
            let safe = sanitize_detail_text(detail, TUNABLE_ERROR_MAX_CHARS);
            (
                match loc {
                    UiLocale::ZhCn => format!("应用虚拟内存预设失败：{safe}"),
                    UiLocale::EnUs => format!("Failed applying VM preset: {safe}"),
                },
                true,
            )
        }
        (PolkitMutationKind::Pacman, Ok(())) => (
            tr(
                loc,
                "已保存 Pacman 并行下载与彩色输出设置。",
                "Saved Pacman parallel downloads and color settings.",
            )
            .to_string(),
            false,
        ),
        (PolkitMutationKind::Pacman, Err(PolkitOpError::CancelledOrDenied(detail))) => {
            let safe = sanitize_detail_text(detail, TUNABLE_ERROR_MAX_CHARS);
            (
                match loc {
                    UiLocale::ZhCn => {
                        format!("已取消管理员鉴权或受安全限制，/etc/pacman.conf 未改动：{safe}")
                    }
                    UiLocale::EnUs => {
                        format!("Polkit cancelled or denied; /etc/pacman.conf untouched: {safe}")
                    }
                },
                false,
            )
        }
        (PolkitMutationKind::Pacman, Err(PolkitOpError::Failed(detail))) => {
            let safe = sanitize_detail_text(detail, TUNABLE_ERROR_MAX_CHARS);
            (
                match loc {
                    UiLocale::ZhCn => format!("更新 /etc/pacman.conf 失败：{safe}"),
                    UiLocale::EnUs => format!("Failed updating /etc/pacman.conf: {safe}"),
                },
                true,
            )
        }
    }
}

pub(super) fn format_vm_preset_confirm_body(preset: VmPresetSpec, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!(
            "将写入 /etc/sysctl.d/99-niridesk-studio.conf（vm.swappiness={}，vm.max_map_count={}，vm.vfs_cache_pressure={}）并立即加载生效。是否继续？",
            preset.swappiness, preset.max_map_count, preset.vfs_cache_pressure
        )
    } else {
        format!(
            "Write /etc/sysctl.d/99-niridesk-studio.conf (vm.swappiness={}, vm.max_map_count={}, vm.vfs_cache_pressure={}) and apply live via Polkit?",
            preset.swappiness, preset.max_map_count, preset.vfs_cache_pressure
        )
    }
}

pub(super) fn format_pacman_confirm_body(pd: u32, color: bool, loc: UiLocale) -> String {
    if loc.is_zh() {
        format!(
            "将修改 /etc/pacman.conf（并行下载设为 {pd}，彩色输出设为{}），原有文件会自动备份并保留全部软件源与注释。是否继续？",
            if color { "开启" } else { "关闭" }
        )
    } else {
        format!(
            "Update /etc/pacman.conf (ParallelDownloads={pd}, Color={}) via Polkit? A local backup is saved first and all repositories/comments are preserved.",
            if color { "on" } else { "off" }
        )
    }
}
