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
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

fn unique_tmp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let p = env::temp_dir().join(format!(
        "niridesk-scx-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).unwrap();
    p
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
    let tmp = unique_tmp_dir("probe");
    let missing = probe_scx_runtime_in(&tmp.join("absent"), &[], false);
    assert!(!missing.kernel_supported);
    assert_eq!(missing.state, "unavailable");
    assert_eq!(missing.active_ops, None);
    assert_eq!(missing.active_choice, ScxSchedulerChoice::DefaultEevdf);
    assert_eq!(missing.installed_schedulers, vec![ScxSchedulerChoice::DefaultEevdf]);

    let scx_root = tmp.join("sched_ext");
    fs::create_dir_all(scx_root.join("root")).unwrap();
    fs::write(scx_root.join("state"), "disabled\n").unwrap();
    fs::write(scx_root.join("root/ops"), "lavd_1.1.5_x86_64\n").unwrap();

    let bin_dir = tmp.join("bin");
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

    let _ = fs::remove_dir_all(&tmp);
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
    let tmp = unique_tmp_dir("bidi");
    let scx_root = tmp.join("sched_ext");
    fs::create_dir_all(scx_root.join("root")).unwrap();
    fs::write(scx_root.join("state"), "enab\x07led\u{202E}\n").unwrap();
    fs::write(scx_root.join("root/ops"), "lavd\u{202E}\x07_1.0\n").unwrap();

    let status = probe_scx_runtime_in(&scx_root, &[], false);
    assert_eq!(status.state, "enabled");
    assert_eq!(status.active_ops.as_deref(), Some("lavd_1.0"));
    assert_eq!(status.active_choice, ScxSchedulerChoice::DefaultEevdf);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn wait_for_scx_transition_in_detects_attach_and_detach() {
    let tmp = unique_tmp_dir("wait");
    let scx_root = tmp.join("sched_ext");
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

    let _ = fs::remove_dir_all(&tmp);
}
