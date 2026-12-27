//! Focused unit tests for `deep_kernel::scx_sched`.
//!
//! # Responsibilities
//! - Verifies scheduler choice metadata, active `ops` parsing, env-key matching, lossless config
//!   rendering for both `/etc/default/scx` and `/etc/scx_loader/config.toml`, sysfs probing,
//!   Polkit argv validation, and transition polling.
//!
//! # Non-Responsibilities
//! - Performs no privileged execution or mutations outside isolated temporary directories.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::model::ScxSchedulerChoice;
use super::probe::{parse_scx_active_choice, probe_scx_runtime_in};
use super::render::{
    is_active_env_key, is_commented_env_key, render_etc_default_scx, render_scx_loader_toml,
};
use super::switch::{
    SCX_LOADER_SWITCH_PKEXEC_SCRIPT, SCX_SWITCH_PKEXEC_SCRIPT, build_scx_switch_polkit_args,
    wait_for_scx_transition_in,
};
use crate::system_ops::write_staged_polkit_file;

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-ASCII, non-control Unicode `White_Space` code points (excludes ASCII `' '`).
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

fn all_65_controls() -> impl Iterator<Item = char> {
    ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory guard scoped by PID and monotonic sequence number.
struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let p = env::temp_dir().join(format!(
            "niridesk-scx-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).expect("create isolated test temp dir");
        Self(p)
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

#[test]
fn choice_aliases_and_metadata_round_trip() {
    assert_eq!(ScxSchedulerChoice::from_slug("default"), Some(ScxSchedulerChoice::DefaultEevdf));
    assert_eq!(ScxSchedulerChoice::from_slug("EEVDF"), Some(ScxSchedulerChoice::DefaultEevdf));
    assert_eq!(ScxSchedulerChoice::from_slug("lavd"), Some(ScxSchedulerChoice::ScxLavd));
    assert_eq!(ScxSchedulerChoice::from_slug("bpfland"), Some(ScxSchedulerChoice::ScxBpfland));
    assert_eq!(ScxSchedulerChoice::from_slug("rusty"), Some(ScxSchedulerChoice::ScxRusty));
    assert_eq!(ScxSchedulerChoice::from_slug("flash"), Some(ScxSchedulerChoice::ScxFlash));
    assert_eq!(ScxSchedulerChoice::from_slug("unknown"), None);
    assert_eq!(ScxSchedulerChoice::DefaultEevdf.binary_name(), None);

    for choice in ScxSchedulerChoice::ALL {
        assert_eq!(ScxSchedulerChoice::from_slug(choice.slug()), Some(choice));
        assert!(!choice.label(true).is_empty());
        assert!(!choice.label(false).is_empty());
        assert!(!choice.desc(true).is_empty());
        assert!(!choice.desc(false).is_empty());
    }
}

#[test]
fn parse_active_choice_handles_versioned_ops_and_fallbacks() {
    assert_eq!(
        parse_scx_active_choice("  LAVD_1.1.5_x86_64_unknown_linux_gnu\n"),
        ScxSchedulerChoice::ScxLavd
    );
    assert_eq!(
        parse_scx_active_choice("custom_scx_bpfland"),
        ScxSchedulerChoice::ScxBpfland
    );
    assert_eq!(parse_scx_active_choice("rusty_0.8"), ScxSchedulerChoice::ScxRusty);
    assert_eq!(parse_scx_active_choice("flash_1.0"), ScxSchedulerChoice::ScxFlash);
    assert_eq!(parse_scx_active_choice("   "), ScxSchedulerChoice::DefaultEevdf);
    assert_eq!(parse_scx_active_choice("other_sched"), ScxSchedulerChoice::DefaultEevdf);
}

#[test]
fn env_key_matchers_respect_comments_and_exact_key_names() {
    assert!(is_active_env_key("SCX_SCHEDULER=scx_lavd", "SCX_SCHEDULER"));
    assert!(is_active_env_key("  SCX_SCHEDULER = scx_lavd # inline", "SCX_SCHEDULER"));
    assert!(!is_active_env_key("SCX_SCHEDULER_EXTRA=1", "SCX_SCHEDULER"));
    assert!(!is_active_env_key("# SCX_SCHEDULER=scx_lavd", "SCX_SCHEDULER"));

    assert!(is_commented_env_key("# SCX_SCHEDULER=scx_lavd", "SCX_SCHEDULER"));
    assert!(is_commented_env_key("  #SCX_SCHEDULER = scx_rusty", "SCX_SCHEDULER"));
    assert!(!is_commented_env_key("# SCX_SCHEDULER_EXTRA=1", "SCX_SCHEDULER"));
    assert!(!is_commented_env_key("SCX_SCHEDULER=scx_lavd", "SCX_SCHEDULER"));
}

#[test]
fn render_etc_default_scx_handles_dedup_uncomment_append_and_revert() {
    let dup = "SCX_SCHEDULER=scx_lavd\nSCX_SCHEDULER=scx_rusty\nSCX_FLAGS='-S'\n";
    let updated = render_etc_default_scx(dup, ScxSchedulerChoice::ScxFlash);
    assert_eq!(
        updated,
        "SCX_SCHEDULER=scx_flash\n#SCX_SCHEDULER=scx_rusty\nSCX_FLAGS='-S'\n"
    );

    let missing_key = "SCX_FLAGS='--autopilot'";
    let appended = render_etc_default_scx(missing_key, ScxSchedulerChoice::ScxBpfland);
    assert_eq!(appended, "SCX_FLAGS='--autopilot'\n\nSCX_SCHEDULER=scx_bpfland\n");

    let uncommented = render_etc_default_scx("# SCX_SCHEDULER=scx_rusty\n", ScxSchedulerChoice::ScxLavd);
    assert_eq!(uncommented, "SCX_SCHEDULER=scx_lavd\n");

    let reverted = render_etc_default_scx(&updated, ScxSchedulerChoice::DefaultEevdf);
    assert_eq!(
        reverted,
        "# SCX_SCHEDULER=scx_flash\n#SCX_SCHEDULER=scx_rusty\nSCX_FLAGS='-S'\n"
    );

    assert_eq!(render_etc_default_scx("", ScxSchedulerChoice::DefaultEevdf), "");
}

#[test]
fn render_scx_loader_toml_updates_inserts_and_preserves_comments() {
    let existing = "# default_sched = \"scx_rusty\"\ndefault_mode = \"Auto\"\ndefault_sched = \"scx_lavd\"\n";
    assert_eq!(
        render_scx_loader_toml(existing, ScxSchedulerChoice::ScxBpfland),
        "# default_sched = \"scx_rusty\"\ndefault_mode = \"Auto\"\ndefault_sched = \"scx_bpfland\"\n"
    );

    let without_active = "# default_sched = \"scx_rusty\"\ndefault_mode = \"Auto\"\n";
    assert_eq!(
        render_scx_loader_toml(without_active, ScxSchedulerChoice::ScxFlash),
        "default_sched = \"scx_flash\"\n# default_sched = \"scx_rusty\"\ndefault_mode = \"Auto\"\n"
    );

    assert_eq!(
        render_scx_loader_toml(existing, ScxSchedulerChoice::DefaultEevdf),
        existing
    );
}

#[test]
fn probe_scx_runtime_in_handles_missing_disabled_and_non_executable_bins() {
    let tmp = TempDirGuard::new("probe");
    let missing = probe_scx_runtime_in(&tmp.path().join("absent"), &[], false);
    assert!(!missing.kernel_supported);
    assert_eq!(missing.state, "unavailable");
    assert_eq!(missing.active_ops, None);
    assert_eq!(missing.active_choice, ScxSchedulerChoice::DefaultEevdf);
    assert_eq!(missing.installed_schedulers, vec![ScxSchedulerChoice::DefaultEevdf]);

    let scx_root = tmp.path().join("sched_ext");
    fs::create_dir_all(scx_root.join("root")).unwrap();
    fs::write(scx_root.join("state"), "disabled\n").unwrap();
    fs::write(scx_root.join("root/ops"), "lavd_1.1.5_x86_64\n").unwrap();

    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let exec_bin = bin_dir.join("scx_lavd");
    fs::write(&exec_bin, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&exec_bin, fs::Permissions::from_mode(0o755)).unwrap();
    let non_exec_bin = bin_dir.join("scx_rusty");
    fs::write(&non_exec_bin, "not executable\n").unwrap();
    fs::set_permissions(&non_exec_bin, fs::Permissions::from_mode(0o644)).unwrap();

    let status = probe_scx_runtime_in(&scx_root, &[&bin_dir], true);
    assert!(status.kernel_supported);
    assert_eq!(status.state, "disabled");
    assert_eq!(status.active_ops.as_deref(), Some("lavd_1.1.5_x86_64"));
    assert_eq!(status.active_choice, ScxSchedulerChoice::DefaultEevdf);
    assert!(status.scx_service_enabled);
    assert_eq!(
        status.installed_schedulers,
        vec![ScxSchedulerChoice::DefaultEevdf, ScxSchedulerChoice::ScxLavd]
    );
}

#[test]
fn polkit_args_validate_units_and_staged_paths() {
    assert!(
        build_scx_switch_polkit_args(None, ScxSchedulerChoice::ScxLavd, "evil.service").is_err()
    );
    assert!(
        build_scx_switch_polkit_args(None, ScxSchedulerChoice::ScxLavd, "scx.service").is_err()
    );
    assert_eq!(
        build_scx_switch_polkit_args(None, ScxSchedulerChoice::DefaultEevdf, "scx_loader.service")
            .unwrap(),
        vec!["systemctl", "disable", "--now", "scx_loader.service"]
    );

    let staged = write_staged_polkit_file(b"default_sched = \"scx_rusty\"\n").unwrap();
    let loader_args = build_scx_switch_polkit_args(
        Some(&staged.file_path),
        ScxSchedulerChoice::ScxRusty,
        "scx_loader.service",
    )
    .unwrap();
    assert_eq!(loader_args[0], "/usr/bin/sh");
    assert_eq!(loader_args[1], "-euc");
    assert!(loader_args[2].contains("/etc/scx_loader/config.toml"));
    assert_eq!(loader_args[3], "niridesk-scx-loader-switch");

    let scx_args = build_scx_switch_polkit_args(
        Some(&staged.file_path),
        ScxSchedulerChoice::ScxBpfland,
        "scx.service",
    )
    .unwrap();
    assert_eq!(scx_args[3], "niridesk-scx-switch");
    assert_eq!(scx_args.last().map(String::as_str), Some("scx.service"));

    let bad_unit_err = build_scx_switch_polkit_args(
        Some(&staged.file_path),
        ScxSchedulerChoice::ScxLavd,
        "evil\u{202E}\x07.service",
    )
    .unwrap_err()
    .to_string();
    assert!(!bad_unit_err.contains('\u{202E}') && !bad_unit_err.contains('\x07'));

    for (script, target) in [
        (SCX_LOADER_SWITCH_PKEXEC_SCRIPT, "/etc/scx_loader/config.toml"),
        (SCX_SWITCH_PKEXEC_SCRIPT, "/etc/default/scx"),
    ] {
        assert!(script.starts_with("umask 077;"), "missing umask 077: {script}");
        assert!(script.contains(&format!("[ -L {target} ]")), "missing symlink guard: {script}");
        assert!(script.contains("if [ -n \"$orig\" ]; then rm -f -- \"$orig\"; fi;"));
    }
}

#[test]
fn probe_scx_runtime_in_sanitizes_bidi_and_control_in_sysfs() {
    let tmp = TempDirGuard::new("bidi");
    let scx_root = tmp.path().join("sched_ext");
    fs::create_dir_all(scx_root.join("root")).unwrap();
    fs::write(scx_root.join("state"), "enab\x07led\u{202E}\n").unwrap();
    fs::write(scx_root.join("root/ops"), "lavd\u{202E}\x07_1.0\n").unwrap();

    let status = probe_scx_runtime_in(&scx_root, &[], false);
    assert_eq!(status.state, "enabled");
    assert_eq!(status.active_ops.as_deref(), Some("lavd_1.0"));
    assert_eq!(status.active_choice, ScxSchedulerChoice::DefaultEevdf);
}

#[test]
fn wait_for_scx_transition_in_detects_attach_and_detach() {
    let tmp = TempDirGuard::new("wait");
    let scx_root = tmp.path().join("sched_ext");
    fs::create_dir_all(scx_root.join("root")).unwrap();
    fs::write(scx_root.join("state"), "enabled\n").unwrap();
    fs::write(scx_root.join("root/ops"), "lavd_1.1.5_x86_64\n").unwrap();

    assert!(wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::ScxLavd,
        Duration::from_millis(200),
    ));
    assert!(!wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::ScxFlash,
        Duration::from_millis(30),
    ));
    assert!(!wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::DefaultEevdf,
        Duration::from_millis(30),
    ));

    fs::write(scx_root.join("state"), "disabled\n").unwrap();
    assert!(wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::DefaultEevdf,
        Duration::from_millis(200),
    ));
}

