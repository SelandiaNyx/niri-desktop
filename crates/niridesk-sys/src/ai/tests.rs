//! Unit Tests for `ai` (SSRF Guard, Secret Redaction, Migration & SSE/NDJSON Streaming).

use std::env;
use std::fs;

use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::db::StateStore;

use super::sanitize::{sanitize_ai_error_text, sanitize_single_line_text};
use super::session_store::current_unix_ms;
use super::sse_parse::parse_sse_or_ndjson_events;
use super::*;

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
fn migrates_legacy_ai_workspace_and_persists_multi_turn_sqlite_sessions() {
    let tmp = env::temp_dir().join(format!(
        "niridesk-ai-migrate-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::create_dir_all(&tmp).unwrap();

    let legacy_json = json!({
        "version": 1,
        "profiles": [
            {
                "id": "relay",
                "name": "Relay / 中转站",
                "settings": {
                    "provider": "openai-compatible",
                    "endpoint": "https://api.deepseek.com/v1",
                    "model": "deepseek-chat",
                    "api_key_env": "DEEPSEEK_API_KEY"
                }
            }
        ],
        "conversations": [
            {
                "id": "legacy-chat-1",
                "profile_id": "relay",
                "settings": {
                    "provider": "openai-compatible",
                    "endpoint": "https://api.deepseek.com/v1",
                    "model": "deepseek-chat",
                    "api_key_env": "DEEPSEEK_API_KEY"
                },
                "title": "Arch Kernel Tuning",
                "messages": [
                    {"role": "user", "content": "Check xe VA-API"},
                    {"role": "assistant", "content": "Intel Arc B580 uses iHD."}
                ]
            }
        ],
        "active_profile": "relay",
        "active_chats": {}
    });
    fs::write(
        tmp.join("ai-workspace.json"),
        serde_json::to_vec(&legacy_json).unwrap(),
    )
    .unwrap();

    let store = StateStore::open_in_memory().unwrap();
    let (ws, imported) = load_and_migrate_ai_workspace(&tmp, &store).unwrap();
    assert_eq!(imported, 1);

    // Single-language localized profile name (zero mixed "Relay / 中转站")
    let p = ws.active_profile_entry().unwrap();
    assert_eq!(p.localized_name(true), "自定义中转服务");
    assert_eq!(p.localized_name(false), "Custom Relay");

    // Second call is idempotent (0 duplicate imports)
    let (_, imported_again) = load_and_migrate_ai_workspace(&tmp, &store).unwrap();
    assert_eq!(imported_again, 0);

    let mgr = AiSessionManager::new(&store);
    let convs = mgr.list_conversations(None, 20).unwrap();
    assert_eq!(convs.len(), 1);
    assert_eq!(convs[0].title, "Arch Kernel Tuning");

    let msgs = mgr.load_messages("legacy-chat-1").unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[1].content, "Intel Arc B580 uses iHD.");

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn loads_live_user_ai_workspace_json_readonly() {
    let live_path = AiWorkspaceConfig::default_path();
    if !live_path.is_file() {
        return;
    }
    let cfg = AiWorkspaceConfig::load_from(&live_path).expect("parse live ai-workspace.json");
    assert!(!cfg.profiles.is_empty());
    assert!(cfg.active_profile_entry().is_some());
}

#[tokio::test]
async fn streams_live_sse_tokens_over_curl_and_supports_mid_stream_cancellation() {
    // 1. Test complete SSE streaming including CJK, quotes, and reasoning delta
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let server_task = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut req_buf = vec![0_u8; 4096];
        let n = sock.read(&mut req_buf).await.unwrap();
        let req_text = String::from_utf8_lossy(&req_buf[..n]).into_owned();
        assert!(
            req_text.contains("authorization: Bearer test-secret-token")
                || req_text.contains("Authorization: Bearer test-secret-token"),
            "HTTP client must send Authorization header: {req_text}"
        );
        assert!(
            req_text.contains("你好"),
            "curl must send UTF-8 JSON body accurately"
        );

        let sse_response = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Content-Type: text/event-stream\r\n",
            "Cache-Control: no-cache\r\n",
            "Connection: close\r\n\r\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"思考中...\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"空间 \"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"NiriDesk Ready!\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        sock.write_all(sse_response.as_bytes()).await.unwrap();
        let _ = sock.shutdown().await;
    });

    let settings = AiConnectionSettings {
        provider: "openai-compatible".to_string(),
        endpoint: format!("http://127.0.0.1:{port}/v1"),
        model: "local-test-model".to_string(),
        api_key_env: String::new(),
        api_key: Some("test-secret-token".to_string()),
        system_prompt: String::new(),
    };
    let (mut rx, _cancel) = stream_chat_completion(
        &settings,
        vec![AiChatMessage {
            role: "user".to_string(),
            content: "你好 \"NiriDesk\"".to_string(),
        }],
    )
    .unwrap();

    let mut reasoning = String::new();
    let mut deltas = String::new();
    let mut final_text = String::new();
    while let Some(ev) = rx.recv().await {
        match ev {
            AiStreamEvent::ReasoningDelta(r) => reasoning.push_str(&r),
            AiStreamEvent::Delta(d) => deltas.push_str(&d),
            AiStreamEvent::Done { full_text } => {
                final_text = full_text;
                break;
            }
            AiStreamEvent::Error(e) => panic!("unexpected stream error: {e}"),
        }
    }
    server_task.await.unwrap();
    assert_eq!(reasoning, "思考中...");
    assert_eq!(deltas, "空间 NiriDesk Ready!");
    assert_eq!(final_text, "空间 NiriDesk Ready!");

    // 2. Test immediate cancellation of a slow/hanging SSE stream
    let slow_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let slow_port = slow_listener.local_addr().unwrap().port();
    let slow_server = tokio::spawn(async move {
        let (mut sock, _) = slow_listener.accept().await.unwrap();
        let mut buf = [0_u8; 1024];
        let _ = sock.read(&mut buf).await;
        let _ = sock
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"chunk1\"}}]}\n\n",
            )
            .await;
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });

    let slow_settings = AiConnectionSettings {
        endpoint: format!("http://127.0.0.1:{slow_port}/v1"),
        ..settings
    };
    let (mut slow_rx, cancel_handle) = stream_chat_completion(
        &slow_settings,
        vec![AiChatMessage {
            role: "user".to_string(),
            content: "hang".to_string(),
        }],
    )
    .unwrap();

    let first = tokio::time::timeout(std::time::Duration::from_secs(2), slow_rx.recv())
        .await
        .expect("first chunk timeout")
        .expect("first chunk");
    assert_eq!(first, AiStreamEvent::Delta("chunk1".to_string()));

    cancel_handle.cancel();
    let after_cancel = tokio::time::timeout(std::time::Duration::from_secs(1), slow_rx.recv())
        .await
        .expect("cancel must terminate stream within 1s");
    assert!(after_cancel.is_none());
    slow_server.abort();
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

