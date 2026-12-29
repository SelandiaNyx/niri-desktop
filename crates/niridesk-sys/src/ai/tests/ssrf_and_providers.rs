//! Unit Tests for `ai` SSRF endpoint validation, redirect guards, provider config loading,
//! secret redaction, and canonical Bidi sanitization:
//!
//! - **What this file owns**: Endpoint/redirect SSRF defense and metadata sanitization tests.
//! - **Explicitly does NOT touch**: Never makes outbound internet requests.

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::db::StateStore;

use super::super::sanitize::{sanitize_ai_error_text, sanitize_single_line_text};
use super::super::*;

#[test]
fn endpoint_ssrf_guard_and_secret_redaction_work() {
    // Local loopback HTTP allowed
    let (u1, loop1) = validate_and_classify_endpoint("http://127.0.0.1:11434/v1/").unwrap();
    assert_eq!(u1, "http://127.0.0.1:11434/v1");
    assert!(loop1);

    // Remote HTTPS allowed
    let (u2, loop2) = validate_and_classify_endpoint("https://api.deepseek.com/v1").unwrap();
    assert_eq!(u2, "https://api.deepseek.com/v1");
    assert!(!loop2);

    // Remote cleartext HTTP rejected
    assert!(validate_and_classify_endpoint("http://api.openai.com/v1").is_err());

    // Cloud metadata & link-local SSRF rejected
    assert!(validate_and_classify_endpoint("http://169.254.169.254/latest").is_err());
    assert!(validate_and_classify_endpoint("https://metadata.google.internal/v1").is_err());

    // Secret redaction
    let scrubbed = redact_ai_secrets(
        "Failed with Authorization: Bearer sk-super-secret-12345 and key=my_raw_secret",
        Some("my_raw_secret"),
    );
    assert!(!scrubbed.contains("sk-super-secret-12345"));
    assert!(!scrubbed.contains("my_raw_secret"));
    assert!(scrubbed.contains("Bearer [REDACTED]"));
}

#[test]
fn workspace_uses_local_defaults_only_for_an_absent_document() {
    let private = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let file = private.path().join("ai-workspace.json");
    let cfg = AiWorkspaceConfig::load_from(&file).unwrap();
    assert!(!file.exists());
    assert!(!cfg.profiles.is_empty());
    assert!(cfg.active_profile_entry().is_some());
}

#[test]
fn ssrf_blocks_ipv6_zone_ids_and_non_canonical_ipv4_literals() {
    assert!(validate_and_classify_endpoint("https://[fe80::1%eth0]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[::1%lo]:11434/v1").is_err());
    assert!(validate_and_classify_endpoint("https://0177.0.0.1/v1").is_err());
    assert!(validate_and_classify_endpoint("https://2852039166/v1").is_err());
    assert!(validate_and_classify_endpoint("https://0xa9fea9fe/v1").is_err());
    assert!(validate_and_classify_endpoint("https://127.1/v1").is_err());

    // Unique conversation IDs even within the same millisecond
    let store = StateStore::open_in_memory().unwrap();
    let mgr = AiSessionManager::new(&store);
    let prof = AiProfile {
        id: "test".into(),
        name: "Test".into(),
        settings: AiConnectionSettings {
            provider: "openai-compatible".into(),
            endpoint: "http://127.0.0.1:11434/v1".into(),
            model: "m".into(),
            api_key_env: String::new(),
            api_key: None,
            system_prompt: String::new(),
        },
    };
    let c1 = mgr.create_conversation(&prof, "A").unwrap();
    let c2 = mgr.create_conversation(&prof, "B").unwrap();
    assert_ne!(c1.id, c2.id);
}

#[test]
fn ssrf_hardening_blocks_mapped_compat_nat64_metadata_and_parser_differentials() {
    // IPv4-mapped IPv6 SSRF
    assert!(validate_and_classify_endpoint("https://[::ffff:169.254.169.254]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[::ffff:a9fe:a9fe]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[::ffff:0.0.0.0]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[::ffff:0.1.2.3]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[::ffff:100.100.100.200]/v1").is_err());

    // Deprecated IPv4-compatible `::/96` and NAT64 `64:ff9b::/96`
    assert!(validate_and_classify_endpoint("https://[::169.254.169.254]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[::127.0.0.1]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[64:ff9b::169.254.169.254]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[64:ff9b::127.0.0.1]/v1").is_err());

    // Cloud metadata, `0.0.0.0/8`, link-local, multicast, broadcast
    assert!(validate_and_classify_endpoint("https://0.1.2.3/v1").is_err());
    assert!(validate_and_classify_endpoint("https://100.100.100.200/latest").is_err());
    assert!(validate_and_classify_endpoint("https://[fd00:ec2::254]/latest").is_err());
    assert!(validate_and_classify_endpoint("https://[fe80::1]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[ff02::1]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[::]/v1").is_err());
    assert!(validate_and_classify_endpoint("https://metadata.google.internal./v1").is_err());

    // Backslash differential, percent-encoding, uppercase hex, Bidi in URL
    assert!(validate_and_classify_endpoint("https://169.254.169.254\\foo").is_err());
    assert!(validate_and_classify_endpoint("https://%31%36%39.254.169.254/v1").is_err());
    assert!(validate_and_classify_endpoint("https://0X7f.0.0.1/v1").is_err());
    assert!(validate_and_classify_endpoint("https://api.openai.com\u{202E}/v1").is_err());
    assert!(validate_and_classify_endpoint("https://api.openai.com\u{200B}/v1").is_err());

    // Policy: RFC1918/ULA allowed over HTTPS, blocked over cleartext HTTP
    assert!(validate_and_classify_endpoint("https://192.168.1.50:8443/v1").is_ok());
    assert!(validate_and_classify_endpoint("http://192.168.1.50:11434/v1").is_err());
    assert!(validate_and_classify_endpoint("https://[fd12:3456:789a::1]/v1").is_ok());
    assert!(validate_and_classify_endpoint("http://[fd12:3456:789a::1]/v1").is_err());
}

