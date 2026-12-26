//! Unit tests for `niridesk_wayland::clipboard` secret filtering, MIME negotiation, pipes, and caps.
//!
//! - **What this file owns**: Verbatim unit tests migrated from the former `clipboard.rs`.
//! - **Explicitly does NOT touch**: Pure logic & local anonymous pipes; requires no Wayland display.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use super::engine::{
    ClipboardWaylandState, consume_own_echo_token, handle_device_finished, push_pending_receive,
};
use super::pipe_io::{
    BoundedReadOutcome, create_nonblocking_pipe, read_nonblocking_pipe_bounded,
    write_nonblocking_pipe_all,
};
use super::protocol_mime::{
    ClipboardContentKind, MAX_MIME_TYPE_BYTES, MAX_PENDING_RECEIVES, PASSWORD_MANAGER_HINT_MIME,
    expand_published_mimes, is_safe_mime_type, is_secret_selection, next_echo_token,
    record_offer_mime, select_preferred_mime,
};

#[test]
fn secret_password_manager_selections_are_detected_and_ignored() {
    let secret_mimes = vec![
        "text/plain;charset=utf-8".to_string(),
        "UTF8_STRING".to_string(),
        "x-kde-passwordManagerHint".to_string(),
    ];
    assert!(is_secret_selection(&secret_mimes, None));
    assert!(is_secret_selection(&secret_mimes, Some(b"secret")));
    assert!(!is_secret_selection(&secret_mimes, Some(b"public")));

    let normal_mimes = vec![
        "text/plain;charset=utf-8".to_string(),
        "UTF8_STRING".to_string(),
    ];
    assert!(!is_secret_selection(&normal_mimes, None));
}

#[test]
fn mime_selection_prioritizes_lossless_images_and_utf8_text() {
    let img_mimes = vec![
        "text/uri-list".to_string(),
        "image/jpeg".to_string(),
        "image/png".to_string(),
    ];
    assert_eq!(
        select_preferred_mime(&img_mimes),
        Some((ClipboardContentKind::Image, "image/png".to_string()))
    );

    let txt_mimes = vec!["STRING".to_string(), "text/plain;charset=utf-8".to_string()];
    assert_eq!(
        select_preferred_mime(&txt_mimes),
        Some((
            ClipboardContentKind::Text,
            "text/plain;charset=utf-8".to_string()
        ))
    );

    // Space after semicolon & uppercase parameter tokens (common in GTK/Chromium) must match priority 0.
    let spaced_mimes = vec![
        "text/plain".to_string(),
        "text/plain; charset=UTF-8".to_string(),
    ];
    assert_eq!(
        select_preferred_mime(&spaced_mimes),
        Some((
            ClipboardContentKind::Text,
            "text/plain; charset=UTF-8".to_string()
        ))
    );
}

#[test]
fn nonblocking_pipe_transfer_enforces_exact_cap_and_roundtrips() {
    let (read_fd, write_fd) = create_nonblocking_pipe().unwrap();
    let payload = b"NiriDesk native clipboard roundtrip \xF0\x9F\x90\xBE".to_vec();
    write_nonblocking_pipe_all(write_fd, &payload, Duration::from_secs(1)).unwrap();

    let outcome = read_nonblocking_pipe_bounded(read_fd, 1024, Duration::from_secs(1)).unwrap();
    assert_eq!(outcome, BoundedReadOutcome::Complete(payload));

    // Verify oversize cap rejects payloads > limit without unbounded allocation.
    let (read_over, write_over) = create_nonblocking_pipe().unwrap();
    let big = vec![0xAA_u8; 4096];
    write_nonblocking_pipe_all(write_over, &big, Duration::from_secs(1)).unwrap();
    let over_outcome =
        read_nonblocking_pipe_bounded(read_over, 1024, Duration::from_secs(1)).unwrap();
    assert_eq!(over_outcome, BoundedReadOutcome::Oversize);
}

#[test]
fn write_broken_pipe_epipe_and_empty_pipe_eof_exit_cleanly() {
    // Recipient drops read end before writer writes -> EPIPE returns Ok(()) cleanly without panic.
    let (read_fd, write_fd) = create_nonblocking_pipe().unwrap();
    drop(read_fd);
    let payload = vec![0x42_u8; 4096];
    write_nonblocking_pipe_all(write_fd, &payload, Duration::from_millis(200)).unwrap();

    // Empty selection where writer closes immediately -> Complete(empty)
    let (empty_read, empty_write) = create_nonblocking_pipe().unwrap();
    drop(empty_write);
    let empty = read_nonblocking_pipe_bounded(empty_read, 1024, Duration::from_millis(200)).unwrap();
    assert_eq!(empty, BoundedReadOutcome::Complete(Vec::new()));
}

