//! Focused unit tests for `dbus_services::polkit_agent` hardening:
//! whitespace-first Bidi/control sanitization, raw identifier preservation, pending session caps
//! with token-safe replacement guards, helper path/symlink hygiene, and conversation bounds.
//!
//! Existing D-Bus/helper tests in sibling `dbus_services/tests.rs` remain untouched verbatim.

use std::collections::HashMap;
use std::env;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::helper::{
    drive_polkit_helper_conversation, is_trusted_helper_binary_meta, is_trusted_helper_socket_meta,
};
use super::pending::{MAX_POLKIT_PENDING_SESSIONS, PendingRegistry};
use super::sanitize::{
    MAX_POLKIT_ACTION_ID_CHARS, MAX_POLKIT_COOKIE_BYTES, MAX_POLKIT_DETAIL_KEY_CHARS,
    MAX_POLKIT_DETAIL_VALUE_CHARS, MAX_POLKIT_DETAILS_ENTRIES, MAX_POLKIT_HELPER_MESSAGES,
    MAX_POLKIT_HELPER_MSG_CHARS, MAX_POLKIT_ICON_NAME_CHARS, MAX_POLKIT_LOCALE_BYTES,
    MAX_POLKIT_MESSAGE_CHARS, MAX_POLKIT_PASSWORD_BYTES, MAX_POLKIT_SESSION_ID_BYTES,
    MAX_POLKIT_USERNAME_BYTES, build_sanitized_prompt, is_valid_cookie, is_valid_password,
    is_valid_session_id, is_valid_username, push_bounded_message, sanitize_display_text,
    sanitize_locale, sanitize_prompt_details,
};

const ALL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

/// All 18 non-control, non-ASCII Unicode whitespace code points (`char::is_whitespace()` minus
/// the 6 control-whitespace chars `\t`/`\n`/`\x0B`/`\x0C`/`\r`/`\u{0085}` and ASCII `' '`).
const ALL_18_UNICODE_WS: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

const MAX_HELPER_LINES: usize = 128;
const MAX_HELPER_LINE_BYTES: usize = 4096;
const MAX_HELPER_PROMPTS: usize = 8;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "niridesk-polkit-agent-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)
            .expect("create private temp dir");
        Self(path)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sanitize_display_fields_strips_bidi_and_preserves_raw_identifiers() {
    assert_eq!(
        sanitize_display_text("  Auth\t\nfor\r\x0B\x0C\x07\x1B\u{202E} root\u{200B}  ", 64),
        "Auth for root"
    );
    let truncated = sanitize_display_text("abcdefg", 5);
    assert_eq!(truncated, "abcd…");
    assert_eq!(truncated.chars().count(), 5);

    let mut details = HashMap::new();
    details.insert("  \t\u{202E}key\n1 ".into(), "val\t\u{2066}one\x07".into());
    details.insert("\u{202E}\x07\t".into(), "dropped-empty-key".into());
    for i in 0..(MAX_POLKIT_DETAILS_ENTRIES + 10) {
        details.insert(format!("k-{i:03}"), format!("v-{i}"));
    }

    let raw_cookie = "3-raw-cookie-token".to_string();
    let prompt = build_sanitized_prompt(
        "org.example.\t\u{202E}action\n".into(),
        "Run\n\tprivileged\x1B task\u{2067}".into(),
        "dialog-\u{200E}password\r".into(),
        details,
        raw_cookie.clone(),
        vec!["alice".into(), "root".into()],
        "alice".into(),
    );
    assert_eq!(prompt.action_id, "org.example. action");
    assert_eq!(prompt.message, "Run privileged task");
    assert_eq!(prompt.icon_name, "dialog-password");
    assert_eq!(prompt.details.len(), MAX_POLKIT_DETAILS_ENTRIES);
    assert_eq!(prompt.cookie, raw_cookie);
    assert_eq!(prompt.candidate_users, vec!["alice", "root"]);
    assert_eq!(prompt.default_user, "alice");

    assert!(is_valid_cookie("cookie-123"));
    assert!(!is_valid_cookie(""));
    assert!(!is_valid_cookie(&"c".repeat(MAX_POLKIT_COOKIE_BYTES + 1)));
    assert!(!is_valid_cookie("bad\x1Bcookie"));

    assert!(is_valid_username("alice"));
    assert!(!is_valid_username("-root"));
    assert!(!is_valid_username(&"u".repeat(MAX_POLKIT_USERNAME_BYTES + 1)));

    assert!(is_valid_password(b"correct horse"));
    assert!(!is_valid_password(&vec![b'p'; MAX_POLKIT_PASSWORD_BYTES + 1]));
    assert!(!is_valid_password(b"pw\n"));

    assert_eq!(sanitize_locale("en_US.UTF-8"), "en_US.UTF-8");
    assert_eq!(sanitize_locale("en\u{202E}US"), "zh_CN.UTF-8");
    assert!(is_valid_session_id("c2"));
    assert!(!is_valid_session_id("c2\nfoo"));
}