#[test]
fn choice_slug_whitespace_unicode_and_language_purity() {
    let mut seen_slugs = Vec::new();
    let mut seen_bins = Vec::new();
    for choice in ScxSchedulerChoice::ALL {
        assert!(!seen_slugs.contains(&choice.slug()));
        seen_slugs.push(choice.slug());
        if let Some(bin) = choice.binary_name() {
            assert!(!seen_bins.contains(&bin));
            seen_bins.push(bin);
        }
        assert_eq!(
            ScxSchedulerChoice::from_slug(&format!("  \t{}\n", choice.slug().to_ascii_uppercase())),
            Some(choice)
        );
        // `en_US` labels/descriptions must contain zero CJK ideographs.
        assert!(
            !choice.label(false).chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
            "CJK leaked into en_US label: {:?}",
            choice.label(false)
        );
        assert!(
            !choice.desc(false).chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)),
            "CJK leaked into en_US desc: {:?}",
            choice.desc(false)
        );
    }

    assert_eq!(ScxSchedulerChoice::from_slug(""), None);
    assert_eq!(ScxSchedulerChoice::from_slug("   \t\r\n"), None);
    assert_eq!(ScxSchedulerChoice::from_slug("lavd\u{202E}"), None);
    assert_eq!(ScxSchedulerChoice::from_slug("lavd\x07"), None);
    for ws in UNICODE_WS_18 {
        assert!(ws.is_whitespace() && !ws.is_control());
        assert_eq!(
            ScxSchedulerChoice::from_slug(&format!("{ws}bpfland{ws}")),
            Some(ScxSchedulerChoice::ScxBpfland)
        );
    }
}

