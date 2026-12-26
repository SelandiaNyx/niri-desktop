//! Unit tests for `mangohud` submodules: compile-time invariants, slug/position/serde
//! roundtrips, strict `pci_dev` sanitization, header-precedence and heuristic preset
//! inference, allowlisted override boundary validation, renderer safety, and RAII filesystem
//! probing/writing with symlink and size-cap guards.
//!
//! - **What this file owns**: Deterministic pure-Rust unit tests for `types`, `parse`, `render`,
//!   and isolated `io` edge cases (full live-preset roundtrip stays in `gaming_and_affinity/tests.rs`).
//! - **Explicitly does NOT touch**: real user `$XDG_CONFIG_HOME`, `env::set_var`, hardcoded host
//!   paths, or GPU sysfs devices.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::super::has_control_or_bidi;
use super::io::{apply_mangohud_preset_at, probe_mangohud_status_at};
use super::parse::{
    MAX_MANGOHUD_OVERRIDES, extract_preserved_mangohud_overrides, parse_mangohud_config,
};
use super::render::{render_mangohud_config, sanitize_pci_dev};
use super::types::{MangoHudPosition, MangoHudPreset, MangoHudStatus};

type PresetAliasCase = (&'static str, Option<MangoHudPreset>);
type PositionAliasCase = (&'static str, Option<MangoHudPosition>);
type ParseCase = (
    &'static str,
    MangoHudPreset,
    MangoHudPosition,
    Option<&'static str>,
);

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

const ALL_PRESERVED_OVERRIDE_KEYS: [&str; 23] = [
    "fps_limit",
    "fps_limit_method",
    "vsync",
    "gl_vsync",
    "vulkan_present_mode",
    "toggle_hud",
    "toggle_hud_position",
    "toggle_preset",
    "toggle_fps_limit",
    "toggle_logging",
    "reload_cfg",
    "upload_log",
    "reset_fps_metrics",
    "font_size",
    "font_scale",
    "font_file",
    "font_file_text",
    "output_folder",
    "blacklist",
    "control",
    "gl_size_query",
    "gl_bind_framebuffer",
    "gl_dont_flip",
];

const fn bidi_table_is_strictly_sorted() -> bool {
    let mut i = 1;
    while i < ALL_17_BIDI_CHARS.len() {
        if ALL_17_BIDI_CHARS[i] as u32 <= ALL_17_BIDI_CHARS[i - 1] as u32 {
            return false;
        }
        i += 1;
    }
    true
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "niridesk-mangohud-unit-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create isolated temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn const_invariants_defaults_and_control_bidi_predicate() {
    const { assert!(ALL_17_BIDI_CHARS.len() == 17) };
    const { assert!(bidi_table_is_strictly_sorted()) };
    const { assert!(MangoHudPreset::ALL.len() == 4) };
    const { assert!(MangoHudPosition::ALL.len() == 4) };
    const { assert!(ALL_PRESERVED_OVERRIDE_KEYS.len() == 23) };
    const { assert!(MAX_MANGOHUD_OVERRIDES == ALL_PRESERVED_OVERRIDE_KEYS.len()) };
    const { assert!(std::mem::size_of::<MangoHudPreset>() > 0) };
    const { assert!(std::mem::size_of::<MangoHudPosition>() > 0) };
    const { assert!(std::mem::size_of::<MangoHudStatus>() > 0) };

    assert_eq!(MangoHudPreset::default(), MangoHudPreset::Horizontal);
    assert_eq!(MangoHudPosition::default(), MangoHudPosition::TopLeft);

    for ch in ALL_17_BIDI_CHARS {
        assert!(has_control_or_bidi(&format!("a{ch}b")), "missed Bidi {ch:?}");
    }
    let mut control_count = 0_usize;
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        control_count += 1;
        assert!(has_control_or_bidi(&format!("a{ch}b")), "missed ctrl {ch:?}");
    }
    assert_eq!(control_count, 65);
    assert!(!has_control_or_bidi("0000:03:00.0 Shift_R+F12 /opt/hud"));
}

#[test]
fn preset_and_position_slugs_roundtrip_aliases_unicode_ws_and_serde() {
    for preset in MangoHudPreset::ALL {
        let slug = preset.as_slug();
        assert_eq!(MangoHudPreset::from_slug(slug), Some(preset));
        let json = serde_json::to_string(&preset).expect("serialize preset");
        assert_eq!(json, format!("\"{slug}\""));
        let decoded: MangoHudPreset = serde_json::from_str(&json).expect("deserialize preset");
        assert_eq!(decoded, preset);
    }

    let preset_cases: [PresetAliasCase; 15] = [
        ("fps", Some(MangoHudPreset::Minimal)),
        ("FPS_ONLY", Some(MangoHudPreset::Minimal)),
        (" bar ", Some(MangoHudPreset::Horizontal)),
        ("BASIC", Some(MangoHudPreset::Horizontal)),
        ("extended", Some(MangoHudPreset::Detailed)),
        ("ALL", Some(MangoHudPreset::Full)),
        ("complete", Some(MangoHudPreset::Full)),
        ("\u{00A0}full\u{2003}", Some(MangoHudPreset::Full)),
        ("\t\r\nminimal\u{3000}", Some(MangoHudPreset::Minimal)),
        ("", None),
        ("   \t\u{0085}", None),
        ("unknown", None),
        ("minimal\u{202E}", None),
        ("full\x00", None),
        ("极简", None),
    ];
    for (raw, expected) in preset_cases {
        assert_eq!(MangoHudPreset::from_slug(raw), expected, "slug={raw:?}");
    }

    for pos in MangoHudPosition::ALL {
        let val = pos.as_conf_value();
        assert_eq!(MangoHudPosition::from_conf_value(val), Some(pos));
        let json = serde_json::to_string(&pos).expect("serialize position");
        assert_eq!(json, format!("\"{val}\""));
        let decoded: MangoHudPosition = serde_json::from_str(&json).expect("deserialize position");
        assert_eq!(decoded, pos);
    }

    let pos_cases: [PositionAliasCase; 9] = [
        (" TOP-RIGHT ", Some(MangoHudPosition::TopRight)),
        ("\u{00A0}bottom-left\u{3000}", Some(MangoHudPosition::BottomLeft)),
        ("\t\nBottom-Right\r", Some(MangoHudPosition::BottomRight)),
        ("center", None),
        ("top_left", None),
        ("top-left\u{202E}", None),
        ("top-left\x07", None),
        ("", None),
        ("   ", None),
    ];
    for (raw, expected) in pos_cases {
        assert_eq!(MangoHudPosition::from_conf_value(raw), expected, "pos={raw:?}");
    }

    let status = MangoHudStatus {
        installed: true,
        config_path: PathBuf::from("MangoHud/MangoHud.conf"),
        config_exists: true,
        active_preset: MangoHudPreset::Detailed,
        position: MangoHudPosition::BottomRight,
        pci_dev: Some("0000:03:00.0".to_string()),
    };
    let status_json = serde_json::to_string(&status).expect("serialize status");
    let status_back: MangoHudStatus =
        serde_json::from_str(&status_json).expect("deserialize status");
    assert_eq!(status_back, status);
}

#[test]
fn sanitize_pci_dev_filters_length_bidi_controls_and_injection() {
    let exact_32 = "0".repeat(32);
    let too_long_33 = "0".repeat(33);

    // Valid full DBDF (`DDDD:BB:DD.F` / 8-digit domain) and short (`BB:DD.F`) forms.
    assert_eq!(sanitize_pci_dev(Some("0000:00:02.0")), Some("0000:00:02.0"));
    assert_eq!(sanitize_pci_dev(Some(" 0000:03:00.0 ")), Some("0000:03:00.0"));
    assert_eq!(
        sanitize_pci_dev(Some("\u{00A0}abcd:EF:12.3\u{3000}")),
        Some("abcd:EF:12.3")
    );
    assert_eq!(
        sanitize_pci_dev(Some("00000000:03:00.7")),
        Some("00000000:03:00.7")
    );
    assert_eq!(sanitize_pci_dev(Some("03:00.0")), Some("03:00.0"));
    assert_eq!(sanitize_pci_dev(Some(" 0a:1F.7 ")), Some("0a:1F.7"));

    // Reject non-BDF hex runs, oversized strings, empty/whitespace, and injection payloads.
    for rejected in [
        exact_32.as_str(),
        too_long_33.as_str(),
        "",
        "   \t\r\n\u{00A0}\u{3000}",
        "0000:01:00.0\nfps_limit=1",
        "0000:01:00.0;id",
        "pci_dev=0000:01:00.0",
        "0000:0g:00.0",
        "../0000:01:00.0",
        // Punctuation-only and malformed BDF grammar cases.
        ":::",
        "...",
        "..",
        "a:b:c",
        "0000:03:00",
        "03:00",
        "0000:03:00.8",
        "03:00.8",
        "03:00.f",
        "0000:03:00.0.1",
        "0000:03:00.0:1",
        "000:03:00.0",
        "000000000:03:00.0",
        "3:00.0",
        "03:0.0",
        "00:00:00.0",
    ] {
        assert_eq!(
            sanitize_pci_dev(Some(rejected)),
            None,
            "expected reject for {rejected:?}"
        );
    }
    assert_eq!(sanitize_pci_dev(None), None);

    for ch in ALL_17_BIDI_CHARS {
        let embedded = format!("0000:01{ch}:00.0");
        let trailing = format!("0000:01:00.0{ch}");
        let leading = format!("{ch}0000:01:00.0");
        assert_eq!(sanitize_pci_dev(Some(&embedded)), None, "bidi {ch:?}");
        assert_eq!(sanitize_pci_dev(Some(&trailing)), None, "bidi {ch:?}");
        assert_eq!(sanitize_pci_dev(Some(&leading)), None, "bidi {ch:?}");
    }

    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        let embedded = format!("0000:01{ch}:00.0");
        assert_eq!(sanitize_pci_dev(Some(&embedded)), None, "ctrl {ch:?}");
    }
}