#[test]
fn exhaustive_bidi_controls_and_unicode_ws_in_sanitizers_and_validators() {
    // 17 Bidi / invisible format chars
    for ch in ALL_17_BIDI {
        assert_eq!(sanitize_display_text(&format!("a{ch}b"), 16), "ab", "bidi {ch:?}");
        assert_eq!(sanitize_display_text(&ch.to_string(), 16), "", "bidi-only {ch:?}");
        assert_eq!(sanitize_locale(&format!("en{ch}US")), "zh_CN.UTF-8", "locale {ch:?}");
        assert!(!is_valid_session_id(&format!("c1{ch}2")), "sid {ch:?}");
    }

    // 65 C0 + DEL + C1 control chars
    let controls: Vec<char> = ('\u{0000}'..='\u{001F}')
        .chain(std::iter::once('\u{007F}'))
        .chain('\u{0080}'..='\u{009F}')
        .collect();
    assert_eq!(controls.len(), 65);
    for ch in controls {
        let expected_display = if matches!(
            ch,
            '\t' | '\n' | '\u{000B}' | '\u{000C}' | '\r' | '\u{0085}'
        ) {
            "a b"
        } else {
            "ab"
        };
        assert_eq!(
            sanitize_display_text(&format!("a{ch}b"), 16),
            expected_display,
            "ctrl {ch:?}"
        );
        assert!(!is_valid_cookie(&format!("ck{ch}1")), "cookie ctrl {ch:?}");
        assert!(!is_valid_username(&format!("al{ch}ice")), "user ctrl {ch:?}");
        assert_eq!(sanitize_locale(&format!("en{ch}US")), "zh_CN.UTF-8", "locale ctrl {ch:?}");
        assert!(!is_valid_session_id(&format!("s{ch}1")), "sid ctrl {ch:?}");
    }

    // 18 non-control non-ASCII Unicode whitespace chars
    assert_eq!(ALL_18_UNICODE_WS.len(), 18);
    for ws in ALL_18_UNICODE_WS {
        assert!(ws.is_whitespace() && !ws.is_control(), "ws {ws:?}");
        assert_eq!(sanitize_display_text(&format!("a{ws}{ws}b"), 16), "a b", "ws {ws:?}");
        assert_eq!(sanitize_display_text(&ws.to_string(), 16), "", "ws-only {ws:?}");
        assert_eq!(sanitize_locale(&format!("en{ws}US")), "zh_CN.UTF-8", "locale ws {ws:?}");
        assert!(!is_valid_session_id(&format!("s{ws}1")), "sid ws {ws:?}");
    }
    assert_eq!(sanitize_locale("en US"), "zh_CN.UTF-8");
    assert!(!is_valid_session_id("s 1"));
    assert_eq!(sanitize_locale("  en_US.UTF-8  "), "en_US.UTF-8");
    assert_eq!(sanitize_locale("\u{00A0}\u{3000}en_US.UTF-8\u{2003}"), "en_US.UTF-8");
}

