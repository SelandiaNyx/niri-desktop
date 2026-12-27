//! Frame header validation, length bounds, codec mismatch, async stream decoding, and
//! 1,200-input corrupted-frame fuzz tests for `niridesk-ipc`.

use crate::*;

#[test]
fn rejects_corrupted_truncated_and_oversized_frames() {
    let bad_magic = [b'X', b'Y', PROTOCOL_VERSION, 1, 0, 0, 0, 0];
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&bad_magic),
        Err(IpcError::InvalidMagic([b'X', b'Y']))
    ));

    let bad_ver = [FRAME_MAGIC[0], FRAME_MAGIC[1], 99, 1, 0, 0, 0, 0];
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&bad_ver),
        Err(IpcError::UnsupportedVersion { found: 99 })
    ));

    let bad_codec = [FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, 77, 0, 0, 0, 0];
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&bad_codec),
        Err(IpcError::UnknownCodec(77))
    ));

    let oversized_len = ((MAX_FRAME_BYTES as u32) + 1).to_le_bytes();
    let oversized = [
        FRAME_MAGIC[0],
        FRAME_MAGIC[1],
        PROTOCOL_VERSION,
        1,
        oversized_len[0],
        oversized_len[1],
        oversized_len[2],
        oversized_len[3],
    ];
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&oversized),
        Err(IpcError::FrameTooLarge { .. })
    ));

    let valid = encode_frame_to_vec(WireCodec::Bincode, &DaemonRequest::Ping).unwrap();
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&valid[..valid.len() - 1]),
        Err(IpcError::UnexpectedEof)
    ));
}

#[test]
fn fuzz_decode_frame_from_slice_never_panics_over_1200_inputs() {
    let mut seed: u64 = 0x369D_EA0F_31A5_3F85;

    // Valid baseline frames for header mutation + truncation
    let baseline_req = encode_frame_to_vec(
        WireCodec::Json,
        &RpcRequestEnvelope {
            request_id: 1,
            request: DaemonRequest::Ping,
        },
    )
    .unwrap();
    let baseline_bin = encode_frame_to_vec(
        WireCodec::Bincode,
        &DaemonEvent::ClipboardUpdated {
            entry_id: 7,
            mime_type: "text/plain".into(),
            preview: "hello".into(),
        },
    )
    .unwrap();

    for cut in 0..=baseline_req.len() {
        let _ = decode_frame_from_slice::<RpcRequestEnvelope>(&baseline_req[..cut]);
    }
    for cut in 0..=baseline_bin.len() {
        let _ = decode_frame_from_slice::<DaemonEvent>(&baseline_bin[..cut]);
    }

    // 1,200 corrupted headers (invalid magic, versions, codecs, oversized lengths, truncated/garbled payloads)
    for i in 0..1200 {
        let mut buf = if i % 3 == 0 {
            baseline_req.clone()
        } else if i % 3 == 1 {
            baseline_bin.clone()
        } else {
            vec![FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, WireCodec::Bincode as u8, 8, 0, 0, 0]
        };
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let extra = ((seed >> 40) as usize) % 64;
        for _ in 0..extra {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            buf.push((seed >> 56) as u8);
        }
        if !buf.is_empty() {
            let flips = (i % 5) + 1;
            for _ in 0..flips {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                let pos = ((seed >> 32) as usize) % buf.len();
                buf[pos] ^= (seed >> 24) as u8;
            }
        }
        let _ = decode_frame_from_slice::<RpcRequestEnvelope>(&buf);
        let _ = decode_frame_from_slice::<DaemonEvent>(&buf);
    }
}

