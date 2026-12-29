//! Localized mirror badge and transport results. No raw network diagnostic
//! or host value is interpolated into status copy.
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ArchMirrorEntry, MirrorProbeStatus, MirrorRegionPreset};

use crate::domains::BadgeKind;

pub(super) fn format_mirror_enabled_badge(
    enabled: usize,
    total: usize,
    loc: UiLocale,
) -> (String, BadgeKind) {
    let txt = if loc.is_zh() {
        format!("{enabled}/{total} 已启用")
    } else {
        format!("{enabled}/{total} Enabled")
    };
    let kind = if total == 0 {
        BadgeKind::Neutral
    } else if enabled == 0 {
        BadgeKind::Err
    } else {
        BadgeKind::Ok
    };
    (txt, kind)
}

pub(super) fn format_mirror_rtt_badge(
    entry: &ArchMirrorEntry,
    loc: UiLocale,
) -> (String, BadgeKind) {
    match (entry.probe_status, entry.rtt_ms) {
        // Do not render a sentinel as a measured latency.
        (MirrorProbeStatus::Reachable, Some(ms)) if ms < u64::MAX => {
            let kind = if ms < 250 {
                BadgeKind::Ok
            } else {
                BadgeKind::Warn
            };
            (format!("{ms}ms"), kind)
        }
        (MirrorProbeStatus::Timeout, _) => {
            (tr(loc, "超时", "Timeout").to_string(), BadgeKind::Warn)
        }
        (MirrorProbeStatus::Unreachable, _) => {
            (tr(loc, "未确认", "Unconfirmed").to_string(), BadgeKind::Err)
        }
        _ => (
            tr(loc, "未测速", "Untested").to_string(),
            BadgeKind::Neutral,
        ),
    }
}

pub(super) fn format_mirror_benchmark_summary(
    reachable: usize,
    total: usize,
    fastest_ms: Option<u64>,
    loc: UiLocale,
) -> String {
    let count = format!("{reachable}/{total}");
    match (loc, fastest_ms.filter(|&ms| ms < u64::MAX)) {
        (UiLocale::ZhCn, Some(ms)) => format!("本页数据库检查通过 {count}，最快响应 {ms} 毫秒。"),
        (UiLocale::ZhCn, None) => format!("本页数据库检查通过 {count}，未取得响应时间。"),
        (UiLocale::EnUs, Some(ms)) => {
            format!("{count} database checks passed on this page. Fastest response was {ms} ms.")
        }
        (UiLocale::EnUs, None) => {
            format!("{count} database checks passed on this page. No response time was recorded.")
        }
    }
}

pub(super) fn mirror_region_preset_label(
    preset: MirrorRegionPreset,
    loc: UiLocale,
) -> &'static str {
    match preset {
        MirrorRegionPreset::ChinaMainland => tr(loc, "中国大陆", "China Mainland"),
        MirrorRegionPreset::GlobalFastly => tr(loc, "全球通用", "Global"),
        MirrorRegionPreset::AsiaPacific => tr(loc, "亚太", "APAC"),
        MirrorRegionPreset::Europe => tr(loc, "欧洲", "Europe"),
        MirrorRegionPreset::NorthAmerica => tr(loc, "北美", "North America"),
    }
}

pub(super) fn format_mirror_preset_loaded_toast(
    preset: MirrorRegionPreset,
    loc: UiLocale,
) -> String {
    let region = mirror_region_preset_label(preset, loc);
    match loc {
        UiLocale::ZhCn => {
            format!("已在草稿中优先排列{region}的匹配镜像。")
        }
        UiLocale::EnUs => {
            format!("Matching {region} mirrors moved up in the draft.")
        }
    }
}
