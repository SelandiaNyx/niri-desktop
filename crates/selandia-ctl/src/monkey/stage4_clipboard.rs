//! Stage 4 of the Chaos Monkey suite: binary, corrupt-image, 2 MiB, duplicate, secret,
//! and invalid UTF-8 clipboard fuzzing (`56 * rounds` deterministic payloads).
//!
//! Includes a self-contained uncompressed RGBA PNG encoder (CRC32 + Adler-32 + stored DEFLATE)
//! so Stage 4 requires zero external image dependencies while testing valid `1×1` and `2×2` PNGs
//! alongside truncated/corrupt headers.
//! Does NOT own IPC framing fuzz (`malformed_ipc.rs`) or D-Bus notifications (`stage3_dbus_sni.rs`).

use std::time::Instant;

use selandia_ipc::{DaemonRequest, DaemonResponse, IpcClient, MonkeyAction, ShellSurface};

use super::helpers::{close_all_interactive_surfaces, timed_call};
use super::types::{LatencyTracker, MonkeyConfig, MonkeyHarnessError, MonkeyRng, StageReport};

pub(super) async fn run_stage_4_clipboard_fuzz(
    config: &MonkeyConfig,
    client: &mut IpcClient,
    rng: &mut MonkeyRng,
) -> Result<(StageReport, LatencyTracker), MonkeyHarnessError> {
    let started = Instant::now();
    let payloads = build_clipboard_fuzz_corpus(rng, config.rounds);
    let payload_count = payloads.len();
    let mut latency = LatencyTracker::with_capacity(payload_count + 32);
    let mut failures = Vec::new();
    let mut invariants = Vec::new();

    // Open Omni-Ray Clipboard during active fuzzing to stress concurrent UI search & list updates.
    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::Clipboard,
        &mut latency,
    )
    .await?;

    for (idx, (mime_type, payload)) in payloads.into_iter().enumerate() {
        let is_multi_megabyte_blob = payload.len() > 64 * 1024;
        let resp = if is_multi_megabyte_blob {
            // Bulk 2 MiB transfer time is excluded from the RPC latency histogram; instead we probe
            // immediate responsiveness right after with `Ping` so main-loop stalls still fail.
            let bulk_resp = client
                .call(DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
                    mime_type: mime_type.clone(),
                    payload,
                }))
                .await
                .map_err(|source| MonkeyHarnessError::Ipc {
                    socket: config.socket_path.clone(),
                    source,
                })?;
            let _ = timed_call(client, &config.socket_path, DaemonRequest::Ping, &mut latency).await?;
            bulk_resp
        } else {
            timed_call(
                client,
                &config.socket_path,
                DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
                    mime_type: mime_type.clone(),
                    payload,
                }),
                &mut latency,
            )
            .await?
        };

        match resp {
            DaemonResponse::MonkeyReport(rep) => {
                if !rep.ok {
                    failures.push(format!(
                        "Stage 4 ClipboardInject #{idx} ({mime_type}) returned ok=false"
                    ));
                }
                if !rep.warnings.is_empty() {
                    failures.push(format!(
                        "Stage 4 ClipboardInject #{idx} ({mime_type}) warnings: {:?}",
                        rep.warnings
                    ));
                }
            }
            DaemonResponse::Error { code, message } => {
                failures.push(format!(
                    "Stage 4 ClipboardInject #{idx} ({mime_type}) failed {code:?}: {message}"
                ));
            }
            _ => {}
        }

        if idx % 10 == 5 {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::MonkeyProbe(MonkeyAction::SyntheticKey {
                    surface: ShellSurface::Clipboard,
                    keyval: 0x0061,
                    modifiers: 0,
                }),
                &mut latency,
            )
            .await?;
        }
        if idx % 18 == 17 {
            let _ = timed_call(
                client,
                &config.socket_path,
                DaemonRequest::ClipboardClear,
                &mut latency,
            )
            .await?;
        }
    }

    let _ = timed_call(
        client,
        &config.socket_path,
        DaemonRequest::ClipboardClear,
        &mut latency,
    )
    .await?;
    close_all_interactive_surfaces(client, &config.socket_path).await?;

    invariants.push(format!(
        "Injected {payload_count} fuzz clipboard payloads (0B empty, NUL-embedded, invalid UTF-8, truncated/corrupt PNG/WebP/JPEG, valid miniature 1x1 & 2x2 PNGs, 2 MiB text blob, duplicates, and rapid ClipboardClear) with zero decode panics"
    ));

    let summary = latency.summarize();
    let report = StageReport {
        stage_number: 4,
        name: "Clipboard Binary, Corrupt-Image, 2MiB & UTF-8 Fuzzing".to_string(),
        passed: failures.is_empty(),
        operations: summary.count,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        latency: summary,
        invariants_verified: invariants,
        failures,
    };
    Ok((report, latency))
}

