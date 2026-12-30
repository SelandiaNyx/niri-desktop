//! Isolated local sh fixtures only. Do not send clipboard data to Wayland.
//! A leader exiting before its descendants must never cause an unbounded wait.

use super::*;
use std::time::Instant;

fn script(body: &str) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .args(["-c", body]);
    cmd
}

#[test]
fn a_sealed_input_cannot_be_rewritten_even_through_a_descriptor_path() {
    let mut file = sealed_input(b"immutable image").unwrap();
    assert!(file.write_all(b"other").is_err());
    assert!(file.set_len(0).is_err());
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"immutable image");
}

#[test]
fn an_inherited_descriptor_cannot_block_a_successful_scanner() {
    let start = Instant::now();
    let result = scan(
        &mut script("sleep 7 >&2 & cat /proc/self/fd/0; printf warning >&2"),
        "fixture",
        Some(b"result"),
        Duration::from_secs(1),
        6,
        7,
    )
    .unwrap()
    .complete()
    .unwrap();
    assert!(result.status.success() && start.elapsed() < Duration::from_secs(2));
    assert_eq!(result.stdout, b"result");
    assert_eq!(result.stderr, b"warning");
}

#[test]
fn clipped_results_are_not_delivered_to_recognition_or_copy() {
    for body in [
        "printf ABCD",
        "printf ABCD >&2",
        "head -c 4000000 /dev/zero",
    ] {
        let result = scan(
            &mut script(body),
            "fixture",
            None,
            Duration::from_secs(2),
            3,
            3,
        )
        .unwrap();
        assert!(result.stdout.len() <= 3 && result.stderr.len() <= 3);
        assert!(result.complete().is_err());
    }
}

#[test]
fn unread_short_and_inherited_stdin_are_not_successful_handoffs() {
    for body in ["exit 0", "head -c 1 >/dev/null", "sleep 5 <&0 & exit 0"] {
        let start = Instant::now();
        let result = clipboard(&mut script(body), b"test", Duration::from_secs(1));
        assert!(result.is_err() && start.elapsed() < Duration::from_secs(2));
    }
    let success = clipboard(
        &mut script("test -d \"$TMPDIR\" && cat >/dev/null"),
        &[7; 8192],
        Duration::from_secs(2),
    )
    .unwrap();
    assert!(success.success());
    let failed = clipboard(
        &mut script("cat >/dev/null; exit 13"),
        b"test",
        Duration::from_secs(2),
    )
    .unwrap();
    assert_eq!(failed.code(), Some(13));
}
