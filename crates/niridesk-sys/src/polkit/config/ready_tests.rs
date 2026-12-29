//! Pipe-only protocol fixtures. A local child reports readiness, counts
//! bytes and exits. No Polkit process, real configuration or service.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn child(script: &str) -> Command {
    let mut cmd = Command::new("/usr/bin/sh");
    cmd.env_clear().args(["-c", script]);
    cmd
}

#[tokio::test]
async fn ready_check_only_runs_after_exact_readiness() {
    let count = AtomicUsize::new(0);
    for (script, dismissed) in [
        ("exit 126", true),
        ("printf 'wrong protocol or an old writer\\n'", false),
    ] {
        let err = run_checked(
            child(script),
            b"payload",
            Duration::from_secs(2),
            Some(Box::pin(async {
                count.fetch_add(1, Ordering::Relaxed);
                true
            })),
        )
        .await
        .unwrap_err();
        assert_eq!(matches!(err, PkexecError::Dismissed), dismissed);
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }
    let token = "a".repeat(64);
    let script = format!(
        "printf 'niridesk-config-v1 ready\\n'; read -r first; test \"$first\" = 'niridesk-config-v1 submit' || exit 10; test \"$(/usr/bin/wc -c)\" -eq 7 || exit 9; printf 'niridesk-config-v1 installed {token}\\n'"
    );
    let received = run_checked(
        child(&script),
        b"payload",
        Duration::from_secs(2),
        Some(Box::pin(async {
            count.fetch_add(1, Ordering::Relaxed);
            true
        })),
    )
    .await
    .unwrap();
    assert_eq!(received, token);
    assert_eq!(count.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn ready_veto_and_timeout_send_neither_prefix_nor_body() {
    let temp = crate::system_ops::create_unique_stage_dir("nd-ready").unwrap();
    let count = temp.0.join("count");
    // Capture only the byte count. The real helper also exits 2 on EOF.
    for (data, pending) in [(b"new value".as_slice(), false), (b"", false), (b"", true)] {
        let mut cmd =
            child("printf 'niridesk-config-v1 ready\\n'; /usr/bin/wc -c > \"$1\"; exit 2");
        cmd.arg("fixture").arg(&count);
        let veto = async move {
            if pending {
                std::future::pending().await
            } else {
                false
            }
        };
        let err = run_checked(cmd, data, Duration::from_secs(6), Some(Box::pin(veto)))
            .await
            .unwrap_err();
        assert!(matches!(err, PkexecError::CommandFailed { code: 4, .. }));
        assert_eq!(std::fs::read_to_string(&count).unwrap().trim(), "0");
        std::fs::remove_file(&count).unwrap();
    }
}
