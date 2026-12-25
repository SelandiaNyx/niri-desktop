//! Focused unit tests for `dbus_services::polkit_agent` hardening:
//! whitespace-first Bidi/control sanitization, raw identifier preservation, pending session caps
//! with token-safe replacement guards, helper path/symlink hygiene, and conversation bounds.
//!
//! Existing D-Bus/helper tests in sibling `dbus_services/tests.rs` remain untouched verbatim.

use std::collections::HashMap;
use std::env;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use super::helper::{
    drive_polkit_helper_conversation, is_trusted_helper_binary_meta, is_trusted_helper_socket_meta,
};
use super::pending::{MAX_POLKIT_PENDING_SESSIONS, PendingRegistry};
use super::sanitize::{
    MAX_POLKIT_COOKIE_BYTES, MAX_POLKIT_DETAILS_ENTRIES, MAX_POLKIT_HELPER_MESSAGES,
    MAX_POLKIT_PASSWORD_BYTES, MAX_POLKIT_USERNAME_BYTES, build_sanitized_prompt, is_valid_cookie,
    is_valid_password, is_valid_session_id, is_valid_username, sanitize_display_text,
    sanitize_locale,
};

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = env::temp_dir().join(format!(
            "niridesk-polkit-agent-{tag}-{}-{nanos}",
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

    fs::set_permissions(&bin_path, fs::Permissions::from_mode(0o644)).expect("chmod 644");
    let non_exec_meta = fs::symlink_metadata(&bin_path).expect("non-exec meta");
    assert!(!is_trusted_helper_binary_meta(&non_exec_meta, false));

    for bad_mode in [0o775, 0o777] {
        fs::set_permissions(&bin_path, fs::Permissions::from_mode(bad_mode))
            .expect("chmod writable");
        let writable_meta = fs::symlink_metadata(&bin_path).expect("writable meta");
        assert!(!is_trusted_helper_binary_meta(&writable_meta, false));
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