#[test]
fn parse_header_precedence_heuristics_and_whitespace_edges() {
    let cases: [ParseCase; 16] = [
        (
            "# Managed by NiriDesk Studio (preset=minimal)\nfull\ncore_load\nio_read\n",
            MangoHudPreset::Minimal,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "# preset=bogus\n# preset=detailed; custom\nfps_only\nposition=bottom-right\n",
            MangoHudPreset::Detailed,
            MangoHudPosition::BottomRight,
            None,
        ),
        (
            "# preset=full\n# preset=minimal\n",
            MangoHudPreset::Full,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "# preset=full\u{202E}\n",
            MangoHudPreset::Full,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "fps_only\nhorizontal\nfull\nframe_timing\nposition=bottom-left\n",
            MangoHudPreset::Minimal,
            MangoHudPosition::BottomLeft,
            None,
        ),
        (
            "horizontal\nfull\nframe_timing\n",
            MangoHudPreset::Horizontal,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "fps_only=0\nframe_timing=1\npci_dev=0000:01:00.0\n",
            MangoHudPreset::Detailed,
            MangoHudPosition::TopLeft,
            Some("0000:01:00.0"),
        ),
        (
            "fps_only=FALSE\nhorizontal=0\nfull=false\nvulkan_driver\n",
            MangoHudPreset::Detailed,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "core_load\nio_read\nposition=bottom-right\n",
            MangoHudPreset::Full,
            MangoHudPosition::BottomRight,
            None,
        ),
        (
            "core_load\nio_write\n",
            MangoHudPreset::Full,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "core_load\n",
            MangoHudPreset::Horizontal,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "io_read\n",
            MangoHudPreset::Horizontal,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "fps_only=00\n",
            MangoHudPreset::Minimal,
            MangoHudPosition::TopLeft,
            None,
        ),
        (
            "POSITION = Bottom-Right\r\nPCI_DEV = 0000:0a:00.0\r\n\u{00A0}engine_version\u{3000}\r\n",
            MangoHudPreset::Detailed,
            MangoHudPosition::BottomRight,
            Some("0000:0a:00.0"),
        ),
        (
            "position=top-right\nposition=center\npci_dev=0000:02:00.0\npci_dev=bad\u{202E}\n",
            MangoHudPreset::Horizontal,
            MangoHudPosition::TopRight,
            Some("0000:02:00.0"),
        ),
        (
            "# comment only\n   \t\n",
            MangoHudPreset::Horizontal,
            MangoHudPosition::TopLeft,
            None,
        ),
    ];

    for (raw, preset, pos, pci) in cases {
        let got = parse_mangohud_config(raw);
        assert_eq!(
            got,
            (preset, pos, pci.map(str::to_string)),
            "input={raw:?}"
        );
    }

    assert_eq!(
        parse_mangohud_config(""),
        (MangoHudPreset::Horizontal, MangoHudPosition::TopLeft, None)
    );
    // Bare CR is not treated as a line separator by `str::lines()`.
    assert_eq!(
        parse_mangohud_config("fps_only\rposition=bottom-right"),
        (MangoHudPreset::Horizontal, MangoHudPosition::TopLeft, None)
    );
}

