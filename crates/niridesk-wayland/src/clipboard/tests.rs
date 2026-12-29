//! Unit tests for `niridesk_wayland::clipboard` secret filtering, MIME negotiation, pipes, and caps.
//!
//! - **What this file owns**: Verbatim unit tests migrated from the former `clipboard.rs`.
//! - **Explicitly does NOT touch**: Pure logic & local anonymous pipes; requires no Wayland display.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use wayland_client::backend::ObjectId;

use super::publication::{consume_own_echo_token, should_skip_selection_common};
use super::engine::{
    ClipboardWaylandState, handle_device_finished, push_pending_receive,
    register_data_offer,
};
use super::pipe_io::{
    BoundedReadOutcome, create_nonblocking_pipe, read_nonblocking_pipe_bounded,
    write_nonblocking_pipe_all,
};
use super::protocol_mime::{
    CONCEALED_HINT_MIME, ClipboardContentKind, MAX_MIME_TYPE_BYTES, MAX_PENDING_RECEIVES,
    PASSWORD_MANAGER_HINT_MIME, expand_published_mimes, is_safe_mime_type, is_secret_selection,
    next_echo_token, normalize_mime_for_match, record_offer_mime, select_preferred_mime,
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
    let tok = next_echo_token().unwrap();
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

const CANONICAL_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}',
    '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}',
    '\u{2068}', '\u{2069}', '\u{FEFF}',
];

#[test]
fn canonical_17_bidi_and_control_chars_rejected_at_all_mime_positions() {
    // All 17 canonical Bidi/zero-width chars rejected at start, middle, and end.
    for ch in CANONICAL_BIDI_CHARS {
        assert!(!is_safe_mime_type(&format!("{ch}text/plain")));
        assert!(!is_safe_mime_type(&format!("text/{ch}plain")));
        assert!(!is_safe_mime_type(&format!("text/plain{ch}")));
    }

    // All C0 (0x00..=0x1F), DEL (0x7F), and C1 (0x80..=0x9F) control chars rejected.
    for code in (0x00_u32..=0x1F).chain(std::iter::once(0x7F)).chain(0x80..=0x9F) {
        let ch = char::from_u32(code).unwrap();
        assert!(
            !is_safe_mime_type(&format!("text/plain{ch}")),
            "control char U+{code:04X} must be rejected"
        );
    }

    // Exact byte-length boundary (including multi-byte UTF-8).
    assert!(is_safe_mime_type(&"a".repeat(MAX_MIME_TYPE_BYTES)));
    assert!(!is_safe_mime_type(&"a".repeat(MAX_MIME_TYPE_BYTES + 1)));
    let exact_utf8 = format!("{}é", "a".repeat(MAX_MIME_TYPE_BYTES - 2));
    assert_eq!(exact_utf8.len(), MAX_MIME_TYPE_BYTES);
    assert!(is_safe_mime_type(&exact_utf8));
    let over_utf8 = format!("{}é", "a".repeat(MAX_MIME_TYPE_BYTES - 1));
    assert_eq!(over_utf8.len(), MAX_MIME_TYPE_BYTES + 1);
    assert!(!is_safe_mime_type(&over_utf8));

    // Valid complex MIME labels remain accepted.
    for ok in [
        "image/svg+xml",
        "text/plain; charset=utf-8; format=flowed",
        "application/vnd.oasis.opendocument.text",
    ] {
        assert!(is_safe_mime_type(ok), "valid MIME {ok:?} must be accepted");
    }
}

