//! Unit tests for `storage-zram-maint` single-language copy and dynamic `/proc/swaps` parsing.

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;

use super::helpers::{
    ZRAM_ALGO_PRESETS, ZRAM_SIZE_PRESETS, detect_active_zram_devices_from_swaps,
    normalize_zram_algo, normalize_zram_size_preset,
};

#[test]
fn zram_maint_copy_passes_single_language_audit() {
    for loc in UiLocale::ALL {
        for &(expr, zh_lbl, en_lbl) in ZRAM_SIZE_PRESETS {
            assert_eq!(normalize_zram_size_preset(expr), expr);
            let s = tr(loc, zh_lbl, en_lbl);
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "preset copy violation for {loc:?}: {s:?}"
            );
        }
        for &(algo, zh_desc, en_desc) in ZRAM_ALGO_PRESETS {
            assert_eq!(normalize_zram_algo(algo), algo);
            let d = tr(loc, zh_desc, en_desc);
            assert_eq!(
                validate_single_language_copy(loc, d),
                Ok(()),
                "algo desc copy violation for {loc:?}: {d:?}"
            );
        }

        for s in [
            tr(
                loc,
                "ZRAM 内存压缩与后台维护保护",
                "ZRAM Memory Compression & Maintenance Guards",
            ),
            tr(
                loc,
                "配置基于内存压缩的高效交换空间，并管理防止内存耗尽卡死与维持固态硬盘性能的后台守护服务。",
                "Configure compressed ZRAM swap capacity and algorithm, and toggle OOM freeze protection and weekly SSD TRIM.",
            ),
            tr(
                loc,
                "未检测到 ZRAM 生成器组件。您仍可预先保存配置至 /etc/systemd/zram-generator.conf，安装对应软件包后重启即可生效。",
                "zram-generator is not currently installed. You can save /etc/systemd/zram-generator.conf now or open Repo Search to install zram-generator.",
            ),
            tr(
                loc,
                "前往软件仓库搜索安装 ZRAM 生成器软件包",
                "Open Package Repo Search to install zram-generator",
            ),
            tr(
                loc,
                "已保存 /etc/systemd/zram-generator.conf，安装对应 ZRAM 生成器软件包后即可激活。",
                "Saved /etc/systemd/zram-generator.conf; install zram-generator to activate.",
            ),
            tr(loc, "应用 ZRAM 配置", "Apply ZRAM Config"),
            tr(loc, "内存溢出防卡死保护", "OOM Freeze Protection"),
            tr(
                loc,
                "通过 systemd-oomd.service 在内存耗尽触发整机卡死前温和释放压力",
                "Use systemd-oomd.service to relieve memory pressure before system OOM freezes",
            ),
            tr(loc, "固态硬盘每周自动 TRIM", "Weekly SSD TRIM"),
            tr(
                loc,
                "通过 fstrim.timer 每周自动整理空闲闪存块以维持 SSD / NVMe 写入性能",
                "Run fstrim.timer weekly to discard unused flash blocks and sustain SSD performance",
            ),
            tr(
                loc,
                "已保存 /etc/systemd/zram-generator.conf，安装对应 ZRAM 生成器软件包后即可激活。",
                "Saved /etc/systemd/zram-generator.conf; install zram-generator via pacman to activate.",
            ),
        ] {
            assert_eq!(
                validate_single_language_copy(loc, s),
                Ok(()),
                "copy violation for {loc:?}: {s:?}"
            );
        }
    }
}

#[test]
fn detect_active_zram_devices_parses_proc_swaps_dynamically() {
    let sample = "Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n\
/dev/nvme0n1p2                          partition\t4194300\t0\t-2\n\
/dev/zram1                              partition\t8388604\t1024\t100\n\
/dev/zram2                              partition\t4194300\t0\t100\n";
    assert_eq!(
        detect_active_zram_devices_from_swaps(sample),
        vec!["/dev/zram1".to_string(), "/dev/zram2".to_string()]
    );
    assert!(detect_active_zram_devices_from_swaps("Filename Type Size Used Priority\n").is_empty());
    assert!(detect_active_zram_devices_from_swaps("").is_empty());
}