/// Build `56 * rounds` (`>= 50`) deterministic clipboard fuzz payloads.
pub fn build_clipboard_fuzz_corpus(rng: &mut MonkeyRng, rounds: u32) -> Vec<(String, Vec<u8>)> {
    let total = 56usize * (rounds.max(1) as usize);
    let mut corpus: Vec<(String, Vec<u8>)> = Vec::with_capacity(total);

    let valid_png_1x1 = valid_miniature_rgba_png_1x1();
    let valid_png_2x2 = valid_miniature_rgba_png_2x2();

    corpus.push(("text/plain;charset=utf-8".to_string(), Vec::new()));
    corpus.push(("image/png".to_string(), Vec::new()));
    corpus.push((
        "text/plain;charset=utf-8".to_string(),
        b"selandia\0nyx\0\0embedded\0nul\0".to_vec(),
    ));
    corpus.push((
        "text/plain;charset=utf-8".to_string(),
        vec![
            0xff, 0xfe, 0xfd, 0x80, 0xbf, 0xc3, 0x28, 0xe2, 0x28, 0xa1, 0xf0, 0x90, 0x28, 0xbc,
        ],
    ));
    corpus.push(("image/png".to_string(), b"\x89PNG".to_vec()));
    corpus.push(("image/png".to_string(), b"\x89PNG\r\n\x1a\n".to_vec()));
    corpus.push((
        "image/png".to_string(),
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\xff\xff\xff\xff".to_vec(),
    ));
    let mut corrupt_png = valid_png_1x1.clone();
    if let Some(last) = corrupt_png.get_mut(28) {
        *last ^= 0xff;
    }
    corrupt_png.truncate(corrupt_png.len().saturating_sub(10));
    corpus.push(("image/png".to_string(), corrupt_png));
    corpus.push(("image/webp".to_string(), b"RIFF\x24\x00\x00\x00WEBPVP8 ".to_vec()));
    corpus.push(("image/jpeg".to_string(), vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x02]));
    corpus.push(("image/png".to_string(), valid_png_1x1.clone()));
    corpus.push(("image/png".to_string(), valid_png_2x2.clone()));
    corpus.push((
        "text/plain;charset=utf-8".to_string(),
        "夜序空间剪贴板去重校验样本 #39C5BB".as_bytes().to_vec(),
    ));
    corpus.push((
        "text/plain;charset=utf-8".to_string(),
        "夜序空间剪贴板去重校验样本 #39C5BB".as_bytes().to_vec(),
    ));
    corpus.push((
        "x-kde-passwordManagerHint".to_string(),
        b"secret".to_vec(),
    ));
    let mut blob_2mib = Vec::with_capacity(2 * 1024 * 1024);
    let line = "Selandia Nyx 2MiB Stress Line 夜序剪贴板吞吐压力测试 #39C5BB 🐱⚡\n".as_bytes();
    while blob_2mib.len() + line.len() <= 2 * 1024 * 1024 {
        blob_2mib.extend_from_slice(line);
    }
    blob_2mib.resize(2 * 1024 * 1024, b'X');
    corpus.push(("text/plain;charset=utf-8".to_string(), blob_2mib));

    while corpus.len() < total {
        let idx = corpus.len();
        match idx % 6 {
            0 => {
                let len = rng.range_inclusive(1, 4096) as usize;
                let mut raw = vec![0u8; len];
                rng.fill_bytes(&mut raw);
                corpus.push(("application/octet-stream".to_string(), raw));
            }
            1 => {
                let len = rng.range_inclusive(8, 512) as usize;
                let mut raw = vec![0u8; len];
                rng.fill_bytes(&mut raw);
                raw[0] = 0;
                raw[len / 2] = 0xff;
                corpus.push(("text/plain;charset=utf-8".to_string(), raw));
            }
            2 => {
                let mut mutated = valid_png_1x1.clone();
                let cut = rng.range_inclusive(1, mutated.len() as u64 - 1) as usize;
                mutated.truncate(cut);
                corpus.push(("image/png".to_string(), mutated));
            }
            3 => {
                corpus.push(("image/png".to_string(), valid_png_2x2.clone()));
            }
            4 => {
                let text = format!(
                    "3840x2160@160Hz = 3072x1728 0x{:08X} 初音蓝图",
                    rng.next_u64() as u32
                );
                corpus.push(("text/plain;charset=utf-8".to_string(), text.into_bytes()));
            }
            _ => {
                let mut nul_str = format!("line-a-{idx}\0line-b-{idx}\0").into_bytes();
                nul_str.push(0xfe);
                corpus.push(("UTF8_STRING".to_string(), nul_str));
            }
        }
    }

    corpus
}

fn valid_miniature_rgba_png_1x1() -> Vec<u8> {
    encode_uncompressed_rgba_png(1, 1, &[0x39, 0xC5, 0xBB, 0xFF])
}

fn valid_miniature_rgba_png_2x2() -> Vec<u8> {
    encode_uncompressed_rgba_png(
        2,
        2,
        &[
            0x39, 0xC5, 0xBB, 0xFF, 0xFF, 0x4D, 0x97, 0xFF,
            0x0D, 0x13, 0x17, 0xFF, 0xED, 0xF8, 0xF8, 0xFF,
        ],
    )
}

fn encode_uncompressed_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    write_png_chunk(&mut out, *b"IHDR", &ihdr);

    let row_bytes = (width as usize) * 4;
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for row in 0..(height as usize) {
        raw.push(0); // PNG filter type 0 (None)
        let start = row * row_bytes;
        raw.extend_from_slice(&rgba[start..start + row_bytes]);
    }

    let len_u16 =
        u16::try_from(raw.len()).expect("miniature PNG fits in single stored DEFLATE block");
    let nlen_u16 = !len_u16;
    let mut zlib = Vec::with_capacity(raw.len() + 11);
    zlib.extend_from_slice(&[0x78, 0x01, 0x01]);
    zlib.extend_from_slice(&len_u16.to_le_bytes());
    zlib.extend_from_slice(&nlen_u16.to_le_bytes());
    zlib.extend_from_slice(&raw);
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    write_png_chunk(&mut out, *b"IDAT", &zlib);

    write_png_chunk(&mut out, *b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(0);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let mut crc = 0xffff_ffffu32;
    for &b in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}