#[test]
fn secret_selection_handles_concealed_bidi_case_invalid_utf8_and_hint_payloads() {
    // Empty MIME list is never secret even if caller passes a secret hint payload.
    assert!(!is_secret_selection(&[], None));
    assert!(!is_secret_selection(&[], Some(b"secret")));

    // `CONCEALED_HINT_MIME` is always confidential regardless of hint payload.
    for payload in [None, Some(&b"public"[..]), Some(&b"0"[..]), Some(&b"false"[..])] {
        assert!(is_secret_selection(
            &[CONCEALED_HINT_MIME.to_string()],
            payload
        ));
    }

    // Every canonical Bidi char, whitespace, and control char interleaved in both secret hints
    // still triggers secret detection regardless of casing.
    for ch in CANONICAL_BIDI_CHARS {
        let kde = format!("  X-KDE-{ch}PASSWORDMANAGERHINT\r\n\0");
        let concealed = format!("\t{ch}X-NsPasteboard-Concealed-Type{ch}\n");
        assert!(
            is_secret_selection(&[kde], None),
            "KDE hint with U+{:04X} must be secret",
            ch as u32
        );
        assert!(
            is_secret_selection(&[concealed], Some(b"public")),
            "concealed hint with U+{:04X} must be secret",
            ch as u32
        );
    }

    // KDE hint payload semantics: secret-like or invalid UTF-8 fail closed.
    let kde = [PASSWORD_MANAGER_HINT_MIME.to_string()];
    for secret_bytes in [
        &b""[..],
        &b"  \r\n\t\0 "[..],
        &b"secret"[..],
        &b"  SeCrEt\0\n"[..],
        &b"1"[..],
        &b" 1\0"[..],
        &b"true"[..],
        &b"TRUE\r\n"[..],
        &[0xFF_u8, 0xFE][..],
    ] {
        assert!(
            is_secret_selection(&kde, Some(secret_bytes)),
            "hint payload {secret_bytes:?} must fail closed as secret"
        );
    }
    for public_bytes in [&b"public"[..], &b"0"[..], &b"false"[..], &b"normal"[..]] {
        assert!(
            !is_secret_selection(&kde, Some(public_bytes)),
            "hint payload {public_bytes:?} must be treated as non-secret"
        );
    }

    // Exact match after stripping rejects prefix/suffix spoofs.
    assert!(!is_secret_selection(
        &[format!("{PASSWORD_MANAGER_HINT_MIME}-extra")],
        None
    ));
    assert!(!is_secret_selection(
        &[format!("not-{CONCEALED_HINT_MIME}")],
        None
    ));
}

#[test]
#[allow(clippy::mutable_key_type)] // Wayland `ObjectId` hashes by immutable wire ID.
fn record_offer_mime_drops_unsafe_dedupes_secrets_and_survives_concealed_cap() {
    let mut offer_mimes: HashMap<ObjectId, Vec<String>> = HashMap::new();
    let id = ObjectId::null();
    register_data_offer(&mut offer_mimes, id.clone());

    // Unsafe non-secret MIMEs are dropped.
    record_offer_mime(&mut offer_mimes, id.clone(), String::new());
    record_offer_mime(&mut offer_mimes, id.clone(), "a".repeat(MAX_MIME_TYPE_BYTES + 1));
    record_offer_mime(&mut offer_mimes, id.clone(), "text/plain\r\nX".to_string());
    for ch in CANONICAL_BIDI_CHARS {
        record_offer_mime(&mut offer_mimes, id.clone(), format!("text/plain{ch}"));
    }
    assert!(offer_mimes.get(&id).unwrap().is_empty());

    // Secret hints are canonicalized and deduplicated across casing/Bidi variants.
    record_offer_mime(
        &mut offer_mimes,
        id.clone(),
        " X-KDE-PASSWORDMANAGERHINT\u{202E} ".to_string(),
    );
    record_offer_mime(
        &mut offer_mimes,
        id.clone(),
        format!("\u{200B}{PASSWORD_MANAGER_HINT_MIME}\0"),
    );
    let stored = offer_mimes.get(&id).unwrap();
    assert_eq!(stored, &vec![PASSWORD_MANAGER_HINT_MIME.to_string()]);

    // Re-registering an existing ObjectId must preserve already-recorded MIMEs.
    register_data_offer(&mut offer_mimes, id.clone());
    assert_eq!(offer_mimes.get(&id).unwrap().len(), 1);

    // Concealed hint survives junk padding beyond the 128-MIME cap.
    let mut capped: HashMap<ObjectId, Vec<String>> = HashMap::new();
    for i in 0..150 {
        record_offer_mime(&mut capped, id.clone(), format!("application/x-pad-{i}"));
    }
    record_offer_mime(
        &mut capped,
        id.clone(),
        format!(" {CONCEALED_HINT_MIME}\u{FEFF}\n"),
    );
    let cap_list = capped.get(&id).unwrap();
    assert_eq!(cap_list.len(), 128);
    assert!(is_secret_selection(cap_list, Some(b"public")));
    // Adding KDE hint afterward preserves cap 128 and keeps secret detection true.
    record_offer_mime(&mut capped, id.clone(), PASSWORD_MANAGER_HINT_MIME.to_string());
    let cap_list = capped.get(&id).unwrap();
    assert_eq!(cap_list.len(), 128);
    assert!(is_secret_selection(cap_list, None));
}

