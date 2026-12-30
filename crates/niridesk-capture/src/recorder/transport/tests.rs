//! Mock children exercise the actual encoder pipe and shutdown paths. No
//! display, system sound service, hardware encoder or recording is needed.
use super::*;

fn child(body: &str) -> Encoder {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", body])
        .env_clear()
        .env("PATH", SANITIZED_PATH)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    Encoder::launch(&mut command).unwrap()
}

#[test]
fn stopped_boundary_is_clean_but_partial_backpressure_is_bounded() {
    let stopping = AtomicBool::new(true);
    let mut ready = child("cat >/dev/null");
    assert!(!ready.send(&[1; 8000], &stopping).unwrap());
    ready.finish().unwrap();
    let mut blocked = child("exec sleep 8");
    stopping.store(false, Ordering::Relaxed);
    let frame = vec![2; 4 * 1024 * 1024];
    // Wait for an actual prefix rather than guessing how long the sending
    // thread needs to run on a busy machine. The child never reads stdin.
    let watched = blocked.input.as_fd().try_clone_to_owned().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let deadline = Instant::now() + FRAME_TIMEOUT;
            while rustix::io::ioctl_fionread(&watched).unwrap() == 0 {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(10));
            }
            stopping.store(true, Ordering::Relaxed);
        });
        let result = blocked.send(&frame, &stopping);
        assert!(
            matches!(result, Err(CaptureError::CommandFailed(text)) if text.contains("timed out"))
        );
    });
}

#[test]
fn noisy_encoder_and_inherited_stderr_cannot_deadlock_shutdown() {
    let mut noisy = child("head -c 1000000 /dev/zero >&2; cat >/dev/null; sleep 8 >&2 & exit 0");
    let sent = noisy
        .send(&vec![9; 500000], &AtomicBool::new(false))
        .unwrap();
    assert!(sent);
    assert!(noisy.errors.data.len() <= MAX_FFMPEG_STDERR_BYTES * 2);
    noisy.finish().unwrap();
}

#[test]
fn a_nonzero_exit_after_the_final_frame_is_not_success() {
    let mut fail = child("cat >/dev/null; printf 'failure\\n' >&2; exit 18");
    assert!(fail.send(b"frame", &AtomicBool::new(false)).unwrap());
    let error = fail.finish().unwrap_err().to_string();
    assert!(error.contains("failure") && !error.contains('\n'));
}