#[test]
fn extract_preserved_overrides_enforces_allowlist_ranges_length_and_bidi() {
    let mut all_keys_buf = String::new();
    for key in ALL_PRESERVED_OVERRIDE_KEYS {
        if key == "font_size" {
            all_keys_buf.push_str("font_size=24\n");
        } else if key == "font_scale" {
            all_keys_buf.push_str("font_scale=1.25\n");
        } else if key == "fps_limit" {
            all_keys_buf.push_str("fps_limit=60,120\n");
        } else {
            all_keys_buf.push_str(&format!("{key}=1\n"));
        }
    }
    all_keys_buf.push_str("gpu_stats=0\ncpu_stats=0\nbackground_alpha=0\nposition=bottom-right\n");
    all_keys_buf.push_str("pci_dev=0000:01:00.0\nunknown_directive=1\nFPS_LIMIT=30\n");
    let all_kept = extract_preserved_mangohud_overrides(&all_keys_buf);
    assert_eq!(all_kept.len(), MAX_MANGOHUD_OVERRIDES);
    assert!(all_kept.iter().any(|l| l == "fps_limit=60,120"));
    assert!(!all_kept.iter().any(|l| l.starts_with("FPS_LIMIT=")));
    assert!(!all_kept.iter().any(|l| l.starts_with("gpu_stats=")));
    assert!(!all_kept.iter().any(|l| l.starts_with("position=")));
    assert!(!all_kept.iter().any(|l| l.starts_with("pci_dev=")));

    // Bare flag without `=` is accepted.
    assert_eq!(
        extract_preserved_mangohud_overrides("gl_dont_flip\nfps_limit\n"),
        vec!["gl_dont_flip".to_string(), "fps_limit".to_string()]
    );

    // Numeric range boundaries.
    for bad in [
        "font_size=5.99",
        "font_size=96.01",
        "font_size=NaN",
        "font_size=inf",
        "font_size=-inf",
        "font_size=-6",
        "font_size=abc",
        "font_size=",
        "font_scale=0.249",
        "font_scale=4.001",
        "font_scale=NaN",
        "font_scale=inf",
        "font_scale=-1",
        "font_scale=0",
        "font_scale=",
        "fps_limit=10001",
        "fps_limit=",
        "fps_limit=60,",
        "fps_limit=,60",
        "fps_limit=-60",
        "fps_limit=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16",
    ] {
        assert!(
            extract_preserved_mangohud_overrides(bad).is_empty(),
            "should reject {bad:?}"
        );
    }

    for good in [
        "font_size=6",
        "font_size=6.0",
        "font_size=96",
        "font_size=96.0",
        "font_scale=0.25",
        "font_scale=1",
        "font_scale=4.0",
        "fps_limit=0",
        "fps_limit=10000",
        "fps_limit=60, 120, 240",
        "fps_limit=0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15",
    ] {
        assert_eq!(
            extract_preserved_mangohud_overrides(good),
            vec![good.to_string()],
            "should accept {good:?}"
        );
    }

    // Exact 512-byte line length cap on `trimmed`.
    let prefix = "output_folder=";
    let ok_512 = format!("{prefix}{}", "a".repeat(512 - prefix.len()));
    let bad_513 = format!("{prefix}{}", "a".repeat(513 - prefix.len()));
    assert_eq!(ok_512.len(), 512);
    assert_eq!(bad_513.len(), 513);
    assert_eq!(extract_preserved_mangohud_overrides(&ok_512), vec![ok_512]);
    assert!(extract_preserved_mangohud_overrides(&bad_513).is_empty());

    // Canonical 17 Bidi chars and all C0/DEL/C1 controls (excluding line-splitting `\n`).
    for ch in ALL_17_BIDI_CHARS {
        let poisoned = format!("toggle_hud=F1{ch}2");
        assert!(
            extract_preserved_mangohud_overrides(&poisoned).is_empty(),
            "missed Bidi {ch:?}"
        );
    }
    for ch in ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
    {
        if ch == '\n' {
            continue;
        }
        let poisoned = format!("toggle_hud=F1{ch}2");
        assert!(
            extract_preserved_mangohud_overrides(&poisoned).is_empty(),
            "missed ctrl {ch:?}"
        );
    }
}

