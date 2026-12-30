//! Synthetic Snapper metadata and one-shot closures. No package, update,
//! authorization, repository or snapshot command is executed by these tests.

use super::*;
use crate::os_convergence::snapper_coredump::upgrade_configs;
use std::cell::Cell;
use std::future::ready;
use std::os::unix::process::ExitStatusExt;

const ROOT: &str =
    r#"{"configs":[{"config":"root","subvolume":"/home"},{"config":"arch.vol","subvolume":"/"}]}"#;

fn plan(protect: bool) -> SystemUpgradePlan {
    SystemUpgradePlan {
        snapshot: protect.then(|| upgrade_configs(ROOT, None).unwrap().0),
        status: RepositoryUpdateStatus::Unchecked,
        updates: Vec::new(),
    }
}

fn result(code: i32) -> Output {
    Output {
        status: std::process::ExitStatus::from_raw(code << 8),
        stdout: b"fixture\n".to_vec(),
        stderr: Vec::new(),
    }
}

#[test]
fn resolves_the_subvolume_instead_of_guessing_from_config_name() {
    assert_eq!(plan(true).snapshot_config(), Some("arch.vol"));
    assert_eq!(plan(false).snapshot_config(), None);
    for raw in [
        r#"{"configs":[]}"#,
        r#"{"configs":[{"config":"root","subvolume":"/home"}]}"#,
        r#"{"configs":[{"config":"root"}]}"#,
        r#"{"configs":[{"config":"--bad","subvolume":"/"}]}"#,
        r#"{"configs":[{"config":"root.","subvolume":"/"}]}"#,
        r#"{"configs":[{"config":"root../home","subvolume":"/"}]}"#,
        r#"{"configs":[{"config":"root","subvolume":"/","subvolume":"/home"}]}"#,
        r#"{"configs":[{"config":"sys","subvolume":"/"},{"config":"sys","subvolume":"/home"}]}"#,
        r#"{"configs":[{"config":"sys","subvolume":"/"},{"config":"other","subvolume":"/"}]}"#,
    ] {
        assert!(upgrade_configs(raw, None).is_err());
    }
    // A valid prefix at the original byte ceiling is still not a complete
    // report. Duplicated keys and noncanonical spellings fail closed too.
    let mut report = format!("{ROOT:<65535}");
    assert!(upgrade_configs(&report, None).is_ok());
    report.push(' ');
    assert!(upgrade_configs(&report, None).is_err());
}

#[tokio::test]
async fn all_unconfirmed_snapshot_results_stop_before_the_upgrade_is_started() {
    for (receipt, expected) in [
        (Ok(0), PackageError::SnapshotUnverified),
        (Err(SnapshotIssue::Changed), PackageError::Changed),
        (
            Err(SnapshotIssue::CreateUnconfirmed),
            PackageError::SnapshotUnverified,
        ),
        (Err(SnapshotIssue::Cancelled), PackageError::Cancelled),
        (Err(SnapshotIssue::AuthFailed), PackageError::Authorization),
        (
            Err(SnapshotIssue::ListUnavailable),
            PackageError::SnapshotListUnavailable,
        ),
        (
            Err(SnapshotIssue::Missing),
            PackageError::SnapshotUnavailable,
        ),
        (
            Err(SnapshotIssue::TimedOut),
            PackageError::SnapshotUnavailable,
        ),
        (
            Err(SnapshotIssue::InvalidReport),
            PackageError::SnapshotUnavailable,
        ),
    ] {
        let calls = Cell::new(0);
        let failed = plan(true)
            .apply_with(
                |config| {
                    assert_eq!(config.name(), "arch.vol");
                    assert_eq!(config.subvolume(), "/");
                    calls.set(calls.get() + 1);
                    ready(receipt)
                },
                || {
                    calls.set(calls.get() + 100);
                    ready(Ok(result(0)))
                },
            )
            .await
            .unwrap_err();
        assert_eq!(calls.get(), 1);
        assert_eq!(
            failed,
            UpgradeFailure {
                reason: expected,
                snapshot_created: None
            }
        );
    }
}

#[tokio::test]
async fn second_authorization_and_nonzero_exits_retain_the_verified_recovery_point() {
    for (output, reason) in [
        (Ok(result(126)), PackageError::Cancelled),
        (Ok(result(127)), PackageError::Authorization),
        (Err(PkexecError::NotFound), PackageError::Unavailable),
        (
            Err(PkexecError::TimedOut {
                timeout_secs: 3,
                label: "fixture".into(),
            }),
            PackageError::TimedOut,
        ),
    ] {
        let failed = plan(true)
            .apply_with(|_| ready(Ok(82)), || ready(output))
            .await
            .unwrap_err();
        assert_eq!(failed.reason, reason);
        assert_eq!(failed.snapshot_created.as_deref(), Some("82"));
    }
    for code in [0, 1] {
        let out = plan(true)
            .apply_with(|_| ready(Ok(82)), || ready(Ok(result(code))))
            .await
            .unwrap();
        assert_eq!(out.snapshot_created.as_deref(), Some("82"));
        assert_eq!(out.success, code == 0);
    }
}

#[tokio::test]
async fn only_the_explicit_unprotected_choice_skips_snapshot_creation() {
    let calls = Cell::new(0);
    let outcome = plan(false)
        .apply_with(
            |_| {
                calls.set(calls.get() + 100);
                ready(Ok(5))
            },
            || {
                calls.set(calls.get() + 1);
                ready(Ok(result(0)))
            },
        )
        .await
        .unwrap();
    assert!(outcome.success);
    assert_eq!(outcome.snapshot_created, None);
    assert_eq!(calls.get(), 1);
}