#[test]
fn parse_active_choice_edges_and_case_sensitivity() {
    assert_eq!(parse_scx_active_choice(""), ScxSchedulerChoice::DefaultEevdf);
    assert_eq!(
        parse_scx_active_choice("prefix_scx_lavd_suffix"),
        ScxSchedulerChoice::ScxLavd
    );
    assert_eq!(
        parse_scx_active_choice("ScX_FlAsH"),
        ScxSchedulerChoice::ScxFlash
    );
    assert_eq!(
        parse_scx_active_choice("BPFLAND_1.0"),
        ScxSchedulerChoice::ScxBpfland
    );
    assert_eq!(
        parse_scx_active_choice("RUSTY_2.0"),
        ScxSchedulerChoice::ScxRusty
    );
    assert_eq!(
        parse_scx_active_choice("my_lavd_custom"),
        ScxSchedulerChoice::DefaultEevdf
    );
    assert_eq!(
        parse_scx_active_choice("lavd\u{202E}_1.0"),
        ScxSchedulerChoice::ScxLavd
    );
    assert_eq!(
        parse_scx_active_choice("\u{202E}lavd_1.0"),
        ScxSchedulerChoice::DefaultEevdf
    );
    for ws in UNICODE_WS_18 {
        assert_eq!(
            parse_scx_active_choice(&ws.to_string()),
            ScxSchedulerChoice::DefaultEevdf
        );
    }
}