#[tokio::test]
async fn fault_injection_corrupt_ai_json_and_malformed_sse_ndjson_streams() {
    // 1. Corrupt / truncated `ai-workspace.json` returns explicit deserialize error
    let tmp = env::temp_dir().join(format!(
        "niridesk-ai-fault-{}-{}",
        std::process::id(),
        current_unix_ms()
    ));
    fs::create_dir_all(&tmp).unwrap();
    let bad_cfg = tmp.join("ai-workspace.json");
    fs::write(&bad_cfg, b"{\"version\": 2, \"profiles\": [").unwrap();
    assert!(AiWorkspaceConfig::load_from(&bad_cfg).is_err());
    let _ = fs::remove_dir_all(&tmp);

    // 2. Unit parser resilience against malformed / partial / comment SSE & NDJSON lines
    assert_eq!(parse_sse_or_ndjson_line(""), ParsedStreamChunk::Ignore);
    assert_eq!(
        parse_sse_or_ndjson_line(": keep-alive"),
        ParsedStreamChunk::Ignore
    );
    assert_eq!(
        parse_sse_or_ndjson_line("data: {truncated_json"),
        ParsedStreamChunk::Ignore
    );
    assert_eq!(
        parse_sse_or_ndjson_line("{not_valid_ndjson"),
        ParsedStreamChunk::Ignore
    );
    assert_eq!(
        parse_sse_or_ndjson_line(r#"{"message":{"content":"NiriDesk"},"done":false}"#),
        ParsedStreamChunk::Delta("NiriDesk".to_string())
    );
    assert_eq!(
        parse_sse_or_ndjson_line(r#"{"done":true}"#),
        ParsedStreamChunk::Done
    );

    // 3. Fault-injected live HTTP SSE stream mixing garbage/corrupt chunks + valid recovery
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0_u8; 2048];
        let _ = sock.read(&mut buf).await;
        let body = concat!(
            "HTTP/1.1 200 OK\r\n",
            "Content-Type: text/event-stream\r\n",
            "Connection: close\r\n\r\n",
            ": ping\n\n",
            "data: {corrupt_half_frame\n\n",
            "data: {\"choices\":[{\"delta\":{}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"recovered\"}}]}\n\n",
            "data: [DONE]\n\n"
        );
        let _ = sock.write_all(body.as_bytes()).await;
        let _ = sock.shutdown().await;
    });

    let settings = AiConnectionSettings {
        provider: "openai-compatible".to_string(),
        endpoint: format!("http://127.0.0.1:{port}/v1"),
        model: "m".to_string(),
        api_key_env: String::new(),
        api_key: None,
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

    let mut got = String::new();
    let mut saw_done = false;
    while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .expect("fault stream timeout")
    {
        match ev {
            AiStreamEvent::Delta(d) => got.push_str(&d),
            AiStreamEvent::Done { full_text } => {
                assert_eq!(full_text, "recovered");
                saw_done = true;
                break;
            }
            AiStreamEvent::Error(e) => panic!("malformed SSE lines must not fail stream: {e}"),
            AiStreamEvent::ReasoningDelta(_) => {}
        }
    }
    assert!(saw_done);
    assert_eq!(got, "recovered");
    let _ = srv.await;

    // 4. Mid-stream cancellation on hanging NDJSON (Ollama) endpoint
    let ndjson_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ndjson_port = ndjson_listener.local_addr().unwrap().port();
    let ndjson_srv = tokio::spawn(async move {
        let (mut sock, _) = ndjson_listener.accept().await.unwrap();
        let mut buf = [0_u8; 2048];
        let _ = sock.read(&mut buf).await;
        let _ = sock
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\n\r\n{corrupt_ndjson\n{\"message\":{\"content\":\"ndjson-ok\"},\"done\":false}\n",
            )
            .await;
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    });

    let ndjson_settings = AiConnectionSettings {
        provider: "ollama".to_string(),
        endpoint: format!("http://127.0.0.1:{ndjson_port}"),
        model: "qwen".to_string(),
        api_key_env: String::new(),
        api_key: None,
        system_prompt: String::new(),
    };
    let (mut nrx, ncancel) = stream_chat_completion(
        &ndjson_settings,
        vec![AiChatMessage {
            role: "user".to_string(),
            content: "hi".to_string(),
        }],
    )
    .unwrap();

    let first = tokio::time::timeout(std::time::Duration::from_secs(2), nrx.recv())
        .await
        .expect("ndjson chunk timeout")
        .expect("ndjson chunk");
    assert_eq!(first, AiStreamEvent::Delta("ndjson-ok".to_string()));
    ncancel.cancel();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(1), nrx.recv())
        .await
        .expect("ndjson cancel timeout");
    assert!(ended.is_none());
    ndjson_srv.abort();
}

