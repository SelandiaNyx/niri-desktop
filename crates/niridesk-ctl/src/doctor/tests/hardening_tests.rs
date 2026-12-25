//! Regression tests for Wave 13 (I92) doctor bundle destination, allowlist, path, and env guards.

use super::*;
#[test]
fn write_doctor_bundle_rejects_invalid_and_non_regular_destinations() {
    use std::ffi::{CString, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    let dir = temp_dir("bundle-dest-guards");
    let ctx = sample_ctx();
    let report = sample_report();

    // Empty path, NUL byte, trailing slash, and non-file-name paths.
    let nul_path = PathBuf::from(OsStr::from_bytes(b"bad\0name.tar.gz"));
    let trailing_base = dir.join("trailing.tar.gz");
    let trailing_path = PathBuf::from(format!("{}/", trailing_base.display()));
    for (bad, label) in [
        (Path::new(""), "empty"),
        (nul_path.as_path(), "NUL byte"),
        (trailing_path.as_path(), "trailing slash"),
        (Path::new("/"), "root"),
        (Path::new("."), "dot"),
        (Path::new(".."), "dotdot"),
    ] {
        let err = match write_doctor_bundle(bad, &report, &ctx) {
            Ok(_) => panic!("expected bundle destination ({label}) to be rejected"),
            Err(e) => e,
        };
        let msg = err.to_string();
        assert!(
            msg.contains("trailing slash") || msg.contains("valid file name"),
            "unexpected error for {label}: {msg}"
        );
    }
    assert!(!trailing_base.exists());

    // Existing directory destination.
    let existing_dir = dir.join("dir.tar.gz");
    fs::create_dir_all(&existing_dir).unwrap();
    let dir_err = write_doctor_bundle(&existing_dir, &report, &ctx)
        .expect_err("directory destination must be refused");
    assert!(
        dir_err.to_string().contains("existing directory"),
        "unexpected directory error: {dir_err}"
    );

    // Existing symlink destination.
    let real_file = dir.join("real.tar.gz");
    fs::write(&real_file, b"placeholder").unwrap();
    let link_path = dir.join("symlink.tar.gz");
    symlink(&real_file, &link_path).unwrap();
    let link_err = write_doctor_bundle(&link_path, &report, &ctx)
        .expect_err("symlink destination must be refused");
    assert!(
        link_err.to_string().contains("symlink"),
        "unexpected symlink error: {link_err}"
    );

    // Existing FIFO (non-regular special file) must be refused without blocking.
    let fifo_path = dir.join("pipe.tar.gz");
    let c_fifo = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_fifo` is a valid NUL-terminated path inside our private test temp dir.
    let rc = unsafe { libc::mkfifo(c_fifo.as_ptr(), 0o600) };
    assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());
    let fifo_err = write_doctor_bundle(&fifo_path, &report, &ctx)
        .expect_err("FIFO destination must be refused");
    assert!(
        fifo_err.to_string().contains("not a regular file"),
        "unexpected FIFO error: {fifo_err}"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn synthesize_checks_enforces_status_and_state_allowlists() {
    let report = sample_report();
    let find = |checks: &[DoctorCheck], id: &str| -> (CheckSeverity, String) {
        let chk = checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("missing check '{id}'"));
        (chk.severity, chk.detail.clone())
    };

    for (raw_status, ok, expected_sev, expected_detail) in [
        ("ok", true, CheckSeverity::Ok, "ok"),
        ("ok", false, CheckSeverity::Fail, "ok"),
        ("invalid", false, CheckSeverity::Fail, "invalid"),
        ("tool_missing", false, CheckSeverity::Warn, "tool_missing"),
        ("config_missing", false, CheckSeverity::Fail, "config_missing"),
        ("error", false, CheckSeverity::Fail, "error"),
        ("", true, CheckSeverity::Fail, "error"),
        ("OK", true, CheckSeverity::Fail, "error"),
        ("ok\ninjected", true, CheckSeverity::Fail, "error"),
        ("unexpected_status", true, CheckSeverity::Fail, "error"),
    ] {
        let niri = NiriValidateResult {
            status: raw_status.into(),
            config_path: "~/.config/niri/config.kdl".into(),
            ok,
            output: String::new(),
        };
        let built = checks::synthesize_checks(
            &report.topology,
            &niri,
            &report.units,
            &report.shell,
            &report.stage,
            &report.env_audit,
            0,
        );
        let (sev, detail) = find(&built, "niri-config");
        assert_eq!(sev, expected_sev, "status={raw_status:?} ok={ok}");
        assert_eq!(detail, expected_detail, "status={raw_status:?} ok={ok}");
    }

    for (raw_state, expected_sev, expected_detail) in [
        ("active", CheckSeverity::Ok, "active"),
        ("reloading", CheckSeverity::Warn, "reloading"),
        ("inactive", CheckSeverity::Warn, "inactive"),
        ("failed", CheckSeverity::Warn, "failed"),
        ("activating", CheckSeverity::Warn, "activating"),
        ("deactivating", CheckSeverity::Warn, "deactivating"),
        ("maintenance", CheckSeverity::Warn, "maintenance"),
        ("refreshing", CheckSeverity::Warn, "refreshing"),
        ("", CheckSeverity::Warn, "unknown"),
        ("Active", CheckSeverity::Warn, "unknown"),
        ("active\ninjected", CheckSeverity::Warn, "unknown"),
        ("bogus_state", CheckSeverity::Warn, "unknown"),
    ] {
        let units = vec![DoctorUnitStatus {
            id: "niridesk-shell.service".into(),
            load_state: "loaded".into(),
            active_state: raw_state.into(),
            sub_state: "running".into(),
            result: "success".into(),
            n_restarts: 0,
            memory_current_bytes: None,
        }];
        let built = checks::synthesize_checks(
            &report.topology,
            &report.niri_validate,
            &units,
            &report.shell,
            &report.stage,
            &report.env_audit,
            0,
        );
        let (sev, detail) = find(&built, "systemd-shell");
        assert_eq!(sev, expected_sev, "active_state={raw_state:?}");
        assert_eq!(detail, expected_detail, "active_state={raw_state:?}");
    }
}

#[tokio::test]
async fn non_absolute_xdg_config_home_refused_safely() {
    use std::path::Path;
    use std::process::Command;

    // Run env-isolated assertions in a fresh child process to avoid `set_var` races and UB.
    if let Ok(case) = std::env::var("NIRIDESK_TEST_CHILD_XDG_CASE") {
        let report = run_doctor(
            Path::new("/nonexistent/niridesk-doctor-test.sock"),
            false,
            0,
            &sample_ctx(),
        )
        .await;
        assert_eq!(report.niri_validate.status, "config_missing");
        assert!(!report.niri_validate.ok);
        match case.as_str() {
            "no_home" | "rel_home" => {
                assert_eq!(report.niri_validate.config_path, "~/.config/niri/config.kdl");
                assert_eq!(
                    report.niri_validate.output,
                    "unable to resolve XDG_CONFIG_HOME or HOME"
                );
            }
            "abs_home" => {
                assert!(!report.niri_validate.config_path.contains("relative/niri-cfg"));
                assert!(
                    report
                        .niri_validate
                        .config_path
                        .ends_with(".config/niri/config.kdl"),
                    "unexpected fallback config_path: {}",
                    report.niri_validate.config_path
                );
                assert_eq!(report.niri_validate.output, "config.kdl not found");
            }
            other => panic!("unexpected child XDG case: {other}"),
        }
        return;
    }

    let exe = std::env::current_exe().expect("locate test binary");
    let fake_home = temp_dir("xdg-abs-home");
    for case in ["no_home", "rel_home", "abs_home"] {
        let mut cmd = Command::new(&exe);
        cmd.args([
            "doctor::tests::non_absolute_xdg_config_home_refused_safely",
            "--exact",
            "--nocapture",
        ])
        .env("NIRIDESK_TEST_CHILD_XDG_CASE", case)
        .env("XDG_CONFIG_HOME", "relative/niri-cfg")
        .env_remove("PATH")
        .env_remove("XDG_RUNTIME_DIR")
        .env_remove("NIRI_SOCKET")
        .env_remove("DBUS_SESSION_BUS_ADDRESS");
        match case {
            "no_home" => {
                cmd.env_remove("HOME");
            }
            "rel_home" => {
                cmd.env("HOME", "relative/home");
            }
            "abs_home" => {
                cmd.env("HOME", &fake_home);
            }
            _ => unreachable!(),
        }
        let out = cmd.output().expect("spawn isolated doctor XDG test child");
        assert!(
            out.status.success(),
            "child case '{case}' failed ({}):\nstdout:\n{}\nstderr:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let _ = fs::remove_dir_all(&fake_home);
}

#[test]
fn validate_archive_entry_path_rejects_traversal_and_unsafe_chars() {
    for bad in [
        "",
        "a\0b",
        "a\\b",
        "/abs",
        "dir/",
        "a//b",
        "a/./b",
        "a/../b",
        "..",
        ".",
    ] {
        assert!(
            archive::validate_archive_entry_path(bad).is_err(),
            "expected unsafe archive path {bad:?} to be rejected"
        );
    }
    for ok in ["summary.md", "logs/niri.txt", "configs/a-b_c.json"] {
        assert!(
            archive::validate_archive_entry_path(ok).is_ok(),
            "expected valid archive path {ok:?} to be accepted"
        );
    }
}