#[test]
fn self_echo_token_and_pending_receive_cap_prevent_race_and_fd_exhaustion() {
    let mut tokens = VecDeque::new();
    let tok = next_echo_token();
    tokens.push_back(tok.clone());

    // Concurrent third-party copy with identical plain-text MIMEs (no token) is NOT swallowed.
    let external = vec![
        "text/plain;charset=utf-8".to_string(),
        "text/plain".to_string(),
    ];
    assert!(!consume_own_echo_token(&external, &mut tokens));
    assert_eq!(tokens.len(), 1);

    // Our own echoed offer carrying the exact sentinel token IS suppressed and consumed once.
    let echoed = vec!["text/plain;charset=utf-8".to_string(), tok];
    assert!(consume_own_echo_token(&echoed, &mut tokens));
    assert!(tokens.is_empty());

    // Pushing beyond `MAX_PENDING_RECEIVES` strictly caps queue length (zero EMFILE risk).
    let mut state = ClipboardWaylandState::new();
    for i in 0..(MAX_PENDING_RECEIVES + 10) {
        let (r, _w) = create_nonblocking_pipe().unwrap();
        push_pending_receive(
            &mut state,
            ClipboardContentKind::Text,
            format!("text/plain;{i}"),
            r,
        );
    }
    assert_eq!(state.pending_receives.len(), MAX_PENDING_RECEIVES);
    assert_eq!(
        state.pending_receives.first().unwrap().mime_type,
        "text/plain;10"
    );

    // `Event::Finished` clears tracked state and flags daemon exit cleanly.
    handle_device_finished(&mut state);
    assert!(state.device_finished);
    assert!(state.active_device.is_none());
    assert!(state.offer_mimes.is_empty());
    assert!(state.pending_receives.is_empty());
    assert!(state.pending_own_echo_tokens.is_empty());
}

#[test]
#[allow(clippy::mutable_key_type)] // Wayland `ObjectId` hashes by immutable wire ID.
fn secret_hint_survives_mime_cap_truncation_bidi_and_nul_padding() {
    use std::collections::HashMap;
    use wayland_client::backend::ObjectId;

    assert!(is_secret_selection(
        &[format!("{PASSWORD_MANAGER_HINT_MIME}\u{202E}")],
        None
    ));
    assert!(is_secret_selection(
        &["x-nspasteboard-concealed-type\u{200B}".to_string()],
        None
    ));
    assert!(is_secret_selection(
        &[PASSWORD_MANAGER_HINT_MIME.to_string()],
        Some(b"secret\0")
    ));

    // Verify junk MIME padding cannot evict or hide a secret marker past `MAX_MIMES_PER_OFFER`.
    let mut offer_mimes: HashMap<ObjectId, Vec<String>> = HashMap::new();
    let id = ObjectId::null();
    for i in 0..150 {
        record_offer_mime(&mut offer_mimes, id.clone(), format!("application/x-junk-{i}"));
    }
    record_offer_mime(
        &mut offer_mimes,
        id.clone(),
        format!(" {PASSWORD_MANAGER_HINT_MIME}\r\n\u{2066}"),
    );
    let stored = offer_mimes.get(&id).unwrap();
    assert_eq!(stored.len(), 128);
    assert!(is_secret_selection(stored, None));
}

#[test]
fn mime_validation_rejects_control_bidi_and_oversize_and_fixes_text_prefix() {
    assert!(!is_safe_mime_type(""));
    assert!(!is_safe_mime_type(&"a".repeat(MAX_MIME_TYPE_BYTES + 1)));
    assert!(!is_safe_mime_type("text/plain\r\nFAKE"));
    assert!(!is_safe_mime_type("text/plain\0"));
    for ch in [
        '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
        '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
        '\u{2068}', '\u{2069}', '\u{FEFF}',
    ] {
        assert!(!is_safe_mime_type(&format!("text/plain{ch}")));
    }
    assert!(is_safe_mime_type("text/plain; charset=utf-8"));
    assert_eq!(
        expand_published_mimes("text/plainx"),
        vec!["text/plainx".to_string()]
    );
    assert!(expand_published_mimes("text/plain; charset=utf-8").contains(&"UTF8_STRING".to_string()));
}

#[test]
fn pipe_helpers_reject_timeout_overflow_and_zero_cap_cleanly() {
    let (r, _w) = create_nonblocking_pipe().unwrap();
    let err = read_nonblocking_pipe_bounded(r, 64, Duration::MAX).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    let (_r2, w2) = create_nonblocking_pipe().unwrap();
    let err2 = write_nonblocking_pipe_all(w2, b"x", Duration::MAX).unwrap_err();
    assert_eq!(err2.kind(), io::ErrorKind::InvalidInput);

    let (r_empty, w_empty) = create_nonblocking_pipe().unwrap();
    drop(w_empty);
    assert_eq!(
        read_nonblocking_pipe_bounded(r_empty, 0, Duration::from_millis(200)).unwrap(),
        BoundedReadOutcome::Complete(Vec::new())
    );

    let (r_one, w_one) = create_nonblocking_pipe().unwrap();
    write_nonblocking_pipe_all(w_one, b"A", Duration::from_millis(200)).unwrap();
    assert_eq!(
        read_nonblocking_pipe_bounded(r_one, 0, Duration::from_millis(200)).unwrap(),
        BoundedReadOutcome::Oversize
    );
}