#[test]
fn render_roundtrips_all_preset_position_pairs_and_isolates_injection() {
    for preset in MangoHudPreset::ALL {
        for pos in MangoHudPosition::ALL {
            let rendered = render_mangohud_config(preset, pos, Some("0000:05:00.0"), None);
            assert!(rendered.ends_with('\n'));
            assert!(rendered.contains(&format!("preset={}", preset.as_slug())));
            assert!(rendered.contains(&format!("position={}\n", pos.as_conf_value())));
            assert!(rendered.contains("pci_dev=0000:05:00.0\n"));
            assert!(!rendered.contains("# Preserved custom user overrides"));
            assert_eq!(
                parse_mangohud_config(&rendered),
                (preset, pos, Some("0000:05:00.0".to_string()))
            );
        }
    }

    let injected = render_mangohud_config(
        MangoHudPreset::Minimal,
        MangoHudPosition::TopRight,
        Some("0000:01:00.0\nfps_limit=1\u{202E}"),
        Some("gpu_stats=0\nfps_limit=144\nFPS_LIMIT=60\ntoggle_hud=Shift_R+F12\n"),
    );
    assert!(!injected.contains("pci_dev="));
    assert!(!injected.contains("fps_limit=1\n"));
    assert!(!injected.contains("FPS_LIMIT=60"));
    assert!(!injected.contains("gpu_stats=0\n\n"));
    assert!(injected.contains("\n# Preserved custom user overrides\n"));
    assert!(injected.contains("fps_limit=144\n"));
    assert!(injected.contains("toggle_hud=Shift_R+F12\n"));
}