#[test]
fn redaction_and_canonical_bidi_sanitization_cover_metadata_and_errors() {
    // Case-insensitive, multi-space, no-space colon, and Bidi-split secret redaction
    let s1 = sanitize_ai_error_text(
        "BEARER   sk-multi-1\nX-API-KEY:xk-nospace\tX-Goog-Api-Key: AIza-gkey access_token=tok999 Bearer\u{200B} sk-bidi",
        Some("raw-configured-key"),
    );
    for leaked in ["sk-multi-1", "xk-nospace", "AIza-gkey", "tok999", "sk-bidi"] {
        assert!(!s1.contains(leaked), "secret leaked in: {s1}");
    }
    assert!(!s1.contains('\u{200B}'));
    assert!(!s1.contains('\n'));
    assert!(s1.contains("BEARER [REDACTED]"));
    assert_eq!(
        redact_ai_secrets("BEARER   sk-ms", None),
        "BEARER   [REDACTED]"
    );

    // Invalid `api_key_env` must NOT echo a pasted secret
    let cfg = AiConnectionSettings {
        provider: "openai-compatible".into(),
        endpoint: "https://api.openai.com/v1".into(),
        model: "gpt-4o-mini".into(),
        api_key_env: "sk-accidentally-pasted-secret".into(),
        api_key: None,
        system_prompt: String::new(),
    };
    let err = cfg.resolve_api_key().unwrap_err().to_string();
    assert!(!err.contains("sk-accidentally-pasted-secret"));

    // Bidi + control stripping on single-line metadata, profile names, and model validation
    assert_eq!(
        sanitize_single_line_text("  Hi\u{202E}\u{061C}\u{2066}\t\nWorld\x07\u{FEFF}  ", 64),
        "Hi World"
    );
    let custom_prof = AiProfile {
        id: "custom\u{202E}id".into(),
        name: "My\u{202E}Relay / 我的\u{2066}中转".into(),
        settings: AiConnectionSettings {
            model: "qwen\u{202E}:7b".into(),
            ..AiConnectionSettings::from_preset(AiProviderPreset::Ollama)
        },
    };
    assert_eq!(custom_prof.localized_name(false), "MyRelay");
    assert_eq!(custom_prof.localized_name(true), "我的中转");

    let store = StateStore::open_in_memory().unwrap();
    let mgr = AiSessionManager::new(&store);
    let conv = mgr
        .create_conversation(&custom_prof, "Title\u{202E}\nLine2\u{200B}")
        .unwrap();
    assert_eq!(conv.title, "Title Line2");
    assert_eq!(conv.model, "qwen:7b");
    assert_eq!(conv.profile_id, "customid");

    // `stream_chat_completion` rejects Bidi chars and oversized model names
    let bidi_model = AiConnectionSettings {
        model: "gpt\u{202E}4o".into(),
        ..AiConnectionSettings::from_preset(AiProviderPreset::Ollama)
    };
    assert!(
        stream_chat_completion(
            &bidi_model,
            vec![AiChatMessage {
                role: "user".into(),
                content: "hi".into(),
            }],
        )
        .is_err()
    );
    let huge_model = AiConnectionSettings {
        model: "m".repeat(300),
        ..AiConnectionSettings::from_preset(AiProviderPreset::Ollama)
    };
    assert!(
        stream_chat_completion(
            &huge_model,
            vec![AiChatMessage {
                role: "user".into(),
                content: "hi".into(),
            }],
        )
        .is_err()
    );

    // SSE provider error JSON strips Bidi/control chars
    assert_eq!(
        parse_sse_or_ndjson_line(r#"data: {"error":{"message":"bad\u202e\nkey"}}"#),
        ParsedStreamChunk::Error("bad key".into())
    );
}

#[tokio::test]
async fn redirect_ssrf_guard_blocks_redirect_to_metadata_endpoint() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0_u8; 2048];
        let _ = sock.read(&mut buf).await;
        let resp = concat!(
            "HTTP/1.1 302 Found\r\n",
            "Location: http://169.254.169.254/latest/meta-data/\r\n",
            "Connection: close\r\n\r\n"
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
    });

    let settings = AiConnectionSettings {
        provider: "openai-compatible".to_string(),
        endpoint: format!("http://127.0.0.1:{port}/v1"),
        model: "test-model".to_string(),
        api_key_env: String::new(),
        api_key: Some("secret-redirect-tok".to_string()),
        system_prompt: String::new(),
    };
    let (mut rx, _cancel) = stream_chat_completion(
        &settings,
        vec![AiChatMessage {
            role: "user".to_string(),
            content: "hi".to_string(),
        }],
    )
    .unwrap();

    let ev = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .expect("redirect error timeout")
        .expect("expected error event");
    match ev {
        AiStreamEvent::Error(msg) => {
            assert!(!msg.contains("secret-redirect-tok"));
        }
        other => panic!("expected SSRF redirect block error, got {other:?}"),
    }
    let _ = srv.await;
}
