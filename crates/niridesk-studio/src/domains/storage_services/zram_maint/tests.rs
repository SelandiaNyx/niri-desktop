//! Unit tests for `storage-zram-maint` single-language copy, preset normalizers, hardened
//! `/proc/swaps` parsing, and bounded `O_NONBLOCK` swap-table reading.
//!
//! - **What this file owns**: Pure host-independent tests (zero GTK display, zero `env::set_var`,
//!   zero hardcoded host paths) covering all 17 Bidi/invisible chars, all 65 C0/C1 control chars,
//!   all 18 non-ASCII Unicode whitespace chars, exact byte/line/digit boundaries, and RAII cleanup.
//! - **Explicitly does NOT own**: GTK card formatting tests (`card/tests.rs`) or Polkit action
//!   integration tests.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use niridesk_design::{tr, validate_single_language_copy};
use niridesk_ipc::UiLocale;
use niridesk_sys::fs_safe::private_runtime_or_temp_dir;

use super::helpers::{
    MAX_PROC_SWAPS_BYTES, ZRAM_ALGO_PRESETS, ZRAM_SIZE_PRESETS,
    detect_active_zram_devices_from_swaps, normalize_zram_algo, normalize_zram_size_preset,
    read_proc_swaps_bounded,
};

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_18_NON_ASCII_WHITESPACE: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_control_chars() -> Vec<char> {
    (0x00u32..=0x1Fu32)
        .chain(0x7Fu32..=0x9Fu32)
        .filter_map(char::from_u32)
        .collect()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let root = private_runtime_or_temp_dir("zram-maint-proc-swaps-test")
            .expect("allocate private test root");
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!("{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create isolated test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn unicode_test_tables_have_exact_canonical_cardinalities() {
    assert_eq!(ALL_17_BIDI_CHARS.len(), 17);
    assert_eq!(ALL_18_NON_ASCII_WHITESPACE.len(), 18);
    assert!(ALL_18_NON_ASCII_WHITESPACE.iter().all(|c| c.is_whitespace()));
    let controls = all_65_control_chars();
    assert_eq!(controls.len(), 65);
    assert!(controls.iter().all(|c| c.is_control()));
}

#[test]
fn zram_maint_copy_and_preset_tables_pass_invariants() {
    let size_keys: HashSet<&str> = ZRAM_SIZE_PRESETS.iter().map(|&(k, _, _)| k).collect();
    let algo_keys: HashSet<&str> = ZRAM_ALGO_PRESETS.iter().map(|&(k, _, _)| k).collect();
    assert_eq!(size_keys.len(), ZRAM_SIZE_PRESETS.len());
    assert_eq!(algo_keys.len(), ZRAM_ALGO_PRESETS.len());
    assert!(!ZRAM_SIZE_PRESETS.is_empty());
    assert!(!ZRAM_ALGO_PRESETS.is_empty());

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
fn detect_active_zram_devices_parses_proc_swaps_and_token_boundaries() {
    let sample = "Filename\t\t\t\tType\t\tSize\tUsed\tPriority\n\
/dev/nvme0n1p2                          partition\t4194300\t0\t-2\n\
/swapfile                               file\t\t2097148\t0\t-3\n\
  \t/dev/zram1                          partition\t8388604\t1024\t100\n\
/dev/zram2                              partition\t4194300\t0\t100\n\
/dev/zram9999999999                     partition\t4194300\t0\t100\n\
/dev/zram10000000000                    partition\t4194300\t0\t100\n\
/dev/zram                               partition\t4194300\t0\t100\n\
/dev/zram0p1                            partition\t4194300\t0\t100\n\
/dev/zram+1                             partition\t4194300\t0\t100\n\
/dev/zram0/../sda                       partition\t4194300\t0\t100\n\
/dev/zram\u{FF10}                       partition\t4194300\t0\t100\n\
/dev/ZRAM0                              partition\t4194300\t0\t100\n\
zram0                                   partition\t4194300\t0\t100\n\
//dev/zram0                             partition\t4194300\t0\t100\n";
    assert_eq!(
        detect_active_zram_devices_from_swaps(sample),
        vec![
            "/dev/zram1".to_string(),
            "/dev/zram2".to_string(),
            "/dev/zram9999999999".to_string(),
        ]
    );

    assert!(detect_active_zram_devices_from_swaps("Filename Type Size Used Priority\n").is_empty());
    assert!(detect_active_zram_devices_from_swaps("/dev/zram0\tpartition\t1024\t0\t100").is_empty());
    assert!(detect_active_zram_devices_from_swaps("").is_empty());

    // NOTE: Prod observations in `helpers.rs:56-71`:
    // 1. Does not verify column count or `Type == "partition"`, so a bare `/dev/zram0` line or
    //    `file` entry is accepted.
    // 2. Does not deduplicate repeated `/dev/zram0` lines in malformed input.
    // 3. Skips line 0 unconditionally without checking the `"Filename"` header.
    let sparse_and_dup = "Header\n/dev/zram0\n/dev/zram0\tfile\t0\t0\t0\n";
    assert_eq!(
        detect_active_zram_devices_from_swaps(sparse_and_dup),
        vec!["/dev/zram0".to_string(), "/dev/zram0".to_string()]
    );
}

#[test]
fn detect_active_zram_devices_rejects_all_17_bidi_all_64_non_tab_controls_and_18_ws() {
    let mut raw = String::from("Filename\tType\tSize\tUsed\tPriority\n");
    for ch in ALL_17_BIDI_CHARS {
        raw.push_str(&format!("{ch}/dev/zram0\tpartition\t1024\t0\t100\n"));
        raw.push_str(&format!("/dev/zram{ch}0\tpartition\t1024\t0\t100\n"));
        raw.push_str(&format!("/dev/zram0{ch}\tpartition\t1024\t0\t100\n"));
        raw.push_str(&format!("/dev/zram0\tpartition\t1024\t0\t100{ch}\n"));
    }

    let controls = all_65_control_chars();
    let mut non_tab_count = 0_usize;
    for ch in controls {
        if ch == '\t' {
            continue;
        }
        non_tab_count += 1;
        // Skip `\n` in line body because it starts a new line (tested as header/body split).
        if ch == '\n' {
            continue;
        }
        raw.push_str(&format!("/dev/zram0{ch}\tpartition\t1024\t0\t100\n"));
        // Skip trailing `\r` because `str::lines()` strips `\r\n` as a valid CRLF terminator.
        if ch != '\r' {
            raw.push_str(&format!("/dev/zram0\tpartition\t1024\t0\t100{ch}\n"));
        }
    }
    assert_eq!(non_tab_count, 64);

    for ws in ALL_18_NON_ASCII_WHITESPACE {
        raw.push_str(&format!("{ws}/dev/zram0\tpartition\t1024\t0\t100\n"));
        raw.push_str(&format!("/dev/zram{ws}0\tpartition\t1024\t0\t100\n"));
        raw.push_str(&format!("/dev/zram0{ws}partition\t1024\t0\t100\n"));
    }

    // Valid tab-separated control sentinel proves only malformed lines were dropped.
    raw.push_str("/dev/zram0\tpartition\t8388604\t512\t100\n");
    raw.push_str("/dev/zram12\tpartition\t4194300\t0\t100\n");

    assert_eq!(
        detect_active_zram_devices_from_swaps(&raw),
        vec!["/dev/zram0".to_string(), "/dev/zram12".to_string()]
    );
}

#[test]
fn detect_active_zram_devices_handles_crlf_bare_cr_and_caps_line_count() {
    let crlf = "Filename\tType\tSize\tUsed\tPriority\r\n/dev/zram3\tpartition\t1024\t0\t100\r\n";
    assert_eq!(
        detect_active_zram_devices_from_swaps(crlf),
        vec!["/dev/zram3".to_string()]
    );

    // Standalone CR does not split lines in `str::lines()`, so it is rejected as a non-tab control.
    let bare_cr = "Filename\tType\tSize\tUsed\tPriority\n/dev/zram4\r/dev/zram5\tpartition\t1024\t0\t100\n";
    assert!(detect_active_zram_devices_from_swaps(bare_cr).is_empty());

    // Exact 4095 / 4096 / 4097 boundaries plus interleaved invalid lines before valid entries.
    for count in [4095_usize, 4096, 4097, 4200] {
        let mut buf = String::from("Filename\tType\tSize\tUsed\tPriority\n");
        for i in 0..count {
            buf.push_str(&format!("/dev/zram{i}\tpartition\t1024\t0\t100\n"));
        }
        let parsed = detect_active_zram_devices_from_swaps(&buf);
        let expected_len = count.min(4096);
        assert_eq!(parsed.len(), expected_len, "count={count}");
        assert_eq!(parsed.first().map(String::as_str), Some("/dev/zram0"));
        assert_eq!(
            parsed.last().map(String::as_str),
            Some(format!("/dev/zram{}", expected_len - 1).as_str())
        );
    }

    // NOTE: `.take(MAX_PROC_SWAPS_LINES)` runs AFTER `.filter_map(...)`, so invalid lines before
    // valid entries do not consume the 4096 accepted-device budget (but still get scanned).
    let mut with_noise = String::from("Filename\tType\tSize\tUsed\tPriority\n");
    for _ in 0..50 {
        with_noise.push_str("/dev/zram\u{202E}0\tpartition\t1024\t0\t100\n");
    }
    for i in 0..4096 {
        with_noise.push_str(&format!("/dev/zram{i}\tpartition\t1024\t0\t100\n"));
    }
    assert_eq!(detect_active_zram_devices_from_swaps(&with_noise).len(), 4096);
}

#[test]
fn normalize_zram_size_and_algo_handle_boundaries_bidi_controls_and_unicode_ws() {
    for (raw, expected) in [
        ("min(ram / 2, 4096)", "min(ram / 2, 4096)"),
        ("  MIN(\tRAM\r/\n2,\x0c4096)  ", "min(ram / 2, 4096)"),
        ("min(ram/2,8192)", "min(ram / 2, 8192)"),
        ("MIN ( RAM / 2 , 8192 )", "min(ram / 2, 8192)"),
        ("ram/2", "ram / 2"),
        ("Ram\t/\n2", "ram / 2"),
        ("RAM", "ram"),
        ("r\x0ca\tm", "ram"),
        // VT (\x0B) is NOT ASCII whitespace, so it fails exact match and falls back.
        ("r\x0bam", "min(ram / 2, 4096)"),
        ("", "min(ram / 2, 4096)"),
        ("ram * 4", "min(ram / 2, 4096)"),
        ("min(ram, 4096)", "min(ram / 2, 4096)"),
        ("ram/2;reboot", "min(ram / 2, 4096)"),
    ] {
        assert_eq!(
            normalize_zram_size_preset(raw),
            expected,
            "size preset {raw:?}"
        );
    }

    for (raw, expected) in [
        ("zstd", "zstd"),
        ("lz4", "lz4"),
        ("  LZ4\t\r\n", "lz4"),
        ("lzo-rle", "lzo-rle"),
        ("  LZO-RLE ", "lzo-rle"),
        ("lzo", "zstd"),
        ("zstd-fast", "zstd"),
        ("lz4;id", "zstd"),
        ("", "zstd"),
    ] {
        assert_eq!(normalize_zram_algo(raw), expected, "algo {raw:?}");
    }

    // All 17 Bidi chars fall back cleanly for both normalizers.
    for ch in ALL_17_BIDI_CHARS {
        assert_eq!(
            normalize_zram_size_preset(&format!("ram{ch}")),
            "min(ram / 2, 4096)"
        );
        assert_eq!(normalize_zram_algo(&format!("lz4{ch}")), "zstd");
    }

    // Non-ASCII-whitespace controls fall back cleanly for both normalizers.
    for ch in all_65_control_chars() {
        if !ch.is_ascii_whitespace() {
            assert_eq!(
                normalize_zram_size_preset(&format!("r{ch}am")),
                "min(ram / 2, 4096)"
            );
            assert_eq!(normalize_zram_algo(&format!("l{ch}z4")), "zstd");
        }
    }

    // NOTE: Asymmetric whitespace handling — `normalize_zram_size_preset` strips only ASCII
    // whitespace (so surrounding `\u{00A0}` falls back), whereas `normalize_zram_algo` uses
    // `str::trim()` (so surrounding Unicode whitespace matches `"lz4"` while interior falls back).
    for ws in ALL_18_NON_ASCII_WHITESPACE {
        assert_eq!(
            normalize_zram_size_preset(&format!("{ws}ram{ws}")),
            "min(ram / 2, 4096)"
        );
        assert_eq!(
            normalize_zram_size_preset(&format!("ram{ws}/2")),
            "min(ram / 2, 4096)"
        );
        assert_eq!(normalize_zram_algo(&format!("{ws}lz4{ws}")), "lz4");
        assert_eq!(normalize_zram_algo(&format!("lz{ws}4")), "zstd");
    }
}

#[test]
fn read_proc_swaps_bounded_enforces_limits_symlinks_types_and_utf8() {
    let dir = TempDir::new("bounded-read");

    let valid_path = dir.path().join("swaps-valid.txt");
    let sample = "Filename\tType\tSize\tUsed\tPriority\n/dev/zram0\tpartition\t1024\t0\t100\n";
    fs::write(&valid_path, sample).expect("write valid swaps fixture");
    let read_ok = read_proc_swaps_bounded(&valid_path, MAX_PROC_SWAPS_BYTES)
        .expect("valid swaps fixture should read cleanly");
    assert_eq!(
        detect_active_zram_devices_from_swaps(&read_ok),
        vec!["/dev/zram0".to_string()]
    );

    // Exact boundary succeeds; cap - 1 fails with InvalidData.
    assert_eq!(
        read_proc_swaps_bounded(&valid_path, sample.len()).expect("exact limit should succeed"),
        sample
    );
    assert_eq!(
        read_proc_swaps_bounded(&valid_path, sample.len() - 1)
            .expect_err("oversize file must be rejected")
            .kind(),
        io::ErrorKind::InvalidData
    );

    // Zero-byte limit: empty file ok, 1-byte file rejected.
    let empty_path = dir.path().join("swaps-empty.txt");
    fs::write(&empty_path, b"").expect("write empty fixture");
    assert_eq!(read_proc_swaps_bounded(&empty_path, 0).unwrap(), "");
    assert_eq!(
        read_proc_swaps_bounded(&empty_path, MAX_PROC_SWAPS_BYTES).unwrap(),
        ""
    );
    let one_byte = dir.path().join("swaps-one.txt");
    fs::write(&one_byte, b"a").expect("write one-byte fixture");
    assert_eq!(
        read_proc_swaps_bounded(&one_byte, 0).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );

    // Exact MAX_PROC_SWAPS_BYTES (128 KiB) succeeds; +1 fails with InvalidData.
    let at_max = dir.path().join("swaps-at-max.txt");
    let over_max = dir.path().join("swaps-over-max.txt");
    fs::write(&at_max, vec![b'a'; MAX_PROC_SWAPS_BYTES]).expect("write max fixture");
    fs::write(&over_max, vec![b'a'; MAX_PROC_SWAPS_BYTES + 1]).expect("write over-max fixture");
    assert_eq!(
        read_proc_swaps_bounded(&at_max, MAX_PROC_SWAPS_BYTES)
            .expect("exact 128 KiB fixture must succeed")
            .len(),
        MAX_PROC_SWAPS_BYTES
    );
    assert_eq!(
        read_proc_swaps_bounded(&over_max, MAX_PROC_SWAPS_BYTES)
            .expect_err("128 KiB + 1 fixture must fail")
            .kind(),
        io::ErrorKind::InvalidData
    );

    // Kernel `/proc/*` entries can be symlinks: `O_NOFOLLOW` must NOT be set.
    let link_path = dir.path().join("swaps-link.txt");
    symlink(&valid_path, &link_path).expect("create symlink fixture");
    assert_eq!(
        read_proc_swaps_bounded(&link_path, MAX_PROC_SWAPS_BYTES)
            .expect("symlink fixture should resolve cleanly without O_NOFOLLOW"),
        sample
    );

    // Dangling symlink returns NotFound; directory returns PermissionDenied.
    let dangling = dir.path().join("swaps-dangling.txt");
    symlink(dir.path().join("does-not-exist"), &dangling).expect("create dangling symlink");
    assert_eq!(
        read_proc_swaps_bounded(&dangling, MAX_PROC_SWAPS_BYTES)
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    let subdir = dir.path().join("as-dir");
    fs::create_dir(&subdir).expect("create subdir fixture");
    assert_eq!(
        read_proc_swaps_bounded(&subdir, MAX_PROC_SWAPS_BYTES)
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );

    // Valid multibyte UTF-8 succeeds; invalid UTF-8 fails with InvalidData.
    let utf8_path = dir.path().join("swaps-utf8.txt");
    fs::write(&utf8_path, "表头\n").expect("write utf8 fixture");
    assert_eq!(
        read_proc_swaps_bounded(&utf8_path, MAX_PROC_SWAPS_BYTES).unwrap(),
        "表头\n"
    );
    let bad_utf8_path = dir.path().join("swaps-bad-utf8.bin");
    fs::write(&bad_utf8_path, [0xff, 0xfe, b'\n']).expect("write invalid utf8 fixture");
    assert_eq!(
        read_proc_swaps_bounded(&bad_utf8_path, MAX_PROC_SWAPS_BYTES)
            .expect_err("invalid utf8 must fail")
            .kind(),
        io::ErrorKind::InvalidData
    );

    // Missing file returns NotFound.
    assert_eq!(
        read_proc_swaps_bounded(&dir.path().join("missing.txt"), MAX_PROC_SWAPS_BYTES)
            .expect_err("missing file must fail")
            .kind(),
        io::ErrorKind::NotFound
    );
}