#[test]
fn identifier_and_field_length_boundaries_are_exact() {
    // Cookie: byte-length boundary
    assert!(is_valid_cookie(&"c".repeat(MAX_POLKIT_COOKIE_BYTES)));
    assert!(!is_valid_cookie(&"c".repeat(MAX_POLKIT_COOKIE_BYTES + 1)));
    // Multibyte cookie exceeding byte limit despite fewer chars
    assert!(!is_valid_cookie(&"中".repeat((MAX_POLKIT_COOKIE_BYTES / 3) + 1)));

    // Username: byte-length and option-injection boundary
    assert!(!is_valid_username(""));
    assert!(!is_valid_username("-"));
    assert!(!is_valid_username("-r"));
    assert!(is_valid_username("a-b"));
    assert!(is_valid_username(&"u".repeat(MAX_POLKIT_USERNAME_BYTES)));
    assert!(!is_valid_username(&"u".repeat(MAX_POLKIT_USERNAME_BYTES + 1)));

    // Password: byte-length and delimiter bytes
    assert!(is_valid_password(b""));
    assert!(is_valid_password(&vec![b'p'; MAX_POLKIT_PASSWORD_BYTES]));
    assert!(!is_valid_password(&vec![b'p'; MAX_POLKIT_PASSWORD_BYTES + 1]));
    assert!(!is_valid_password(b"pw\r"));
    assert!(!is_valid_password(b"pw\0"));
    assert!(is_valid_password(b"pw\twith space\x1B\x7F\xFF"));

    // Locale & session ID exact byte boundaries
    assert_eq!(
        sanitize_locale(&"L".repeat(MAX_POLKIT_LOCALE_BYTES)),
        "L".repeat(MAX_POLKIT_LOCALE_BYTES)
    );
    assert_eq!(sanitize_locale(&"L".repeat(MAX_POLKIT_LOCALE_BYTES + 1)), "zh_CN.UTF-8");
    assert_eq!(sanitize_locale(""), "zh_CN.UTF-8");
    assert_eq!(sanitize_locale("   \t\u{3000}  "), "zh_CN.UTF-8");
    assert!(is_valid_session_id(&"s".repeat(MAX_POLKIT_SESSION_ID_BYTES)));
    assert!(!is_valid_session_id(&"s".repeat(MAX_POLKIT_SESSION_ID_BYTES + 1)));
    assert!(!is_valid_session_id(""));

    // Prompt field truncation boundaries
    let prompt = build_sanitized_prompt(
        "a".repeat(MAX_POLKIT_ACTION_ID_CHARS + 5),
        "m".repeat(MAX_POLKIT_MESSAGE_CHARS + 5),
        "i".repeat(MAX_POLKIT_ICON_NAME_CHARS + 5),
        HashMap::new(),
        "raw-cookie-!@#".into(),
        vec!["-kept-raw".into()],
        "-kept-raw".into(),
    );
    assert_eq!(prompt.action_id.chars().count(), MAX_POLKIT_ACTION_ID_CHARS);
    assert!(prompt.action_id.ends_with('…'));
    assert_eq!(prompt.message.chars().count(), MAX_POLKIT_MESSAGE_CHARS);
    assert!(prompt.message.ends_with('…'));
    assert_eq!(prompt.icon_name.chars().count(), MAX_POLKIT_ICON_NAME_CHARS);
    assert!(prompt.icon_name.ends_with('…'));
    assert_eq!(prompt.cookie, "raw-cookie-!@#");
    assert_eq!(prompt.default_user, "-kept-raw");
    assert_eq!(prompt.candidate_users, vec!["-kept-raw"]);
}

#[test]
fn sanitize_prompt_details_handles_collisions_empty_keys_and_truncation() {
    let mut raw = HashMap::new();
    // Raw key "dup" sorts before "\u{202E}dup", so "first" wins via or_insert.
    raw.insert("dup".into(), "first".into());
    raw.insert("\u{202E}dup".into(), "shadow".into());
    raw.insert("\u{200B}\x07\t\u{3000}".into(), "dropped".into());
    raw.insert(
        "k".repeat(MAX_POLKIT_DETAIL_KEY_CHARS + 10),
        "v".repeat(MAX_POLKIT_DETAIL_VALUE_CHARS + 10),
    );
    let out = sanitize_prompt_details(raw);
    assert_eq!(out.len(), 2);
    assert_eq!(out.get("dup").map(String::as_str), Some("first"));
    let long_key = format!("{}…", "k".repeat(MAX_POLKIT_DETAIL_KEY_CHARS - 1));
    let long_val = out.get(&long_key).expect("truncated key present");
    assert_eq!(long_val.chars().count(), MAX_POLKIT_DETAIL_VALUE_CHARS);
    assert!(long_val.ends_with('…'));

    // Blank keys must not consume the MAX_POLKIT_DETAILS_ENTRIES budget.
    let mut budgeted = HashMap::new();
    for i in 0..8 {
        budgeted.insert(format!("\u{202E}\x07{}", "\t".repeat(i + 1)), "drop".into());
    }
    for i in 0..MAX_POLKIT_DETAILS_ENTRIES {
        budgeted.insert(format!("valid-{i:03}"), format!("v-{i}"));
    }
    let out = sanitize_prompt_details(budgeted);
    assert_eq!(out.len(), MAX_POLKIT_DETAILS_ENTRIES);

    // Deterministic ordering keeps lexicographically earliest raw keys when overflowing.
    let mut overflow = HashMap::new();
    for i in 0..(MAX_POLKIT_DETAILS_ENTRIES + 5) {
        overflow.insert(format!("key-{i:03}"), format!("{i}"));
    }
    let out = sanitize_prompt_details(overflow);
    assert_eq!(out.len(), MAX_POLKIT_DETAILS_ENTRIES);
    assert!(out.contains_key("key-000"));
    assert!(out.contains_key(&format!("key-{:03}", MAX_POLKIT_DETAILS_ENTRIES - 1)));
    assert!(!out.contains_key(&format!("key-{MAX_POLKIT_DETAILS_ENTRIES:03}")));
}