#[test]
fn env_key_matchers_and_renderers_cover_malformed_and_boundary_inputs() {
    assert!(!is_active_env_key("", "SCX_SCHEDULER"));
    assert!(!is_active_env_key("   ", "SCX_SCHEDULER"));
    assert!(!is_active_env_key("#", "SCX_SCHEDULER"));
    assert!(!is_active_env_key("SCX_SCHEDULER", "SCX_SCHEDULER"));
    assert!(!is_active_env_key("=scx_lavd", "SCX_SCHEDULER"));
    assert!(is_active_env_key("\tSCX_SCHEDULER=", "SCX_SCHEDULER"));
    assert!(!is_commented_env_key("## SCX_SCHEDULER=scx_lavd", "SCX_SCHEDULER"));
    assert!(!is_commented_env_key("# SCX_SCHEDULER", "SCX_SCHEDULER"));
    assert!(is_commented_env_key("  #\tSCX_SCHEDULER = ", "SCX_SCHEDULER"));

    // Empty input, triple duplicate active lines, multiple commented lines, trailing blank line.
    assert_eq!(
        render_etc_default_scx("", ScxSchedulerChoice::ScxLavd),
        "SCX_SCHEDULER=scx_lavd\n"
    );
    assert_eq!(
        render_etc_default_scx(
            "SCX_SCHEDULER=scx_lavd\nSCX_SCHEDULER=scx_rusty\nSCX_SCHEDULER=scx_flash\n",
            ScxSchedulerChoice::ScxBpfland
        ),
        "SCX_SCHEDULER=scx_bpfland\n#SCX_SCHEDULER=scx_rusty\n#SCX_SCHEDULER=scx_flash\n"
    );
    assert_eq!(
        render_etc_default_scx(
            "# SCX_SCHEDULER=scx_lavd\n# SCX_SCHEDULER=scx_rusty\n",
            ScxSchedulerChoice::ScxFlash
        ),
        "SCX_SCHEDULER=scx_flash\n# SCX_SCHEDULER=scx_rusty\n"
    );
    assert_eq!(
        render_etc_default_scx("SCX_FLAGS='-S'\n\n", ScxSchedulerChoice::ScxLavd),
        "SCX_FLAGS='-S'\n\nSCX_SCHEDULER=scx_lavd\n"
    );
    assert_eq!(
        render_etc_default_scx(
            "SCX_SCHEDULER=scx_lavd\nSCX_SCHEDULER=scx_rusty\n",
            ScxSchedulerChoice::DefaultEevdf
        ),
        "# SCX_SCHEDULER=scx_lavd\n# SCX_SCHEDULER=scx_rusty\n"
    );

    // TOML renderer edges: empty, no-space '=', duplicate active lines, inline comment.
    assert_eq!(
        render_scx_loader_toml("", ScxSchedulerChoice::ScxLavd),
        "default_sched = \"scx_lavd\"\n"
    );
    assert_eq!(
        render_scx_loader_toml("", ScxSchedulerChoice::DefaultEevdf),
        ""
    );
    assert_eq!(
        render_scx_loader_toml(
            "default_sched=\"scx_lavd\" # old\ndefault_sched = \"scx_rusty\"\n",
            ScxSchedulerChoice::ScxFlash
        ),
        "default_sched = \"scx_flash\"\ndefault_sched = \"scx_rusty\"\n"
    );
}

