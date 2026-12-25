//! Unit tests for `storage-zram-maint` single-language copy, hardened `/proc/swaps` parsing,
//! and bounded `O_NONBLOCK` swap-table reading.

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::fs_safe::private_runtime_or_temp_dir;

use super::helpers::{
    MAX_PROC_SWAPS_BYTES, ZRAM_ALGO_PRESETS, ZRAM_SIZE_PRESETS,
    detect_active_zram_devices_from_swaps, normalize_zram_algo, normalize_zram_size_preset,
    read_proc_swaps_bounded,
};

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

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

#[test]
fn detect_active_zram_devices_rejects_bidi_control_and_malformed_tokens() {
    let sample = "\
Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n\
/dev/zram\u{202E}0\tpartition\t8388604\t0\t100\n\
/dev/zram0\u{202E}evil\tpartition\t8388604\t0\t100\n\
\u{202E}/dev/zram0\tpartition\t8388604\t0\t100\n\
/dev/zram0\u{200B}\tpartition\t8388604\t0\t100\n\
/dev/zram0\u{2066}1\u{2069}\tpartition\t8388604\t0\t100\n\
/dev/zram0\tpartition\t8388604\t0\t100\u{202E}\n\
/dev/zram0\x00\tpartition\t8388604\t0\t100\n\
/dev/zram0\x1b[31m\tpartition\t8388604\t0\t100\n\
/dev/zram0\x08\tpartition\t8388604\t0\t100\n\
/dev/zram0\x7f\tpartition\t8388604\t0\t100\n\
/dev/zram0\r/dev/evil\tpartition\t8388604\t0\t100\n\
/dev/zram\tpartition\t8388604\t0\t100\n\
/dev/zram0p1\tpartition\t8388604\t0\t100\n\
/dev/zram+1\tpartition\t8388604\t0\t100\n\
/dev/zram0/../sda\tpartition\t8388604\t0\t100\n\
/dev/zram\u{FF10}\tpartition\t8388604\t0\t100\n\
/dev/zram0\u{00A0}spoof\tpartition\t8388604\t0\t100\n\
/dev/zram12345678901\tpartition\t8388604\t0\t100\n\
/dev/zram0                              partition\t8388604\t512\t100\n\
/dev/zram12                             partition\t4194300\t0\t100\n";
    assert_eq!(
        detect_active_zram_devices_from_swaps(sample),
        vec!["/dev/zram0".to_string(), "/dev/zram12".to_string()]
    );
}

#[test]
fn detect_active_zram_devices_handles_crlf_and_caps_line_count() {
    let crlf = "Filename\tType\tSize\tUsed\tPriority\r\n/dev/zram3\tpartition\t1024\t0\t100\r\n";
    assert_eq!(
        detect_active_zram_devices_from_swaps(crlf),
        vec!["/dev/zram3".to_string()]
    );

    let mut huge = String::from("Filename\tType\tSize\tUsed\tPriority\n");
    for i in 0..4200 {
        huge.push_str(&format!("/dev/zram{i}\tpartition\t1024\t0\t100\n"));
    }
    let parsed = detect_active_zram_devices_from_swaps(&huge);
    assert_eq!(parsed.len(), 4096);
    assert_eq!(parsed.first().map(String::as_str), Some("/dev/zram0"));
    assert_eq!(parsed.last().map(String::as_str), Some("/dev/zram4095"));
}

#[test]
fn read_proc_swaps_bounded_enforces_limit_allows_symlinks_and_validates_utf8() {
    let dir = private_runtime_or_temp_dir("zram-maint-proc-swaps-test")
        .expect("allocate private test dir");
    let pid = std::process::id();

    let valid_path = dir.join(format!("swaps-valid-{pid}.txt"));
    let valid_guard = TempFileGuard(valid_path.clone());
    let sample = "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0\tpartition\t1024\t0\t100\n";
    fs::write(&valid_path, sample).expect("write valid swaps fixture");
    let read_ok = read_proc_swaps_bounded(&valid_path, MAX_PROC_SWAPS_BYTES)
        .expect("valid swaps fixture should read cleanly");
    assert_eq!(
        detect_active_zram_devices_from_swaps(&read_ok),
        vec!["/dev/zram0".to_string()]
    );

    // Exact boundary succeeds; cap + 1 fails with InvalidData.
    let exact_ok =
        read_proc_swaps_bounded(&valid_path, sample.len()).expect("exact limit should succeed");
    assert_eq!(exact_ok, sample);
    let over_err = read_proc_swaps_bounded(&valid_path, sample.len() - 1)
        .expect_err("oversize file must be rejected");
    assert_eq!(over_err.kind(), io::ErrorKind::InvalidData);

    // Kernel `/proc/*` entries can be symlinks: `O_NOFOLLOW` must NOT be set.
    let link_path = dir.join(format!("swaps-link-{pid}.txt"));
    let _ = fs::remove_file(&link_path);
    symlink(&valid_path, &link_path).expect("create symlink fixture");
    let link_guard = TempFileGuard(link_path.clone());
    let link_ok = read_proc_swaps_bounded(&link_path, MAX_PROC_SWAPS_BYTES)
        .expect("symlink fixture should resolve cleanly without O_NOFOLLOW");
    assert_eq!(link_ok, sample);

    // Invalid UTF-8 bytes must fail cleanly with InvalidData.
    let bad_utf8_path = dir.join(format!("swaps-bad-utf8-{pid}.bin"));
    let bad_utf8_guard = TempFileGuard(bad_utf8_path.clone());
    fs::write(&bad_utf8_path, [0xff, 0xfe, b'\n']).expect("write invalid utf8 fixture");
    let utf8_err = read_proc_swaps_bounded(&bad_utf8_path, MAX_PROC_SWAPS_BYTES)
        .expect_err("invalid utf8 must fail");
    assert_eq!(utf8_err.kind(), io::ErrorKind::InvalidData);

    // Missing file returns NotFound.
    let missing_path = dir.join(format!("swaps-missing-{pid}.txt"));
    let missing_err = read_proc_swaps_bounded(&missing_path, MAX_PROC_SWAPS_BYTES)
        .expect_err("missing file must fail");
    assert_eq!(missing_err.kind(), io::ErrorKind::NotFound);

    drop((bad_utf8_guard, link_guard, valid_guard));
}
