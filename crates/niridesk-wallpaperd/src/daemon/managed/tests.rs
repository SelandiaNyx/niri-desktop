//! Synthetic handoff checks. No display, network or user media is opened.
//! The decoder case passes an anonymous in-memory file to the real libmpv.

use super::playback::Receipt;
use super::reservation::exact_names;
use super::*;
use crate::mpv_player::{MpvEvent, MpvInitConfig, MpvPlayer};

#[test]
fn physical_names_must_match_once_in_canonical_order() {
    let targets = vec!["first".into(), "second".into()];
    assert!(exact_names(vec!["second", "first"], &targets, None));
    assert!(!exact_names(
        vec!["first", "second"],
        &targets,
        Some("first")
    ));
    assert!(!exact_names(vec!["first"], &targets, None));
    assert!(!exact_names(
        vec!["first", "first"],
        &["first".into(), "first".into()],
        None
    ));
    assert!(!exact_names(vec![""], &["".into()], None));
    assert!(!exact_names(vec![], &[], None));
}

fn loaded(path: &str) -> MpvEvent {
    MpvEvent::FileLoaded {
        path: Some(path.into()),
    }
}

#[test]
fn acceptance_dimensions_and_old_content_never_supply_the_callback() {
    let mut receipt = Receipt::default();
    receipt.observe(loaded("current"), "current").unwrap();
    receipt
        .observe(
            MpvEvent::VideoReconfig {
                width: Some(640),
                height: Some(320),
            },
            "current",
        )
        .unwrap();
    receipt.swapped(1.0);
    receipt.frame_done();
    assert!(!receipt.displayed());
    receipt.note_decode();
    receipt.frame_done();
    assert!(!receipt.displayed());
    receipt.swapped(0.0);
    receipt.frame_done();
    assert!(!receipt.displayed());
    receipt.swapped(0.125);
    assert!(!receipt.displayed());
    receipt.frame_done();
    assert!(receipt.displayed());
    let mut later = Receipt::default();
    later.frame_done();
    assert!(!later.displayed());
}

#[test]
fn wrong_load_eof_shutdown_and_errors_reject_even_after_a_frame() {
    assert!(
        Receipt::default()
            .observe(loaded("old"), "current")
            .is_err()
    );
    for event in [
        MpvEvent::FileLoaded { path: None },
        loaded("current"),
        MpvEvent::EndFileEof { path: None },
        MpvEvent::EndFileError {
            path: Some("current".into()),
            error: "invalid".into(),
        },
        MpvEvent::Shutdown,
    ] {
        let mut receipt = Receipt::default();
        receipt.observe(loaded("current"), "current").unwrap();
        receipt.note_decode();
        receipt.swapped(1.0);
        receipt.frame_done();
        assert!(receipt.observe(event, "current").is_err());
    }
}

#[tokio::test]
async fn owner_and_revision_are_both_required_and_stale_retire_is_denied() {
    let (stream, _peer) = tokio::net::UnixStream::pair().unwrap();
    let Ok(owner) = RendererPeer::accepted(&stream) else {
        // The managed option is unavailable on older kernels.
        return;
    };
    let mut session = Session::new(owner.clone());
    let request = ManagedRequest::Retire {
        expected: session.state,
    };
    assert!(session.permits(&ManagedRequest::Inspect, None));
    assert!(!session.permits(&request, None));
    assert!(session.permits(&request, Some(&owner)));
    session.state = session.state.advance(ManagedChange::Begin).unwrap();
    assert!(!session.permits(&request, Some(&owner)));
    assert!(!session.permits(
        &ManagedRequest::Claim {
            expected: session.state
        },
        Some(&owner)
    ));
    session.state = session.state.advance(ManagedChange::Timeout).unwrap();
    assert!(!session.permits(
        &ManagedRequest::Claim {
            expected: session.state
        },
        Some(&owner)
    ));
    assert!(session.permits(
        &ManagedRequest::Retire {
            expected: session.state
        },
        Some(&owner)
    ));
}

#[test]
fn libmpv_queues_a_readable_corrupt_file_then_reports_failure() {
    use std::io::{Seek, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    // SAFETY: A constant NUL-terminated name, with no inherited descriptors.
    let fd = unsafe { libc::memfd_create(c"synthetic-video".as_ptr(), libc::MFD_CLOEXEC) };
    assert!(fd >= 0);
    // SAFETY: memfd_create returned a new file descriptor owned by this test.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.write_all(&[0x17; 256]).unwrap();
    file.rewind().unwrap();
    let path = format!("/proc/self/fd/{}", file.as_raw_fd());
    let mut player = MpvPlayer::new(
        &MpvInitConfig {
            hwdec: "no".to_string(),
            headless_audio_null: true,
            muted: true,
            volume: 0,
            speed: 1.0,
            finite_playback: true,
        },
        None,
    )
    .unwrap();
    player.set_paused(true).unwrap();
    player.load_file(&path).expect("loadfile command is queued");
    let mut receipt = Receipt::default();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        for event in player.poll_events() {
            if matches!(&event, MpvEvent::EndFileError { .. }) {
                assert!(receipt.observe(event, &path).is_err());
                assert!(!receipt.displayed());
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("libmpv never reported the corrupt file");
}