#[test]
fn push_bounded_message_skips_blanks_truncates_and_caps() {
    let mut msgs = Vec::new();
    push_bounded_message(&mut msgs, "");
    push_bounded_message(&mut msgs, "   \t\r\n\u{202E}\x07\u{3000}  ");
    assert!(msgs.is_empty());

    push_bounded_message(&mut msgs, &"x".repeat(MAX_POLKIT_HELPER_MSG_CHARS + 12));
    assert_eq!(msgs.len(), 1);
    assert_eq!(msgs[0].chars().count(), MAX_POLKIT_HELPER_MSG_CHARS);
    assert!(msgs[0].ends_with('…'));

    for i in 0..(MAX_POLKIT_HELPER_MESSAGES + 10) {
        push_bounded_message(&mut msgs, &format!("line-{i}"));
    }
    assert_eq!(msgs.len(), MAX_POLKIT_HELPER_MESSAGES);
    assert_eq!(msgs[1], "line-0");
    assert_eq!(msgs[MAX_POLKIT_HELPER_MESSAGES - 1], format!("line-{}", MAX_POLKIT_HELPER_MESSAGES - 2));
}

#[tokio::test]
async fn pending_registry_bounds_concurrency_and_guards_stale_replacement() {
    let registry = PendingRegistry::new();
    let mut guards = Vec::new();
    for i in 0..MAX_POLKIT_PENDING_SESSIONS {
        let (guard, _rx) = registry
            .insert_or_replace(format!("cookie-{i}"))
            .await
            .expect("within capacity");
        guards.push(guard);
    }
    assert_eq!(registry.len().await, MAX_POLKIT_PENDING_SESSIONS);

    // A distinct cookie beyond capacity must be rejected.
    assert!(
        registry
            .insert_or_replace("cookie-overflow".into())
            .await
            .is_err()
    );

    // Replacing an existing cookie succeeds, cancels the previous waiter, and keeps count bounded.
    let (old_guard, old_rx) = registry
        .insert_or_replace("cookie-0".into())
        .await
        .expect("replace existing cookie");
    let (new_guard, mut new_rx) = registry
        .insert_or_replace("cookie-0".into())
        .await
        .expect("replace existing cookie again");
    assert!(old_guard.token() < new_guard.token());
    assert!(old_rx.await.expect("cancelled").is_err());
    assert_eq!(registry.len().await, MAX_POLKIT_PENDING_SESSIONS);

    // Dropping the stale guard must NOT remove the newer session entry.
    drop(old_guard);
    assert_eq!(registry.len().await, MAX_POLKIT_PENDING_SESSIONS);
    assert!(new_rx.try_recv().is_err());

    registry.complete("cookie-0").await;
    assert!(new_rx.await.expect("completed").is_ok());

    registry.drain_all("shutdown").await;
    assert_eq!(registry.len().await, 0);
    drop(guards);
    drop(new_guard);
}