#[test]
fn io_probe_and_apply_honor_raii_tempdir_symlinks_and_size_cap() {
    let dir = TempDir::new("io-guards");
    let conf = dir.path().join("MangoHud/MangoHud.conf");

    let missing = probe_mangohud_status_at(&conf);
    assert!(!missing.config_exists);
    assert_eq!(missing.config_path, conf);
    assert_eq!(missing.active_preset, MangoHudPreset::Horizontal);
    assert_eq!(missing.position, MangoHudPosition::TopLeft);
    assert_eq!(missing.pci_dev, None);

    let applied = apply_mangohud_preset_at(
        &conf,
        MangoHudPreset::Detailed,
        MangoHudPosition::BottomLeft,
        Some("0000:04:00.0"),
    )
    .expect("apply preset to isolated temp dir");
    assert!(applied.config_exists);
    assert_eq!(applied.active_preset, MangoHudPreset::Detailed);
    assert_eq!(applied.position, MangoHudPosition::BottomLeft);
    assert_eq!(applied.pci_dev.as_deref(), Some("0000:04:00.0"));

    #[cfg(unix)]
    {
        let mode = fs::metadata(&conf)
            .expect("stat written config")
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0, "config must never be executable");
        assert_eq!(mode & 0o600, 0o600, "owner must have rw permissions");
    }

    // Inject custom override, then switch preset with malicious `preferred_pci_dev`.
    let mut raw = fs::read_to_string(&conf).expect("read config");
    raw.push_str("fps_limit=165\n");
    fs::write(&conf, raw).expect("append override");

    let switched = apply_mangohud_preset_at(
        &conf,
        MangoHudPreset::Full,
        MangoHudPosition::TopRight,
        Some("0000:09:00.0\nfps_limit=1"),
    )
    .expect("switch preset keeping existing pci_dev");
    assert_eq!(switched.active_preset, MangoHudPreset::Full);
    assert_eq!(switched.position, MangoHudPosition::TopRight);
    assert_eq!(switched.pci_dev.as_deref(), Some("0000:04:00.0"));
    let switched_raw = fs::read_to_string(&conf).expect("read switched config");
    assert!(switched_raw.contains("fps_limit=165\n"));
    assert!(!switched_raw.contains("fps_limit=1\n"));

    // Oversized file (> 256 KiB) is rejected by bounded read.
    let huge = dir.path().join("huge.conf");
    fs::write(&huge, vec![b'a'; 256 * 1024 + 1]).expect("write oversized config");
    assert!(!probe_mangohud_status_at(&huge).config_exists);

    // Symlink target must be rejected for both probing and writing.
    #[cfg(unix)]
    {
        let real_target = dir.path().join("real.conf");
        fs::write(&real_target, "fps_only\n").expect("write real target");
        let link_path = dir.path().join("link.conf");
        symlink(&real_target, &link_path).expect("create symlink");
        assert!(!probe_mangohud_status_at(&link_path).config_exists);
        assert!(
            apply_mangohud_preset_at(
                &link_path,
                MangoHudPreset::Full,
                MangoHudPosition::BottomRight,
                Some("0000:01:00.0"),
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(&real_target).expect("read untouched target"),
            "fps_only\n"
        );
    }
}