#[test]
fn frame_header_truncations_error_precedence_and_magic_case_sensitivity() {
    assert_eq!(WireCodec::from_byte(0), None);
    assert_eq!(WireCodec::from_byte(1), Some(WireCodec::Bincode));
    assert_eq!(WireCodec::from_byte(2), Some(WireCodec::Json));
    assert_eq!(WireCodec::from_byte(3), None);
    assert_eq!(WireCodec::from_byte(127), None);
    assert_eq!(WireCodec::from_byte(u8::MAX), None);

    // Every truncated header prefix (0..FRAME_HEADER_LEN), even with invalid magic, yields EOF.
    let garbage_hdr = [b'?', b'!', 99, 255, 0xFF, 0xFF, 0xFF, 0xFF];
    for len in 0..FRAME_HEADER_LEN {
        assert!(
            matches!(
                decode_frame_from_slice::<DaemonRequest>(&garbage_hdr[..len]),
                Err(IpcError::UnexpectedEof)
            ),
            "truncated header len={len} must return UnexpectedEof"
        );
    }

    // Strict case-sensitive 2-byte magic validation.
    for bad_magic in [*b"nD", *b"Nd", *b"OD", *b"NE", [0, 0]] {
        let hdr = [bad_magic[0], bad_magic[1], 99, 255, 0xFF, 0xFF, 0xFF, 0xFF];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&hdr),
            Err(IpcError::InvalidMagic(m)) if m == bad_magic
        ));
    }

    // Header validation precedence: magic -> version -> codec -> length -> payload EOF.
    for bad_ver in [0_u8, 2, u8::MAX] {
        let hdr = [FRAME_MAGIC[0], FRAME_MAGIC[1], bad_ver, 255, 0xFF, 0xFF, 0xFF, 0xFF];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&hdr),
            Err(IpcError::UnsupportedVersion { found }) if found == bad_ver
        ));
    }

    for bad_codec in [0_u8, 3, u8::MAX] {
        let hdr = [FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, bad_codec, 0xFF, 0xFF, 0xFF, 0xFF];
        assert!(matches!(
            decode_frame_from_slice::<DaemonRequest>(&hdr),
            Err(IpcError::UnknownCodec(c)) if c == bad_codec
        ));
    }
}

#[test]
fn frame_length_bounds_exact_limit_zero_payload_and_concatenated_streams() {
    let make_hdr = |codec: WireCodec, len: u32| {
        let mut hdr = [0_u8; FRAME_HEADER_LEN];
        hdr[..2].copy_from_slice(&FRAME_MAGIC);
        hdr[2] = PROTOCOL_VERSION;
        hdr[3] = codec as u8;
        hdr[4..8].copy_from_slice(&len.to_le_bytes());
        hdr
    };

    // Exact MAX_FRAME_BYTES passes the header cap check and fails with UnexpectedEof when truncated.
    let exact_cap_hdr = make_hdr(WireCodec::Bincode, MAX_FRAME_BYTES as u32);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&exact_cap_hdr),
        Err(IpcError::UnexpectedEof)
    ));

    // MAX_FRAME_BYTES + 1 and u32::MAX fail immediately with exact reported size.
    let over_one_hdr = make_hdr(WireCodec::Json, (MAX_FRAME_BYTES as u32) + 1);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&over_one_hdr),
        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES + 1
    ));
    let u32_max_hdr = make_hdr(WireCodec::Bincode, u32::MAX);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&u32_max_hdr),
        Err(IpcError::FrameTooLarge { size }) if size == u32::MAX as usize
    ));

    // Exact MAX_FRAME_BYTES JSON payload round-trips; MAX_FRAME_BYTES + 1 is rejected on encode/decode.
    let exact_json_str = "a".repeat(MAX_FRAME_BYTES - 2);
    let exact_payload = encode_payload(WireCodec::Json, &exact_json_str).unwrap();
    assert_eq!(exact_payload.len(), MAX_FRAME_BYTES);
    let decoded_str: String = decode_payload(WireCodec::Json, &exact_payload).unwrap();
    assert_eq!(decoded_str.len(), exact_json_str.len());

    let over_json_str = "a".repeat(MAX_FRAME_BYTES - 1);
    assert!(matches!(
        encode_payload(WireCodec::Json, &over_json_str),
        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES + 1
    ));

    let over_raw = vec![0_u8; MAX_FRAME_BYTES + 1];
    assert!(matches!(
        decode_payload::<u32>(WireCodec::Bincode, &over_raw),
        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES + 1
    ));
    assert!(matches!(
        decode_payload::<String>(WireCodec::Json, &over_raw),
        Err(IpcError::FrameTooLarge { size }) if size == MAX_FRAME_BYTES + 1
    ));

    // Zero-length payload: `()` succeeds in Bincode with exact header size; non-unit types fail.
    let unit_frame = encode_frame_to_vec(WireCodec::Bincode, &()).unwrap();
    assert_eq!(unit_frame.len(), FRAME_HEADER_LEN);
    let ((), unit_codec, unit_used): ((), WireCodec, usize) =
        decode_frame_from_slice(&unit_frame).unwrap();
    assert_eq!(unit_codec, WireCodec::Bincode);
    assert_eq!(unit_used, FRAME_HEADER_LEN);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&make_hdr(WireCodec::Bincode, 0)),
        Err(IpcError::Bincode(_))
    ));
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&make_hdr(WireCodec::Json, 0)),
        Err(IpcError::Json(_))
    ));

    // Back-to-back mixed-codec frames decode sequentially with exact consumed byte offsets.
    let first = encode_frame_to_vec(WireCodec::Bincode, &DaemonRequest::Ping).unwrap();
    let second = encode_frame_to_vec(WireCodec::Json, &DaemonRequest::ToggleOverview).unwrap();
    let mut combined = Vec::with_capacity(first.len() + second.len());
    combined.extend_from_slice(&first);
    combined.extend_from_slice(&second);
    let (req1, codec1, used1): (DaemonRequest, WireCodec, usize) =
        decode_frame_from_slice(&combined).unwrap();
    assert_eq!((req1, codec1, used1), (DaemonRequest::Ping, WireCodec::Bincode, first.len()));
    let (req2, codec2, used2): (DaemonRequest, WireCodec, usize) =
        decode_frame_from_slice(&combined[used1..]).unwrap();
    assert_eq!(
        (req2, codec2, used2),
        (DaemonRequest::ToggleOverview, WireCodec::Json, second.len())
    );
    assert_eq!(used1 + used2, combined.len());
}