#[tokio::test]
async fn pending_registry_cancel_disarm_token_mismatch_and_try_drain() {
    let registry = PendingRegistry::new();

    // Nonexistent cookie operations are safe no-ops.
    registry.complete("missing").await;
    registry.cancel("missing", "noop").await;
    registry.remove_if_token("missing", 999).await;
    assert_eq!(registry.len().await, 0);

    // Mismatched token must not evict live entry.
    let (g1, rx1) = registry.insert_or_replace("c1".into()).await.expect("c1");
    registry.remove_if_token("c1", g1.token().wrapping_add(1)).await;
    assert_eq!(registry.len().await, 1);

    // Cancel delivers Cancelled error and frees slot.
    registry.cancel("c1", "user dismissed").await;
    assert_eq!(registry.len().await, 0);
    let err = rx1.await.expect("recv").expect_err("cancelled");
    assert!(err.to_string().contains("user dismissed"));
    drop(g1);

    // disarm_and_remove frees slot immediately and drop does not disturb re-inserted cookie.
    let (g2, _rx2) = registry.insert_or_replace("c2".into()).await.expect("c2");
    g2.disarm_and_remove().await;
    assert_eq!(registry.len().await, 0);

    // Dropping an armed guard frees its slot.
    let (g3, _rx3) = registry.insert_or_replace("c3".into()).await.expect("c3");
    assert_eq!(registry.len().await, 1);
    drop(g3);
    assert_eq!(registry.len().await, 0);

    // try_drain_all cancels all waiters synchronously.
    let (ga, rxa) = registry.insert_or_replace("ca".into()).await.expect("ca");
    let (gb, rxb) = registry.insert_or_replace("cb".into()).await.expect("cb");
    registry.try_drain_all("drop shutdown");
    assert_eq!(registry.len().await, 0);
    assert!(rxa.await.expect("rxa").is_err());
    assert!(rxb.await.expect("rxb").is_err());
    drop(ga);
    drop(gb);
}

#[test]
fn helper_path_hygiene_rejects_symlinks_and_writable_binaries() {
    let dir = TempDirGuard::new("hygiene");
    let sock_path = dir.0.join("agent-helper.socket");
    let _listener = UnixListener::bind(&sock_path).expect("bind test unix socket");
    let sock_link = dir.0.join("sock-link");
    symlink(&sock_path, &sock_link).expect("symlink socket");

    let sock_meta = fs::symlink_metadata(&sock_path).expect("socket meta");
    let sock_link_meta = fs::symlink_metadata(&sock_link).expect("socket link meta");
    assert!(is_trusted_helper_socket_meta(&sock_meta, false));
    assert!(!is_trusted_helper_socket_meta(&sock_link_meta, false));

    let dir_meta = fs::symlink_metadata(&dir.0).expect("dir meta");
    assert!(!is_trusted_helper_socket_meta(&dir_meta, false));
    assert!(!is_trusted_helper_binary_meta(&dir_meta, false));

    let bin_path = dir.0.join("polkit-agent-helper-1");
    fs::write(&bin_path, b"#!/bin/sh\n").expect("write mock helper");
    fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o755)).expect("chmod 755");
    let bin_link = dir.0.join("bin-link");
    symlink(&bin_path, &bin_link).expect("symlink bin");

    let bin_meta = fs::symlink_metadata(&bin_path).expect("bin meta");
    let bin_link_meta = fs::symlink_metadata(&bin_link).expect("bin link meta");
    assert!(is_trusted_helper_binary_meta(&bin_meta, false));
    assert!(!is_trusted_helper_binary_meta(&bin_link_meta, false));
    assert!(!is_trusted_helper_socket_meta(&bin_meta, false));

    if bin_meta.uid() != 0 {
        assert!(!is_trusted_helper_binary_meta(&bin_meta, true));
        assert!(!is_trusted_helper_socket_meta(&sock_meta, true));
    }

    for good_mode in [0o750, 0o555, 0o500, 0o100, 0o111] {
        fs::set_permissions(&bin_path, fs::Permissions::from_mode(good_mode)).expect("chmod ok");
        let meta = fs::symlink_metadata(&bin_path).expect("ok meta");
        assert!(is_trusted_helper_binary_meta(&meta, false), "mode {good_mode:o}");
    }

    for bad_mode in [0o644, 0o600, 0o444, 0o000, 0o770, 0o775, 0o757, 0o777] {
        fs::set_permissions(&bin_path, fs::Permissions::from_mode(bad_mode)).expect("chmod bad");
        let meta = fs::symlink_metadata(&bin_path).expect("bad meta");
        assert!(!is_trusted_helper_binary_meta(&meta, false), "mode {bad_mode:o}");
    }
}

