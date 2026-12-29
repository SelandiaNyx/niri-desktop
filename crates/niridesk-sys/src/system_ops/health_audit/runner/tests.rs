//! Focused unit tests for `health_audit::runner`: canonical 17 Bidi/C0/C1/Unicode whitespace
//! sanitization, bounded `O_NONBLOCK` proc/sysfs reads without `O_NOFOLLOW`, `.take(MAX)` after
//! `.filter_map`, Layer 1–7 builder invariants, RAII temp-dir root checks, and strict-absolute
//! root path gating.

use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::super::super::bootstrap_tier::{BootstrapProfileRecord, BootstrapProfileTier};
use super::super::super::keyring_audit::{KeyringAuditReport, KeyringPamStatus, KeyringUnlockState};
use super::super::super::storage_and_packages::RemoteSecurityReport;
use super::super::types_and_guards::{
    AuditSeverity, HealthAuditItem, NiriGuardsAudit, SessionEnvAudit,
};
use super::layers_desktop::{
    build_layer1_compositor, build_layer2_gpu_vaapi, build_layer3_audio,
    build_layer4_portal_dbus, build_layer5_fonts_fcitx,
};
use super::layers_system::{build_layer6_storage_maintenance, build_layer7_security_integrity};
use super::probes::{SyncProbeSnapshot, run_layer1_kdl_probe, run_niri_guards_probe};
use super::run_seven_layer_health_audit_with_roots;
use super::sanitize_and_io::{
    MAX_AUDIT_TEXT_CHARS, MAX_PROC_LINES, MAX_PROC_READ_BYTES,
    PROBE_TIMEOUT, is_strict_absolute_path, parse_btrfs_async_discard,
    parse_swappiness, parse_zram_active, read_proc_or_sysfs_bounded, sanitize_audit_item,
    sanitize_audit_text,
};
use crate::audio_guard::{AudioGuardStatus, UsbAudioSinkGuardInfo};
use crate::hardware::GpuDeviceInfo;

/// Canonical 17 Unicode Bidi override/isolate/mark and invisible format characters.
const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

