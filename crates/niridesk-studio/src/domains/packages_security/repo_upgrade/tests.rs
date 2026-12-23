//! Unit tests for `packages_security::repo_upgrade`.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::{ArchMirrorEntry, MirrorProbeStatus, MirrorRegionPreset};

use super::mirrorlist_helpers::{
    format_mirror_benchmark_summary, format_mirror_enabled_badge,
    format_mirror_preset_loaded_toast, format_mirror_rtt_badge, mirror_region_preset_label,
};


    #[test]
    fn mirrorlist_ui_copy_and_badges_pass_single_language_audit() {
        let sample = ArchMirrorEntry {
            id: 0,
            url: "https://mirrors.ustc.edu.cn/archlinux/$repo/os/$arch".into(),
            enabled: true,
            region_header: Some("China".into()),
            comment_header: None,
            rtt_ms: Some(42),
            probe_status: MirrorProbeStatus::Reachable,
            probe_detail: None,
        };
        for loc in UiLocale::ALL {
            for (en, tot) in [(0, 4), (2, 4), (0, 0)] {
                let (txt, _) = format_mirror_enabled_badge(en, tot, loc);
                validate_single_language_copy(loc, &txt).unwrap();
            }
            for status in [
                MirrorProbeStatus::Reachable,
                MirrorProbeStatus::Timeout,
                MirrorProbeStatus::Unreachable,
                MirrorProbeStatus::Untested,
            ] {
                let mut e = sample.clone();
                e.probe_status = status;
                let (txt, _) = format_mirror_rtt_badge(&e, loc);
                validate_single_language_copy(loc, &txt).unwrap();
            }
            for fast in [Some(35), None] {
                let sum = format_mirror_benchmark_summary(3, 5, fast, loc);
                validate_single_language_copy(loc, &sum).unwrap();
            }
            for preset in [
                MirrorRegionPreset::ChinaMainland,
                MirrorRegionPreset::GlobalFastly,
                MirrorRegionPreset::AsiaPacific,
                MirrorRegionPreset::Europe,
                MirrorRegionPreset::NorthAmerica,
            ] {
                let lbl = mirror_region_preset_label(preset, loc);
                validate_single_language_copy(loc, lbl).unwrap();
                let toast = format_mirror_preset_loaded_toast(preset, loc);
                validate_single_language_copy(loc, &toast).unwrap();
            }
            for static_copy in [
                tr(loc, "地区预设", "Region Presets"),
                tr(
                    loc,
                    "Arch 软件源 Mirrorlist 测速与排序",
                    "Arch Mirrorlist Speed Benchmarker",
                ),
                tr(
                    loc,
                    "异步检测 /etc/pacman.d/mirrorlist 镜像站 RTT 延迟，按最快优先排序并切换启停，保存前自动留存备份。",
                    "Probe live RTT latency across /etc/pacman.d/mirrorlist servers, sort fastest-first, toggle mirrors, and save via Polkit with backup.",
                ),
                tr(loc, "测速全部镜像", "Benchmark RTT"),
                tr(loc, "按最快排序", "Sort Fastest"),
                tr(loc, "保存 Mirrorlist", "Save Mirrorlist"),
                tr(
                    loc,
                    "拒绝保存：至少需要保留 1 个已启用的软件源镜像。",
                    "Refused save: at least one enabled mirror is required.",
                ),
            ] {
                validate_single_language_copy(loc, static_copy).unwrap();
            }
        }
    }