#[tokio::test]
async fn helper_conversation_sanitizes_and_caps_messages_and_prompts() {
    let (client_sock, server_sock) = UnixStream::pair().expect("pair");
    let server = tokio::spawn(async move {
        let (r, mut w) = server_sock.into_split();
        let mut br = BufReader::new(r);
        for i in 0..(MAX_POLKIT_HELPER_MESSAGES + 5) {
            let line = format!("PAM_TEXT_INFO msg\t\u{202E}{i}\x07\n");
            w.write_all(line.as_bytes()).await.expect("write info");
        }
        w.write_all("PAM_ERROR_MSG bad\r\t\u{2066}try\x1B\n".as_bytes())
            .await
            .expect("write err");
        w.write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
            .await
            .expect("write prompt");
        w.flush().await.expect("flush");
        let mut pw = String::new();
        br.read_line(&mut pw).await.expect("read pw");
        w.write_all(b"SUCCESS\n").await.expect("write success");
        w.flush().await.expect("flush");
    });

    let (cr, cw) = client_sock.into_split();
    let outcome = drive_polkit_helper_conversation(BufReader::new(cr), cw, b"s3cr3t")
        .await
        .expect("conversation ok");
    server.await.expect("server ok");
    assert!(outcome.authorized);
    assert_eq!(outcome.info_messages.len(), MAX_POLKIT_HELPER_MESSAGES);
    assert_eq!(outcome.info_messages[0], "msg 0");
    assert_eq!(outcome.error_messages, vec!["bad try"]);

    // Prompt flood beyond MAX_POLKIT_HELPER_PROMPTS must abort with error.
    let (client_sock2, server_sock2) = UnixStream::pair().expect("pair2");
    let server2 = tokio::spawn(async move {
        let (r, mut w) = server_sock2.into_split();
        let mut br = BufReader::new(r);
        let mut buf = String::new();
        for _ in 0..12 {
            if w.write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
                .await
                .is_err()
            {
                break;
            }
            let _ = w.flush().await;
            buf.clear();
            if br.read_line(&mut buf).await.unwrap_or(0) == 0 {
                break;
            }
        }
    });
    let (cr2, cw2) = client_sock2.into_split();
    assert!(
        drive_polkit_helper_conversation(BufReader::new(cr2), cw2, b"s3cr3t")
            .await
            .is_err()
    );
    let _ = server2.await;
}

#[tokio::test]
async fn helper_conversation_failure_eof_echo_on_and_invalid_password() {
    // Invalid password rejected before touching the stream.
    for bad_pw in [
        b"pw\n".as_slice(),
        b"pw\r".as_slice(),
        b"pw\0".as_slice(),
    ] {
        let (c, _s) = UnixStream::pair().expect("pair");
        let (cr, cw) = c.into_split();
        assert!(drive_polkit_helper_conversation(BufReader::new(cr), cw, bad_pw).await.is_err());
    }

    // FAILURE, PAM_PROMPT_ECHO_ON, ignored noise, blank PAM_TEXT_INFO, trailing line ignored.
    let (c, s) = UnixStream::pair().expect("pair failure");
    let server = tokio::spawn(async move {
        let (r, mut w) = s.into_split();
        let mut br = BufReader::new(r);
        w.write_all(b"NOISE_LINE ignored\n").await.expect("noise");
        w.write_all("PAM_TEXT_INFO \u{202E}\x07\t\n".as_bytes())
            .await
            .expect("blank info");
        w.write_all(b"PAM_PROMPT_ECHO_ON Token: \n").await.expect("echo on");
        w.flush().await.expect("flush");
        let mut pw = String::new();
        br.read_line(&mut pw).await.expect("read pw");
        assert_eq!(pw, "s3cr3t\n");
        w.write_all(b"PAM_ERROR_MSG denied\nFAILURE\nPAM_TEXT_INFO after\n")
            .await
            .expect("failure");
        w.flush().await.expect("flush");
    });
    let (cr, cw) = c.into_split();
    let out = drive_polkit_helper_conversation(BufReader::new(cr), cw, b"s3cr3t")
        .await
        .expect("failure outcome");
    server.await.expect("server");
    assert!(!out.authorized);
    assert!(out.info_messages.is_empty());
    assert_eq!(out.error_messages, vec!["denied"]);

    // Premature EOF returns authorized = false without error.
    let (c, s) = UnixStream::pair().expect("pair eof");
    drop(s);
    let (cr, cw) = c.into_split();
    let out = drive_polkit_helper_conversation(BufReader::new(cr), cw, b"s3cr3t")
        .await
        .expect("eof outcome");
    assert!(!out.authorized);
}