type AuditFieldRef<'a> = (&'a str, &'a str);
type Layer5Case = (bool, bool, AuditSeverity, &'static str, &'static str);
type Layer6Case = (bool, u32, bool, &'static str, usize, AuditSeverity, &'static str);
type SwappinessCase = (&'static str, Option<u32>);

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory guard preventing leaked directories on panic or early return.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create isolated temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn contains_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

fn assert_item_text_clean(item: &HealthAuditItem) {
    let en_fields: [AuditFieldRef<'_>; 4] = [
        ("layer_en", &item.layer_en),
        ("title_en", &item.title_en),
        ("detail_en", &item.detail_en),
        ("hint_en", &item.hint_en),
    ];
    for (name, val) in en_fields {
        assert!(
            !contains_cjk(val),
            "layer {} {name} must contain 0 CJK chars: {val}",
            item.layer_index
        );
    }
    let all_fields: [AuditFieldRef<'_>; 8] = [
        ("layer_zh", &item.layer_zh),
        ("layer_en", &item.layer_en),
        ("title_zh", &item.title_zh),
        ("title_en", &item.title_en),
        ("detail_zh", &item.detail_zh),
        ("detail_en", &item.detail_en),
        ("hint_zh", &item.hint_zh),
        ("hint_en", &item.hint_en),
    ];
    for (name, val) in all_fields {
        assert!(
            !val.chars()
                .any(|c| c.is_control() || crate::text_sanitize::is_bidi_or_invisible_format(c)),
            "layer {} {name} contains forbidden control or Bidi char: {val:?}",
            item.layer_index
        );
        assert!(
            val.chars().count() <= MAX_AUDIT_TEXT_CHARS,
            "layer {} {name} exceeded MAX_AUDIT_TEXT_CHARS",
            item.layer_index
        );
    }
}

fn sample_usb_sink(rate_hz: u32, headroom: u32) -> UsbAudioSinkGuardInfo {
    UsbAudioSinkGuardInfo {
        node_name: "alsa_output.usb-dac".to_string(),
        display_name: "USB DAC".to_string(),
        hardware_rate_hz: rate_hz,
        current_headroom: headroom,
        current_period_size: 128,
        recommended_headroom: 1024,
        recommended_period_size: 512,
        xrun_errors: None,
    }
}

fn sample_intel_gpu(driver: &str, with_render_node: bool) -> GpuDeviceInfo {
    GpuDeviceInfo {
        card_name: "card0".to_string(),
        sysfs_card_path: PathBuf::from("/sys/class/drm/card0"),
        sysfs_device_path: PathBuf::from("/sys/class/drm/card0/device"),
        render_node: with_render_node.then(|| PathBuf::from("/dev/dri/renderD128")),
        pci_bdf: "0000:00:02.0".to_string(),
        vendor_id: "8086".to_string(),
        device_id: "0001".to_string(),
        driver: driver.to_string(),
        model_name: "Sample GPU".to_string(),
        has_connected_display: true,
    }
}

fn sample_base_security(ufw_active: bool, ufw_conf: Option<bool>, firewalld: bool) -> RemoteSecurityReport {
    RemoteSecurityReport {
        ufw_service_active: ufw_active,
        ufw_conf_enabled: ufw_conf,
        firewalld_active: firewalld,
        keyring_audit: KeyringAuditReport {
            state: KeyringUnlockState::Unlocked,
            pam: KeyringPamStatus::default(),
            ..KeyringAuditReport::default()
        },
        ..RemoteSecurityReport::default()
    }
}

#[test]
fn sanitize_audit_text_enforces_canonical_17_bidi_c0_c1_and_unicode_whitespace() {
    const {
        assert!(MAX_AUDIT_TEXT_CHARS == 1024);
        assert!(MAX_PROC_LINES == 4096);
        assert!(MAX_PROC_READ_BYTES == 128 * 1024);
        assert!(PROBE_TIMEOUT.as_secs() == 4);
    }

    // Every single one of the canonical 17 Bidi/invisible format characters is stripped without
    // consuming budget or inserting whitespace.
    for ch in CANONICAL_17_BIDI {
        assert!(crate::text_sanitize::is_bidi_or_invisible_format(ch));
        assert_eq!(sanitize_audit_text(&format!("a{ch}b"), 16), "ab", "bidi {ch:?}");
        assert_eq!(sanitize_audit_text(&ch.to_string(), 16), "", "solo bidi {ch:?}");
        assert_eq!(sanitize_audit_text(&format!("a{ch}"), 1), "a", "cap bidi {ch:?}");
    }

    // Exhaustive C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) check = 65 code points.
    let mut ctrl_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        ctrl_count += 1;
        let expected = if matches!(ch, '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}') {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(sanitize_audit_text(&format!("a{ch}b"), 16), expected, "ctrl {ch:?}");
    }
    assert_eq!(ctrl_count, 65);

    // Unicode whitespace collapses to a single ASCII space and trims both ends.
    let unicode_ws = "\u{00A0}\u{2003}KDL\u{2028}\t\r\n\u{2029}check\u{3000}\u{202F}ok\u{205F}";
    assert_eq!(sanitize_audit_text(unicode_ws, MAX_AUDIT_TEXT_CHARS), "KDL check ok");

    // Combined hostile input keeps tokens separated while stripping all poison bytes.
    let poisoned = "\u{FEFF}KDL\t\u{202E}validation\n\r\u{2066}failed\x07\x1B:\u{200B} line\u{061C} 3  ";
    assert_eq!(
        sanitize_audit_text(poisoned, MAX_AUDIT_TEXT_CHARS),
        "KDL validation failed: line 3"
    );

    // Scalar truncation boundaries (no ellipsis added by sanitize_audit_text).
    assert_eq!(sanitize_audit_text("hello world", 0), "");
    assert_eq!(sanitize_audit_text("", 8), "");
    assert_eq!(sanitize_audit_text("hello world", 5), "hello");
    assert_eq!(sanitize_audit_text("ab cd", 3), "ab");
    assert_eq!(sanitize_audit_text("你好世界", 2), "你好");
    assert_eq!(sanitize_audit_text("🦀é你", 2), "🦀é");
    assert_eq!(sanitize_audit_text("  \u{200B}\x07a", 1), "a");
    let over_cap = "x".repeat(MAX_AUDIT_TEXT_CHARS + 50);
    assert_eq!(sanitize_audit_text(&over_cap, MAX_AUDIT_TEXT_CHARS).len(), MAX_AUDIT_TEXT_CHARS);
}

#[test]
fn sanitize_audit_item_cleans_all_eight_fields() {
    let over = format!("{}尾", "a".repeat(MAX_AUDIT_TEXT_CHARS + 12));
    let item = sanitize_audit_item(HealthAuditItem {
        layer_index: 6,
        layer_zh: "存储\n\u{202E}维护".to_string(),
        layer_en: "Storage\t\u{2066}Maintenance".to_string(),
        title_zh: "\u{FEFF}透明大页\u{202E}".to_string(),
        title_en: "ZRAM, THP & .pacnew\x07 Maintenance".to_string(),
        severity: AuditSeverity::Warn,
        detail_zh: "ZRAM：已激活\r\nOK".to_string(),
        detail_en: over,
        hint_zh: "修复\u{0085}THP".to_string(),
        hint_en: "fix\nTHP\tnow".to_string(),
    });
    assert_eq!(item.layer_zh, "存储 维护");
    assert_eq!(item.layer_en, "Storage Maintenance");
    assert_eq!(item.title_zh, "透明大页");
    assert_eq!(item.title_en, "ZRAM, THP & .pacnew Maintenance");
    assert_eq!(item.detail_zh, "ZRAM：已激活 OK");
    assert_eq!(item.detail_en.chars().count(), MAX_AUDIT_TEXT_CHARS);
    assert_eq!(item.hint_zh, "修复 THP");
    assert_eq!(item.hint_en, "fix THP now");
    assert_item_text_clean(&item);
}

#[test]
fn bounded_proc_parsers_enforce_take_after_filter_and_exact_bounds() {
    // Blank/header lines must NOT consume MAX_PROC_LINES before valid entries.
    let mut swaps_with_blanks = String::from("Filename\t\tType\t\tSize\tUsed\tPriority\n");
    for _ in 0..MAX_PROC_LINES + 50 {
        swaps_with_blanks.push_str("   \n");
    }
    swaps_with_blanks.push_str("/dev/zram0 partition 8388604 0 100\n");
    assert!(parse_zram_active(&swaps_with_blanks));

    // Exactly MAX_PROC_LINES - 1 valid non-zram entries still allow entry #MAX_PROC_LINES to match.
    let mut swaps_edge_ok = String::new();
    for i in 0..(MAX_PROC_LINES - 1) {
        swaps_edge_ok.push_str(&format!("/dev/nvme0n1p{i} partition 1024 0 -2\n"));
    }
    swaps_edge_ok.push_str("/dev/zram1 partition 8388604 0 100\n");
    assert!(parse_zram_active(&swaps_edge_ok));

    // Exactly MAX_PROC_LINES valid non-zram entries cap the scan before a trailing zram line.
    let mut swaps_edge_cap = String::new();
    for i in 0..MAX_PROC_LINES {
        swaps_edge_cap.push_str(&format!("/dev/nvme0n1p{i} partition 1024 0 -2\n"));
    }
    swaps_edge_cap.push_str("/dev/zram0 partition 8388604 0 100\n");
    assert!(!parse_zram_active(&swaps_edge_cap));
    // Header line mentioning `/dev/zram0` is ignored.
    assert!(!parse_zram_active("Filename /dev/zram0\n/dev/sda2 partition 1024 0 -2\n"));

    // Non-btrfs / malformed lines must NOT consume MAX_PROC_LINES before valid btrfs entries.
    let mut mounts_with_noise = String::new();
    for i in 0..MAX_PROC_LINES + 50 {
        mounts_with_noise.push_str(&format!("tmpfs /tmp/m{i} tmpfs rw,nosuid 0 0\n"));
        mounts_with_noise.push_str("malformed-line-too-few-fields\n");
    }
    mounts_with_noise.push_str("/dev/nvme0n1p2 / btrfs rw,relatime,discard=async 0 0\n");
    assert!(parse_btrfs_async_discard(&mounts_with_noise));

    // Exact MAX_PROC_LINES boundary on real btrfs lines.
    let mut btrfs_edge_ok = String::new();
    for i in 0..(MAX_PROC_LINES - 1) {
        btrfs_edge_ok.push_str(&format!("/dev/sda1 /m{i} btrfs rw,relatime 0 0\n"));
    }
    btrfs_edge_ok.push_str("/dev/sdb1 /home btrfs discard=async,rw 0 0\n");
    assert!(parse_btrfs_async_discard(&btrfs_edge_ok));

    let mut btrfs_edge_cap = String::new();
    for i in 0..MAX_PROC_LINES {
        btrfs_edge_cap.push_str(&format!("/dev/sda1 /m{i} btrfs rw,relatime 0 0\n"));
    }
    btrfs_edge_cap.push_str("/dev/sdb1 /home btrfs rw,discard=async 0 0\n");
    assert!(!parse_btrfs_async_discard(&btrfs_edge_cap));

    // Exact option token matching rejects substrings and non-btrfs mounts.
    assert!(!parse_btrfs_async_discard(
        "/dev/sda1 /mnt/btrfs ext4 rw,discard=async 0 0\n\
         /dev/sdb1 / btrfs rw,nodiscard=async 0 0\n\
         /dev/sdc1 /data btrfs rw,discard=sync 0 0\n\
         /dev/sdd1 /var btrfs rw,discard=async2 0 0\n\
         /dev/sde1 /opt btrfs rw,x-discard=async 0 0\n"
    ));

    // `vm.swappiness` kernel range `0..=200`.
    let cases: [SwappinessCase; 10] = [
        ("0", Some(0)), ("1", Some(1)), ("60", Some(60)), ("100", Some(100)),
        ("200", Some(200)), ("  150 ", None), ("201", None), ("999", None),
        ("-1", None), ("12abc", None),
    ];
    for (raw, expected) in cases {
        assert_eq!(parse_swappiness(raw), expected, "raw={raw:?}");
    }
    assert_eq!(parse_swappiness(""), None);
    assert_eq!(parse_swappiness(&u32::MAX.to_string()), None);
}

#[test]
fn bounded_proc_or_sysfs_reader_uses_raii_tempdir_and_follows_symlinks() {
    let tmp = TempDirGuard::new("niridesk-runner-io");
    let real_file = tmp.path().join("real.txt");
    let link_file = tmp.path().join("link.txt");
    let dangling = tmp.path().join("dangling.txt");
    let empty_file = tmp.path().join("empty.txt");
    let bad_utf8 = tmp.path().join("bad-utf8.bin");

    fs::write(&real_file, "ok-content").expect("write real file");
    fs::write(&empty_file, "").expect("write empty file");
    fs::write(&bad_utf8, [0xFF_u8, 0xFE, 0x80]).expect("write invalid utf8");
    symlink(&real_file, &link_file).expect("create valid symlink");
    symlink(tmp.path().join("missing-target"), &dangling).expect("create dangling symlink");

    // Follows valid symlinks (no O_NOFOLLOW) and enforces exact byte cap boundary.
    assert_eq!(read_proc_or_sysfs_bounded(&link_file, 64).as_deref(), Some("ok-content"));
    assert_eq!(read_proc_or_sysfs_bounded(&link_file, 10).as_deref(), Some("ok-content"));
    assert!(read_proc_or_sysfs_bounded(&link_file, 9).is_none());

    // Empty file and zero-byte cap boundary.
    assert_eq!(read_proc_or_sysfs_bounded(&empty_file, 0).as_deref(), Some(""));
    assert!(read_proc_or_sysfs_bounded(&real_file, 0).is_none());

    // Rejects invalid UTF-8, dangling symlinks, directories, and missing paths cleanly.
    assert!(read_proc_or_sysfs_bounded(&bad_utf8, 64).is_none());
    assert!(read_proc_or_sysfs_bounded(&dangling, 64).is_none());
    assert!(read_proc_or_sysfs_bounded(tmp.path(), 64).is_none());
    assert!(read_proc_or_sysfs_bounded(&tmp.path().join("nonexistent"), 64).is_none());
}

#[test]
fn desktop_layer_builders_preserve_severity_tokens_and_purity() {
    let l1 = build_layer1_compositor((
        AuditSeverity::Error,
        "语法错误\n第 3 行".to_string(),
        "KDL\t\u{202E}error".to_string(),
    ));
    assert_eq!(l1.layer_index, 1);
    assert_eq!(l1.severity, AuditSeverity::Error);
    assert_eq!(l1.detail_en, "KDL error");
    assert_item_text_clean(&l1);

    let gpus = [sample_intel_gpu("xe", true)];
    let l2 = build_layer2_gpu_vaapi(&gpus, &["iHD_drv_video.so".to_string()], false, true);
    assert_eq!(l2.layer_index, 2);
    assert_eq!(l2.severity, AuditSeverity::Ok);
    assert_item_text_clean(&l2);

    // Layer 3: unknown pulse version or underbuffered >=96kHz USB sink downgrades to Warn.
    let empty_audio = AudioGuardStatus {
        wireplumber_guard_installed: false,
        pulse_wine_guard_installed: false,
        wireplumber_conf_path: PathBuf::new(),
        pipewire_pulse_conf_path: PathBuf::new(),
        high_rate_usb_sinks: Vec::new(),
        total_usb_xruns: None,
    };
    let l3_ok = build_layer3_audio(true, true, "17.0", &empty_audio);
    assert_eq!(l3_ok.severity, AuditSeverity::Ok);
    let l3_unknown_pulse = build_layer3_audio(true, true, "unknown", &empty_audio);
    assert_eq!(l3_unknown_pulse.severity, AuditSeverity::Warn);
    let l3_inactive = build_layer3_audio(false, true, "17.0", &empty_audio);
    assert!(l3_inactive.detail_en.contains("PipeWire: inactive"));

    let low_usb = AudioGuardStatus {
        high_rate_usb_sinks: vec![sample_usb_sink(96_000, 256)],
        ..empty_audio.clone()
    };
    let l3_low = build_layer3_audio(true, true, "17.0", &low_usb);
    assert_eq!(l3_low.severity, AuditSeverity::Warn);
    assert!(l3_low.detail_en.contains("high-rate USB headroom: low"));

    let saved = AudioGuardStatus { wireplumber_guard_installed: true, ..low_usb };
    let pending = build_layer3_audio(true, true, "17.0", &saved);
    assert_eq!(pending.severity, AuditSeverity::Warn);
    assert!(pending.detail_en.contains("headroom rule saved"));
    assert!(!pending.detail_en.contains("high-rate USB headroom: low"));
    assert_item_text_clean(&pending);

    let protected_usb = AudioGuardStatus {
        high_rate_usb_sinks: vec![sample_usb_sink(96_000, 1024)],
        ..empty_audio
    };
    let l3_prot = build_layer3_audio(true, true, "17.0", &protected_usb);
    assert_eq!(l3_prot.severity, AuditSeverity::Ok);
    assert!(l3_prot.detail_en.contains("high-rate USB headroom: protected"));
    for item in [&l3_ok, &l3_unknown_pulse, &l3_inactive, &l3_low, &l3_prot] {
        assert_item_text_clean(item);
    }

    // Layer 4: binary-present vs missing hint distinction.
    let l4_ok = build_layer4_portal_dbus(true, true, true);
    assert_eq!(l4_ok.severity, AuditSeverity::Ok);
    let l4_on_demand = build_layer4_portal_dbus(true, false, true);
    assert_eq!(l4_on_demand.severity, AuditSeverity::Warn);
    assert!(l4_on_demand.hint_en.contains("on demand"));
    let l4_missing = build_layer4_portal_dbus(false, false, false);
    assert!(l4_missing.hint_en.contains("not installed"));
    assert!(l4_missing.hint_en.contains("DBUS_SESSION_BUS_ADDRESS"));
    for item in [&l4_ok, &l4_on_demand, &l4_missing] {
        assert_item_text_clean(item);
    }

    // Layer 5 truth table.
    let l5_cases: [Layer5Case; 4] = [
        (true, true, AuditSeverity::Ok, "present", "installed"),
        (false, true, AuditSeverity::Warn, "present", "not installed"),
        (true, false, AuditSeverity::Warn, "missing", "installed"),
        (false, false, AuditSeverity::Warn, "missing", "not installed"),
    ];
    for (fcitx, fonts, sev, fonts_tok, fcitx_tok) in l5_cases {
        let item = build_layer5_fonts_fcitx(fcitx, fonts);
        assert_eq!(item.layer_index, 5);
        assert_eq!(item.severity, sev);
        assert!(item.detail_en.contains(&format!("Font directories: {fonts_tok}")));
        assert!(item.detail_en.contains(&format!("Fcitx5: {fcitx_tok}")));
        assert_item_text_clean(&item);
    }
}

#[test]
fn system_layer_builders_enforce_thp_firewall_keyring_and_guard_precedence() {
    let l6_cases: [Layer6Case; 5] = [
        (true, 100, true, "madvise", 0, AuditSeverity::Ok, "THP: madvise"),
        (true, 60, false, "never", 0, AuditSeverity::Ok, "THP: never"),
        (true, 60, false, "always", 0, AuditSeverity::Ok, "THP: always"),
        (false, 60, false, "madvise", 0, AuditSeverity::Ok, "ZRAM: inactive"),
        (true, 60, false, "unavailable", 3, AuditSeverity::Warn, "pending .pacnew/.pacsave: 3"),
    ];
    for (zram, swap, discard, thp, pac_cnt, sev, token) in l6_cases {
        let item = build_layer6_storage_maintenance(zram, Some(swap), discard, thp, Some((pac_cnt,false)));
        assert_eq!(item.layer_index, 6);
        assert_eq!(item.severity, sev);
        assert!(item.detail_en.contains(token), "missing token `{token}` in `{}`", item.detail_en);
        assert_item_text_clean(&item);
    }

    for counts in [None,Some((0,true)),Some((7,true))] {
        let item=build_layer6_storage_maintenance(true,None,false,"madvise",counts);
        assert_eq!(item.severity,AuditSeverity::Warn);
        assert!(item.detail_en.contains("scan incomplete"));
        assert!(item.detail_en.contains("vm.swappiness=unknown"));
        assert!(!item.detail_en.contains("pending .pacnew/.pacsave: 0"));
        assert_item_text_clean(&item);
    }

    // Layer 7: `ufw_service_active` without `ufw_conf_enabled == Some(true)` is NOT firewall_ok.
    let no_guards = NiriGuardsAudit::default();
    let no_env = SessionEnvAudit::default();
    let sec_ufw_off = sample_base_security(true, Some(false), false);
    let l7_ufw_off = build_layer7_security_integrity(true, &sec_ufw_off, &no_guards, &no_env, None);
    assert_eq!(l7_ufw_off.severity, AuditSeverity::Warn);
    assert!(l7_ufw_off.detail_en.contains("Firewall: disabled"));
    assert!(l7_ufw_off.detail_en.contains("Manual Deploy"));

    // Firewalld alone satisfies `firewall_ok`.
    let sec_fwd = sample_base_security(false, None, true);
    let env_ok = SessionEnvAudit {
        present_ok: vec!["60-niridesk-proxy.conf"],
        invalid: Vec::new(),
    };
    let rec = BootstrapProfileRecord {
        profile: BootstrapProfileTier::Standard,
        recorded_at: None,
    };
    let l7_ok = build_layer7_security_integrity(true, &sec_fwd, &no_guards, &env_ok, Some(rec));
    assert_eq!(l7_ok.severity, AuditSeverity::Ok);
    assert!(l7_ok.detail_en.contains("Firewall: enabled"));
    assert!(l7_ok.detail_en.contains("Niri guards: ok"));
    assert!(l7_ok.detail_en.contains("Session env: ok (60-niridesk-proxy.conf)"));
    assert!(l7_ok.detail_en.contains("Standard Tier (0 AUR)"));

    // `kdl_invalid` / `env_invalid` escalate to Error even when firewall and polkit are healthy.
    let bad_guards = NiriGuardsAudit {
        missing: vec!["workspaces.kdl"],
        invalid: vec!["custom-window-rules.kdl"],
    };
    let l7_err = build_layer7_security_integrity(true, &sec_fwd, &bad_guards, &no_env, None);
    assert_eq!(l7_err.severity, AuditSeverity::Error);
    assert!(l7_err.detail_en.contains("Niri guards: invalid (custom-window-rules.kdl)"));

    // Locked keyring downgrades healthy firewall/polkit to Warn.
    let mut sec_locked = sample_base_security(true, Some(true), false);
    sec_locked.keyring_audit.state = KeyringUnlockState::Locked;
    let l7_locked = build_layer7_security_integrity(true, &sec_locked, &no_guards, &no_env, None);
    assert_eq!(l7_locked.severity, AuditSeverity::Warn);
    assert!(l7_locked.hint_en.contains("locked"));

    // Default `SyncProbeSnapshot` holds conservative safe fallbacks.
    let snap = SyncProbeSnapshot::default();
    assert_eq!(snap.pulse_ver, "unknown");
    assert_eq!(snap.swappiness, None);
    assert_eq!(snap.thp_mode, "unavailable");

    for item in [&l7_ufw_off, &l7_ok, &l7_err, &l7_locked] {
        assert_item_text_clean(item);
    }
}

#[tokio::test]
async fn strict_absolute_paths_and_audit_roots_guard_relative_and_temp_inputs() {
    assert!(is_strict_absolute_path(Path::new("/etc")));
    assert!(!is_strict_absolute_path(Path::new("")));
    assert!(!is_strict_absolute_path(Path::new("relative/xdg")));
    assert!(!is_strict_absolute_path(Path::new("./niri")));
    assert!(!is_strict_absolute_path(Path::new("/etc/bad\0path")));

    assert_eq!(run_layer1_kdl_probe(None).await.0, AuditSeverity::Warn);
    assert!(run_niri_guards_probe(None).await.invalid.is_empty());

    // Relative roots are rejected before any filesystem traversal occurs.
    let rel_report = run_seven_layer_health_audit_with_roots(
        Path::new("relative-niri"),
        Path::new("relative-xdg"),
        Path::new("relative-etc"),
    )
    .await;
    assert_eq!(rel_report.items.len(), 7);
    assert_eq!(rel_report.items[0].severity, AuditSeverity::Warn);
    assert!(rel_report.items[0].detail_en.contains("not found"));
    assert!(rel_report.items[5].detail_en.contains("pending .pacnew/.pacsave: unknown"));
    assert!(rel_report.items[6].detail_en.contains("Session env: not configured"));
    assert_eq!(
        rel_report.ok_count + rel_report.warn_count + rel_report.error_count,
        rel_report.items.len()
    );
    for (idx, item) in rel_report.items.iter().enumerate() {
        assert_eq!(item.layer_index, (idx as u8) + 1);
        assert_item_text_clean(item);
    }

    // Isolated RAII temp roots exercise live pacnew scanning and invalid guard/env detection.
    let tmp = TempDirGuard::new("niridesk-runner-roots");
    let niri_dir = tmp.path().join("niri");
    let xdg_dir = tmp.path().join("xdg");
    let etc_dir = tmp.path().join("etc");
    fs::create_dir_all(niri_dir.join("conf")).expect("create niri/conf");
    fs::create_dir_all(xdg_dir.join("environment.d")).expect("create xdg/environment.d");
    fs::create_dir_all(&etc_dir).expect("create etc");

    fs::write(niri_dir.join("conf/custom-window-rules.kdl"), "window-rule {\n")
        .expect("write malformed guard kdl");
    fs::write(etc_dir.join("alpha.conf.pacnew"), "# pacnew\n").expect("write pacnew");
    fs::write(etc_dir.join("beta.conf.pacsave"), "# pacsave\n").expect("write pacsave");
    // Symlinked drop-in file must be flagged invalid by `inspect_session_env_dropins`.
    let outside = tmp.path().join("outside-proxy.conf");
    fs::write(&outside, "HTTP_PROXY=http://127.0.0.1:8080\n").expect("write outside proxy");
    symlink(&outside, xdg_dir.join("environment.d/60-niridesk-proxy.conf"))
        .expect("symlink proxy drop-in");

    let live_report = run_seven_layer_health_audit_with_roots(&niri_dir, &xdg_dir, &etc_dir).await;
    assert_eq!(live_report.items.len(), 7);
    assert_eq!(live_report.items[5].severity, AuditSeverity::Warn);
    assert!(live_report.items[5].detail_en.contains("pending .pacnew/.pacsave: 2"));
    assert_eq!(live_report.items[6].severity, AuditSeverity::Error);
    assert!(live_report.items[6].detail_en.contains("Niri guards: invalid (custom-window-rules.kdl)"));
    assert!(live_report.items[6].detail_en.contains("Session env: invalid (60-niridesk-proxy.conf)"));
    assert_eq!(
        live_report.ok_count + live_report.warn_count + live_report.error_count,
        live_report.items.len()
    );
    for (idx, item) in live_report.items.iter().enumerate() {
        assert_eq!(item.layer_index, (idx as u8) + 1);
        assert_item_text_clean(item);
    }
}