#[test]
fn mime_normalization_priority_order_and_expansion_edge_cases() {
    assert_eq!(
        normalize_mime_for_match("text/plain; charset=UTF-8; "),
        "text/plain;charset=utf-8"
    );
    assert_eq!(
        normalize_mime_for_match("  TEXT/PLAIN  ;  ; charset=UTF-8  "),
        "text/plain;charset=utf-8"
    );
    assert_eq!(normalize_mime_for_match("TEXT/PLAIN"), "text/plain");
    assert_eq!(normalize_mime_for_match("UTF8_STRING"), "UTF8_STRING");
    assert_eq!(normalize_mime_for_match("utf8_string"), "utf8_string");

    // Full image priority (case-insensitive) beats all text MIMEs.
    assert_eq!(
        select_preferred_mime(&[
            "text/plain;charset=utf-8".to_string(),
            "image/jpeg".to_string(),
            "IMAGE/WEBP".to_string(),
        ]),
        Some((ClipboardContentKind::Image, "IMAGE/WEBP".to_string()))
    );
    assert_eq!(
        select_preferred_mime(&["image/JPEG".to_string(), "text/plain".to_string()]),
        Some((ClipboardContentKind::Image, "image/JPEG".to_string()))
    );

    // Full text priority fallback order.
    assert_eq!(
        select_preferred_mime(&["TEXT".to_string(), "STRING".to_string(), "text/plain".to_string()]),
        Some((ClipboardContentKind::Text, "text/plain".to_string()))
    );
    assert_eq!(
        select_preferred_mime(&["TEXT".to_string(), "STRING".to_string()]),
        Some((ClipboardContentKind::Text, "STRING".to_string()))
    );
    assert_eq!(
        select_preferred_mime(&["TEXT".to_string()]),
        Some((ClipboardContentKind::Text, "TEXT".to_string()))
    );

    // Unsupported, extra-parameter, wrong-case bare token, and empty slices return None.
    assert_eq!(select_preferred_mime(&[]), None);
    assert_eq!(
        select_preferred_mime(&[
            "text/plain;charset=utf-8;extra=1".to_string(),
            "utf8_string".to_string(),
            "text/html".to_string(),
            "image/gif".to_string(),
            "text/plainx".to_string(),
        ]),
        None
    );

    let full_text = vec![
        "text/plain;charset=utf-8".to_string(),
        "UTF8_STRING".to_string(),
        "text/plain".to_string(),
        "STRING".to_string(),
        "TEXT".to_string(),
    ];
    for primary in [
        "text/plain",
        "TEXT/PLAIN",
        "  text/plain; charset=UTF-8  ",
        "text/plain;format=flowed",
        "UTF8_STRING",
        "STRING",
        "TEXT",
    ] {
        assert_eq!(expand_published_mimes(primary), full_text, "expand({primary:?})");
    }
    for empty in ["", "   "] {
        assert_eq!(
            expand_published_mimes(empty),
            vec!["text/plain;charset=utf-8".to_string(), "UTF8_STRING".to_string()]
        );
    }
    for single in ["image/png", "  image/webp  ", "text/html", "utf8_string"] {
        assert_eq!(expand_published_mimes(single), vec![single.trim().to_string()]);
    }
}