#[test]
fn frame_rejects_trailing_garbage_cross_codec_mismatch_and_defaults_optional_json() {
    let wrap = |codec: WireCodec, payload: &[u8]| {
        let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
        frame.extend_from_slice(&FRAME_MAGIC);
        frame.push(PROTOCOL_VERSION);
        frame.push(codec as u8);
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        frame
    };

    // Trailing garbage bytes inside declared frame length fail closed for both codecs.
    let mut bin_trailing = encode_payload(WireCodec::Bincode, &DaemonRequest::Ping).unwrap();
    bin_trailing.push(0xFF);
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&wrap(WireCodec::Bincode, &bin_trailing)),
        Err(IpcError::Bincode(_))
    ));
    let mut json_trailing = encode_payload(WireCodec::Json, &DaemonRequest::Ping).unwrap();
    json_trailing.extend_from_slice(b" garbage");
    assert!(matches!(
        decode_frame_from_slice::<DaemonRequest>(&wrap(WireCodec::Json, &json_trailing)),
        Err(IpcError::Json(_))
    ));

    // Cross-codec header/payload mismatches fail cleanly without panicking.
    let bin_ok = encode_payload(WireCodec::Bincode, &DaemonRequest::Ping).unwrap();
    let json_ok = encode_payload(WireCodec::Json, &DaemonRequest::Ping).unwrap();
    assert!(decode_frame_from_slice::<DaemonRequest>(&wrap(WireCodec::Json, &bin_ok)).is_err());
    assert!(decode_frame_from_slice::<DaemonRequest>(&wrap(WireCodec::Bincode, &json_ok)).is_err());

    // Minimal JSON payloads omit `#[serde(default)]` optional fields cleanly.
    let cases = [
        (r#"{"cast_set_window":{}}"#, DaemonRequest::CastSetWindow { id: None }),
        (r#"{"cast_set_monitor":{}}"#, DaemonRequest::CastSetMonitor { output: None }),
        (
            r#"{"workspace_rename":{"name":"dev"}}"#,
            DaemonRequest::WorkspaceRename { name: "dev".to_string(), workspace: None },
        ),
        (r#"{"workspace_clear_name":{}}"#, DaemonRequest::WorkspaceClearName { workspace: None }),
        (
            r#"{"set_rail_style":{"style":"unified"}}"#,
            DaemonRequest::SetRailStyle { style: RailStyle::UnifiedSpine, show_telemetry: None },
        ),
        (
            r#"{"perf_set":{"mode":"gaming"}}"#,
            DaemonRequest::PerfSet { mode: PerfMode::Gaming, auto_enabled: None },
        ),
        (
            r#"{"set_night_light":{"enabled":true}}"#,
            DaemonRequest::SetNightLight { enabled: true, kelvin: None },
        ),
        (
            r#"{"set_clock_timezone":{"sync_with_system":true}}"#,
            DaemonRequest::SetClockTimezone { sync_with_system: true, timezone: None },
        ),
    ];
    for (raw, expected) in cases {
        let parsed: DaemonRequest = serde_json::from_str(raw).unwrap();
        assert_eq!(parsed, expected, "minimal JSON '{raw}' mismatch");
    }
}

#[tokio::test]
async fn async_read_frame_handles_eof_truncation_bad_headers_and_mixed_codecs() {
    use tokio::io::AsyncWriteExt;

    // 1. Clean stream boundary EOF returns Ok(None).
    let (w_eof, mut r_eof) = tokio::io::duplex(32);
    drop(w_eof);
    assert!(read_frame::<_, DaemonRequest>(&mut r_eof).await.unwrap().is_none());

    // 2. Truncated header bytes (1..FRAME_HEADER_LEN) return UnexpectedEof.
    for len in 1..FRAME_HEADER_LEN {
        let (mut w, mut r) = tokio::io::duplex(32);
        let prefix = vec![FRAME_MAGIC[0]; len];
        w.write_all(&prefix).await.unwrap();
        drop(w);
        assert!(matches!(
            read_frame::<_, DaemonRequest>(&mut r).await,
            Err(IpcError::UnexpectedEof)
        ));
    }

    // 3. Malformed headers return exact error variants asynchronously.
    let over = ((MAX_FRAME_BYTES as u32) + 1).to_le_bytes();
    let bad_headers = [
        [b'A', b'B', PROTOCOL_VERSION, 1, 0, 0, 0, 0],
        [FRAME_MAGIC[0], FRAME_MAGIC[1], 42, 1, 0, 0, 0, 0],
        [FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, 9, 0, 0, 0, 0],
        [FRAME_MAGIC[0], FRAME_MAGIC[1], PROTOCOL_VERSION, 1, over[0], over[1], over[2], over[3]],
    ];
    for (idx, hdr) in bad_headers.into_iter().enumerate() {
        let (mut w, mut r) = tokio::io::duplex(32);
        w.write_all(&hdr).await.unwrap();
        drop(w);
        let err = read_frame::<_, DaemonRequest>(&mut r).await.unwrap_err();
        match idx {
            0 => assert!(matches!(err, IpcError::InvalidMagic([b'A', b'B']))),
            1 => assert!(matches!(err, IpcError::UnsupportedVersion { found: 42 })),
            2 => assert!(matches!(err, IpcError::UnknownCodec(9))),
            _ => assert!(matches!(err, IpcError::FrameTooLarge { size } if size == MAX_FRAME_BYTES + 1)),
        }
    }

    // 4. Sequential mixed-codec write_frame / read_frame followed by clean EOF.
    let (mut w, mut r) = tokio::io::duplex(512);
    write_frame(&mut w, WireCodec::Bincode, &DaemonRequest::Ping).await.unwrap();
    write_frame(&mut w, WireCodec::Json, &DaemonRequest::CastClearTarget)
        .await
        .unwrap();
    drop(w);
    let (req1, codec1) = read_frame::<_, DaemonRequest>(&mut r).await.unwrap().unwrap();
    let (req2, codec2) = read_frame::<_, DaemonRequest>(&mut r).await.unwrap().unwrap();
    assert_eq!((req1, codec1), (DaemonRequest::Ping, WireCodec::Bincode));
    assert_eq!((req2, codec2), (DaemonRequest::CastClearTarget, WireCodec::Json));
    assert!(read_frame::<_, DaemonRequest>(&mut r).await.unwrap().is_none());
}