#[tokio::test]
async fn sse_chunked_utf8_crlf_interleaved_reasoning_and_multi_secret_redaction_work() {
    use tokio::io::AsyncWriteExt;

    // 1. Multi-occurrence redaction never stops after an initial `[REDACTED]`
    let scrubbed = redact_ai_secrets(
        "Bearer [REDACTED] retry failed with Authorization: Bearer sk-second-leak&key=k999 and x-api-key: xk-secret",
        Some("sk-raw"),
    );
    assert!(!scrubbed.contains("sk-second-leak"));
    assert!(!scrubbed.contains("k999"));
    assert!(!scrubbed.contains("xk-secret"));

    // 2. Same-delta reasoning_content + content + `data:` without space + CRLF
    let dual = parse_sse_or_ndjson_events(
        "data:{\"choices\":[{\"delta\":{\"reasoning_content\":\"think\",\"content\":\"reply\"}}]}\r\n",
    );
    assert_eq!(
        dual,
        vec![
            ParsedStreamChunk::ReasoningDelta("think".into()),
            ParsedStreamChunk::Delta("reply".into()),
        ]
    );

    // 3. Split multi-byte UTF-8 (`猫` = E7 8C AB) across two TCP chunks + CRLF
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut req_buf = [0_u8; 2048];
        let _ = sock.read(&mut req_buf).await;
        let _ = sock
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
            )
            .await;
        // First chunk splits right inside `猫` (`E7 8C` before flush)
        let p1 = b"data:{\"choices\":[{\"delta\":{\"reasoning_content\":\"step1\",\"content\":\"\xE7\x8C";
        let _ = sock.write_all(p1).await;
        let _ = sock.flush().await;
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        // Complete UTF-8 byte `AB` + CRLF + `[DONE]`
        let p2 = b"\xAB\"}}]}\r\ndata: [DONE]\r\n";
        let _ = sock.write_all(p2).await;
        let _ = sock.shutdown().await;
    });

    let settings = AiConnectionSettings {
        provider: "openai-compatible".to_string(),
        endpoint: format!("http://127.0.0.1:{port}/v1"),
        model: "test-model".to_string(),
        api_key_env: String::new(),
        api_key: None,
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

    let mut events = Vec::new();
    while let Some(ev) = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
        .await
        .expect("chunked utf8 stream timeout")
    {
        events.push(ev);
    }
    assert_eq!(
        events,
        vec![
            AiStreamEvent::ReasoningDelta("step1".into()),
            AiStreamEvent::Delta("猫".into()),
            AiStreamEvent::Done {
                full_text: "猫".into()
            },
        ]
    );
    let _ = srv.await;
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