#[tokio::test]
async fn helper_conversation_exact_line_byte_and_prompt_bounds() {
    // Exact MAX_HELPER_PROMPTS succeeds with SUCCESS.
    let (c, s) = UnixStream::pair().expect("pair prompts");
    let server = tokio::spawn(async move {
        let (r, mut w) = s.into_split();
        let mut br = BufReader::new(r);
        let mut buf = String::new();
        for _ in 0..MAX_HELPER_PROMPTS {
            w.write_all(b"PAM_PROMPT_ECHO_OFF Pw: \n").await.expect("prompt");
            w.flush().await.expect("flush");
            buf.clear();
            br.read_line(&mut buf).await.expect("read");
        }
        w.write_all(b"SUCCESS\n").await.expect("success");
        w.flush().await.expect("flush");
    });
    let (cr, cw) = c.into_split();
    assert!(
        drive_polkit_helper_conversation(BufReader::new(cr), cw, b"pw")
            .await
            .expect("exact prompts")
            .authorized
    );
    server.await.expect("server");

    // Exact MAX_HELPER_LINE_BYTES succeeds; MAX_HELPER_LINE_BYTES + 1 errors.
    let prefix = "PAM_TEXT_INFO ";
    let exact_line = format!("{prefix}{}\n", "x".repeat(MAX_HELPER_LINE_BYTES - prefix.len() - 1));
    assert_eq!(exact_line.len(), MAX_HELPER_LINE_BYTES);
    let (c, s) = UnixStream::pair().expect("pair exact line");
    let server = tokio::spawn(async move {
        let (_r, mut w) = s.into_split();
        w.write_all(exact_line.as_bytes()).await.expect("exact");
        w.write_all(b"SUCCESS\n").await.expect("ok");
        w.flush().await.expect("flush");
    });
    let (cr, cw) = c.into_split();
    assert!(
        drive_polkit_helper_conversation(BufReader::new(cr), cw, b"pw")
            .await
            .expect("exact line ok")
            .authorized
    );
    server.await.expect("server");

    let too_long = format!("{}\n", "x".repeat(MAX_HELPER_LINE_BYTES));
    assert_eq!(too_long.len(), MAX_HELPER_LINE_BYTES + 1);
    let (c, s) = UnixStream::pair().expect("pair long line");
    let server = tokio::spawn(async move {
        let (_r, mut w) = s.into_split();
        let _ = w.write_all(too_long.as_bytes()).await;
    });
    let (cr, cw) = c.into_split();
    assert!(drive_polkit_helper_conversation(BufReader::new(cr), cw, b"pw").await.is_err());
    let _ = server.await;

    // Exact MAX_HELPER_LINES succeeds on line 128; 129 lines errors.
    let (c, s) = UnixStream::pair().expect("pair max lines");
    let server = tokio::spawn(async move {
        let (_r, mut w) = s.into_split();
        for _ in 0..(MAX_HELPER_LINES - 1) {
            w.write_all(b"INFO x\n").await.expect("line");
        }
        w.write_all(b"SUCCESS\n").await.expect("ok");
        w.flush().await.expect("flush");
    });
    let (cr, cw) = c.into_split();
    assert!(
        drive_polkit_helper_conversation(BufReader::new(cr), cw, b"pw")
            .await
            .expect("128 lines ok")
            .authorized
    );
    server.await.expect("server");

    let (c, s) = UnixStream::pair().expect("pair overflow lines");
    let server = tokio::spawn(async move {
        let (_r, mut w) = s.into_split();
        for _ in 0..=MAX_HELPER_LINES {
            if w.write_all(b"INFO x\n").await.is_err() {
                break;
            }
        }
    });
    let (cr, cw) = c.into_split();
    assert!(drive_polkit_helper_conversation(BufReader::new(cr), cw, b"pw").await.is_err());
    let _ = server.await;
}