#[test]
fn probe_scx_runtime_in_unicode_matrix_and_dir_filtering() {
    let tmp = TempDirGuard::new("matrix");
    let scx_root = tmp.path().join("sched_ext");
    fs::create_dir_all(scx_root.join("root")).unwrap();

    let mut hostile = String::from("enabled");
    hostile.extend(ALL_17_BIDI);
    let mut ctrl_count = 0_usize;
    for ch in all_65_controls() {
        ctrl_count += 1;
        hostile.push(ch);
    }
    assert_eq!(ctrl_count, 65);
    hostile.extend(UNICODE_WS_18);
    fs::write(scx_root.join("state"), &hostile).unwrap();

    let mut hostile_ops = String::from("lavd");
    hostile_ops.extend(ALL_17_BIDI);
    hostile_ops.push_str("_1.0");
    fs::write(scx_root.join("root/ops"), &hostile_ops).unwrap();

    // Directory named `scx_lavd` (0755) and relative/empty bin dirs must be ignored;
    // duplicate executable across two dirs must not duplicate `installed_schedulers`.
    let bin_a = tmp.path().join("bin_a");
    let bin_b = tmp.path().join("bin_b");
    fs::create_dir_all(bin_a.join("scx_lavd")).unwrap();
    fs::create_dir_all(&bin_b).unwrap();
    let flash_a = bin_a.join("scx_flash");
    let flash_b = bin_b.join("scx_flash");
    fs::write(&flash_a, "#!/bin/sh\n").unwrap();
    fs::write(&flash_b, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&flash_a, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&flash_b, fs::Permissions::from_mode(0o755)).unwrap();

    let status = probe_scx_runtime_in(
        &scx_root,
        &[Path::new(""), Path::new("relative/bin"), &bin_a, &bin_b],
        false,
    );
    assert!(status.state.starts_with("enabled"));
    for ch in ALL_17_BIDI {
        assert!(!status.state.contains(ch));
        assert!(!status.active_ops.as_deref().unwrap_or("").contains(ch));
    }
    assert_eq!(status.active_ops.as_deref(), Some("lavd_1.0"));
    assert_eq!(
        status.installed_schedulers,
        vec![ScxSchedulerChoice::DefaultEevdf, ScxSchedulerChoice::ScxFlash]
    );
}