#[test]
fn echo_token_suppression_out_of_order_and_expired_receive_pruning() {
    let tok1 = next_echo_token().unwrap();
    let tok2 = next_echo_token().unwrap();
    let prefix = "x-niridesk-self-";
    assert!(tok1.starts_with(prefix));
    assert!(tok2.starts_with(prefix));
    assert_ne!(tok1, tok2);
    assert!(is_safe_mime_type(&tok1));

    // Empty queue and near-match variants never suppress.
    let mut empty = VecDeque::new();
    assert!(!consume_own_echo_token(std::slice::from_ref(&tok1), &mut empty));

    let mut tokens = VecDeque::from([tok1.clone(), tok2.clone()]);
    let near = [
        format!("{tok2}-extra"),
        tok2.to_ascii_uppercase(),
        format!("prefix-{tok2}"),
    ];
    assert!(!consume_own_echo_token(&near, &mut tokens));
    assert_eq!(tokens.len(), 2);

    // Out-of-order match consumes only the matching token.
    assert!(consume_own_echo_token(std::slice::from_ref(&tok2), &mut tokens));
    assert_eq!(tokens, VecDeque::from([tok1.clone()]));

    // `should_skip_selection_common` respects suppress flag and clears stale tokens when inactive.
    let mut state = ClipboardWaylandState::new();
    state.pending_own_echo_tokens.push_back(tok1.clone());
    state.suppress_self_selection_reads = false;
    assert!(!should_skip_selection_common(&mut state, std::slice::from_ref(&tok1)));
    // Because `active_source` is `None`, stale token is cleared on non-suppressed selection.
    assert!(state.pending_own_echo_tokens.is_empty());

    state.suppress_self_selection_reads = true;
    state.pending_own_echo_tokens.push_back(tok2.clone());
    assert!(should_skip_selection_common(&mut state, std::slice::from_ref(&tok2)));
    assert!(!should_skip_selection_common(&mut state, std::slice::from_ref(&tok2)));

    // Expired pending receives are pruned before evicting live entries at cap.
    let mut q_state = ClipboardWaylandState::new();
    let (r_exp, _w_exp) = create_nonblocking_pipe().unwrap();
    push_pending_receive(&mut q_state, ClipboardContentKind::Text, "text/expired".into(), r_exp);
    q_state.pending_receives[0].deadline = Instant::now() - Duration::from_secs(1);
    let (r_live, _w_live) = create_nonblocking_pipe().unwrap();
    push_pending_receive(&mut q_state, ClipboardContentKind::Text, "text/live".into(), r_live);
    assert_eq!(q_state.pending_receives.len(), 1);
    assert_eq!(q_state.pending_receives[0].mime_type, "text/live");
}

#[test]
fn pipe_io_exact_cap_multichunk_empty_write_and_stalled_read_timeout() {
    // Exact byte cap boundary: len == cap succeeds, len == cap + 1 returns Oversize.
    let exact = vec![0x5A_u8; 256];
    let (r_eq, w_eq) = create_nonblocking_pipe().unwrap();
    write_nonblocking_pipe_all(w_eq, &exact, Duration::from_secs(1)).unwrap();
    assert_eq!(
        read_nonblocking_pipe_bounded(r_eq, 256, Duration::from_secs(1)).unwrap(),
        BoundedReadOutcome::Complete(exact)
    );
    let (r_over, w_over) = create_nonblocking_pipe().unwrap();
    write_nonblocking_pipe_all(w_over, &[0x5A_u8; 257], Duration::from_secs(1)).unwrap();
    assert_eq!(
        read_nonblocking_pipe_bounded(r_over, 256, Duration::from_secs(1)).unwrap(),
        BoundedReadOutcome::Oversize
    );

    // Multi-chunk transfer exceeding both 32 KiB scratch buffer and default 64 KiB pipe buffer.
    let big: Vec<u8> = (0..(96 * 1024)).map(|i| (i % 251) as u8).collect();
    let big_tx = big.clone();
    let (r_big, w_big) = create_nonblocking_pipe().unwrap();
    let writer = thread::spawn(move || {
        write_nonblocking_pipe_all(w_big, &big_tx, Duration::from_secs(2)).unwrap();
    });
    let outcome = read_nonblocking_pipe_bounded(r_big, big.len(), Duration::from_secs(2)).unwrap();
    writer.join().unwrap();
    assert_eq!(outcome, BoundedReadOutcome::Complete(big));

    // Empty write succeeds cleanly on both open and closed read ends.
    let (_r_open, w_open) = create_nonblocking_pipe().unwrap();
    write_nonblocking_pipe_all(w_open, &[], Duration::from_millis(200)).unwrap();
    let (r_closed, w_closed) = create_nonblocking_pipe().unwrap();
    drop(r_closed);
    write_nonblocking_pipe_all(w_closed, &[], Duration::from_millis(200)).unwrap();

    // Stalled open writer triggers TimedOut.
    let (r_stall, _w_stall) = create_nonblocking_pipe().unwrap();
    let err = read_nonblocking_pipe_bounded(r_stall, 64, Duration::from_millis(40)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
}