#[test]
fn polkit_args_rejects_bad_units_sanitizes_all_controls_and_handles_missing_staged() {
    for bad in ["", " scx.service ", "SCX.SERVICE", "../scx.service", "scx.service\n"] {
        assert!(
            build_scx_switch_polkit_args(None, ScxSchedulerChoice::DefaultEevdf, bad).is_err(),
            "should reject {bad:?}"
        );
    }

    let mut bad_unit = String::from("evil");
    bad_unit.extend(ALL_17_BIDI);
    for ch in all_65_controls() {
        bad_unit.push(ch);
    }
    bad_unit.push_str(".service");
    let err = build_scx_switch_polkit_args(None, ScxSchedulerChoice::DefaultEevdf, &bad_unit)
        .unwrap_err()
        .to_string();
    for ch in ALL_17_BIDI {
        assert!(!err.contains(ch), "bidi leaked into err: U+{:04X}", ch as u32);
    }
    for ch in all_65_controls() {
        assert!(!err.contains(ch), "control leaked into err: U+{:04X}", ch as u32);
    }

    let tmp = TempDirGuard::new("staged");
    let nonexistent = tmp.path().join("missing.conf");
    assert!(
        build_scx_switch_polkit_args(
            Some(&nonexistent),
            ScxSchedulerChoice::ScxLavd,
            "scx.service"
        )
        .is_err()
    );
    assert!(
        build_scx_switch_polkit_args(
            Some(tmp.path()),
            ScxSchedulerChoice::ScxLavd,
            "scx.service"
        )
        .is_err()
    );

    let staged = write_staged_polkit_file(b"SCX_SCHEDULER=scx_lavd\n").unwrap();
    let link_path = tmp.path().join("link.conf");
    std::os::unix::fs::symlink(&staged.file_path, &link_path).unwrap();
    assert!(
        build_scx_switch_polkit_args(
            Some(&link_path),
            ScxSchedulerChoice::ScxLavd,
            "scx.service"
        )
        .is_err()
    );
}

#[test]
fn wait_for_scx_transition_in_zero_timeout_and_raw_ops_behavior() {
    let tmp = TempDirGuard::new("wait_edge");
    let scx_root = tmp.path().join("sched_ext");
    assert!(wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::DefaultEevdf,
        Duration::ZERO
    ));
    assert!(!wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::ScxLavd,
        Duration::ZERO
    ));

    fs::create_dir_all(scx_root.join("root")).unwrap();
    fs::write(scx_root.join("state"), "enabled\n").unwrap();
    // Missing `root/ops` matches neither target nor DefaultEevdf.
    assert!(!wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::ScxLavd,
        Duration::ZERO
    ));
    assert!(!wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::DefaultEevdf,
        Duration::ZERO
    ));

    // NOTE: Unlike `probe_scx_runtime_in`, `wait_for_scx_transition_in` does not call
    // `strip_bidi_and_control` on `root/ops` before `parse_scx_active_choice`, so injected
    // Bidi/control chars fail closed instead of matching `ScxLavd`.
    fs::write(scx_root.join("root/ops"), "la\u{202E}\x07vd_1.0\n").unwrap();
    assert!(!wait_for_scx_transition_in(
        &scx_root,
        ScxSchedulerChoice::ScxLavd,
        Duration::ZERO
    ));
}
