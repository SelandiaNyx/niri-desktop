//! Unit tests for `recorder/encoder/` covering render-node sorting, vendor-strict encoder
//! selection, CLI parsing, option-injection guards (including Bidi/control/Unicode-whitespace
//! vectors), bounded pipe draining, and timeout reaping.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::*;
use crate::error::CaptureError;

const MOCK_ENCODERS: &str = "\
 V....D av1_nvenc            NVIDIA NVENC av1 encoder (codec av1)
 V....D av1_vaapi            AV1 (VAAPI) (codec av1)
 V....D libx264              libx264 H.264 (codec h264)
 V....D libx265              libx265 H.265 (codec hevc)
 V....D libsvtav1            SVT-AV1 (codec av1)
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V....D hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)
 V....D hevc_vaapi           H.265/HEVC (VAAPI) (codec hevc)
";

/// 17 Unicode Bidi control/isolate/override code points (U+061C, U+200E..=200F, U+202A..=202E, U+2066..=2069, etc.).
const BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{206A}', '\u{206B}', '\u{206C}', '\u{206D}',
    '\u{206E}',
];

/// 18 Unicode whitespace characters outside ASCII space (`' '`) — plus tab/LF/CR/VT/FF tested via controls.
const UNICODE_WS_18: [char; 18] = [
    '\u{00A0}', '\u{1680}', '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}', '\u{2005}',
    '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}', '\u{200A}', '\u{2028}', '\u{2029}', '\u{202F}',
    '\u{205F}', '\u{3000}',
];

/// All 65 Unicode C0 (`0x00..=0x1F`) + DEL (`0x7F`) + C1 (`0x80..=0x9F`) control characters.
fn all_control_chars_65() -> Vec<char> {
    let mut out = Vec::with_capacity(65);
    for cp in 0x00u32..=0x1Fu32 {
        out.push(char::from_u32(cp).unwrap());
    }
    out.push('\u{007F}');
    for cp in 0x80u32..=0x9Fu32 {
        out.push(char::from_u32(cp).unwrap());
    }
    assert_eq!(out.len(), 65);
    out
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// RAII temporary directory scoped by PID + monotonic sequence number.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk-rec-enc-test-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn base_spec(backend: HardwareEncoderBackend, encoder: &str) -> FfmpegRecordSpec {
    FfmpegRecordSpec {
        width: 1280,
        height: 720,
        fps: 60,
        output_path: PathBuf::from("capture.mp4"),
        selection: EncoderSelection {
            backend,
            ffmpeg_encoder: encoder.to_string(),
            render_node: (backend == HardwareEncoderBackend::Vaapi)
                .then(|| PathBuf::from("/dev/dri/renderD128")),
            driver: None,
            requested_codec: RecordCodecArg::Auto,
        },
        include_desktop_audio: false,
        include_microphone: false,
        desktop_audio_source: String::new(),
        microphone_source: String::new(),
    }
}

#[test]
fn cli_enums_parse_roundtrip_and_reject_invalid_inputs() {
    assert_eq!(RecordTargetArg::from_cli_str("screen"), RecordTargetArg::Screen);
    assert_eq!(RecordTargetArg::from_cli_str(" all "), RecordTargetArg::Screen);
    assert_eq!(RecordTargetArg::from_cli_str("portal"), RecordTargetArg::Portal);
    assert_eq!(
        RecordTargetArg::from_cli_str("focused"),
        RecordTargetArg::FocusedWindow
    );
    assert_eq!(
        RecordTargetArg::from_cli_str(" window "),
        RecordTargetArg::FocusedWindow
    );
    assert_eq!(
        RecordTargetArg::from_cli_str("  HDMI-A-1  "),
        RecordTargetArg::Output("HDMI-A-1".to_string())
    );
    assert_eq!(RecordTargetArg::Screen.as_cli_str(), "screen");
    assert_eq!(RecordTargetArg::Portal.as_cli_str(), "portal");
    assert_eq!(RecordTargetArg::FocusedWindow.as_cli_str(), "focused");
    assert_eq!(
        RecordTargetArg::Output("DP-2".to_string()).as_cli_str(),
        "DP-2"
    );

    for (raw, expected) in [
        ("auto", RecordCodecArg::Auto),
        (" AUTO ", RecordCodecArg::Auto),
        ("av1", RecordCodecArg::Av1),
        ("hevc", RecordCodecArg::Hevc),
        ("H265", RecordCodecArg::Hevc),
        ("h264", RecordCodecArg::H264),
        ("AvC", RecordCodecArg::H264),
    ] {
        assert_eq!(RecordCodecArg::from_cli_str(raw).unwrap(), expected);
    }
    assert_eq!(RecordCodecArg::Auto.as_cli_str(), "auto");
    assert_eq!(RecordCodecArg::Av1.as_cli_str(), "av1");
    assert_eq!(RecordCodecArg::Hevc.as_cli_str(), "hevc");
    assert_eq!(RecordCodecArg::H264.as_cli_str(), "h264");

    assert_eq!(HardwareEncoderBackend::Vaapi.as_str(), "vaapi");
    assert_eq!(HardwareEncoderBackend::Nvenc.as_str(), "nvenc");
    assert_eq!(HardwareEncoderBackend::SoftwareX264.as_str(), "software_x264");

    for bad in ["", "   ", "vp9", "mpeg4", "h266"] {
        match RecordCodecArg::from_cli_str(bad) {
            Err(CaptureError::Cli(msg)) => assert!(msg.contains("invalid --codec"), "{msg}"),
            other => panic!("expected Cli error for {bad:?}, got {other:?}"),
        }
    }
    for ch in BIDI_CHARS {
        let s = format!("h264{ch}");
        assert!(RecordCodecArg::from_cli_str(&s).is_err(), "bidi char {ch:?} must fail");
    }
    for ch in all_control_chars_65() {
        let s = format!("h{ch}264");
        assert!(RecordCodecArg::from_cli_str(&s).is_err(), "control char {ch:?} must fail");
    }
    for ws in UNICODE_WS_18 {
        // Unicode whitespace trims cleanly around valid tokens (except U+00A0 etc. which Rust `trim` strips).
        let wrapped = format!("{ws}av1{ws}");
        assert_eq!(
            RecordCodecArg::from_cli_str(&wrapped).unwrap(),
            RecordCodecArg::Av1,
            "trim failed for {ws:?}"
        );
    }
}

#[test]
fn discovers_render_node_dynamically_preferring_boot_vga() {
    let tmp = TempDir::new("drm");
    let dri = tmp.path.join("dri");
    let sys = tmp.path.join("drm");
    fs::create_dir_all(&dri).unwrap();
    fs::create_dir_all(sys.join("renderD128/device")).unwrap();
    fs::create_dir_all(sys.join("renderD129/device")).unwrap();
    fs::write(dri.join("renderD128"), "").unwrap();
    fs::write(dri.join("renderD129"), "").unwrap();
    fs::write(sys.join("renderD128/device/uevent"), "DRIVER=amdgpu\n").unwrap();
    fs::write(sys.join("renderD128/device/boot_vga"), "0\n").unwrap();
    fs::write(sys.join("renderD129/device/uevent"), "DRIVER=xe\n").unwrap();
    fs::write(sys.join("renderD129/device/boot_vga"), "1\n").unwrap();

    let found = discover_render_node_in(&dri, &sys).expect("render node discovered");
    assert_eq!(found.0, dri.join("renderD129"));
    assert_eq!(found.1.as_deref(), Some("xe"));
}

#[test]
fn render_node_discovery_handles_missing_empty_driver_symlink_and_overflow() {
    let tmp = TempDir::new("drm-edge");
    assert_eq!(
        discover_render_node_in(&tmp.path.join("missing-dri"), &tmp.path.join("missing-sys")),
        None
    );

    let dri = tmp.path.join("dri");
    let sys = tmp.path.join("drm");
    fs::create_dir_all(&dri).unwrap();
    assert_eq!(discover_render_node_in(&dri, &sys), None);

    // Non-renderD entries are ignored.
    fs::write(dri.join("card0"), "").unwrap();
    fs::write(dri.join("renderC128"), "").unwrap();
    assert_eq!(discover_render_node_in(&dri, &sys), None);

    // Overflowing/non-numeric suffixes sort as u32::MAX after valid numeric nodes.
    let fake_driver_dir = tmp.path.join("drivers/i915");
    fs::create_dir_all(&fake_driver_dir).unwrap();
    fs::create_dir_all(sys.join("renderD99999999999999999999/device")).unwrap();
    fs::create_dir_all(sys.join("renderDfoo/device")).unwrap();
    fs::create_dir_all(sys.join("renderD128/device")).unwrap();
    fs::write(dri.join("renderD99999999999999999999"), "").unwrap();
    fs::write(dri.join("renderDfoo"), "").unwrap();
    fs::write(dri.join("renderD128"), "").unwrap();
    // `device/driver` symlink takes precedence over `uevent`.
    symlink(&fake_driver_dir, sys.join("renderD128/device/driver")).unwrap();
    fs::write(sys.join("renderD128/device/uevent"), "DRIVER=amdgpu\n").unwrap();
    // Oversized boot_vga (> 4 KiB) is safely treated as not boot_vga.
    fs::write(sys.join("renderD99999999999999999999/device/boot_vga"), "1".repeat(5000)).unwrap();

    let found = discover_render_node_in(&dri, &sys).expect("render node discovered");
    assert_eq!(found.0, dri.join("renderD128"));
    assert_eq!(found.1.as_deref(), Some("i915"));
}

#[test]
fn render_node_discovery_numeric_order_and_empty_uevent_driver() {
    let tmp = TempDir::new("drm-num");
    let dri = tmp.path.join("dri");
    let sys = tmp.path.join("drm");
    fs::create_dir_all(&dri).unwrap();
    fs::create_dir_all(sys.join("renderD99/device")).unwrap();
    fs::create_dir_all(sys.join("renderD128/device")).unwrap();
    fs::create_dir_all(sys.join("renderD1000/device")).unwrap();
    fs::write(dri.join("renderD1000"), "").unwrap();
    fs::write(dri.join("renderD128"), "").unwrap();
    fs::write(dri.join("renderD99"), "").unwrap();
    // Blank DRIVER= line yields None rather than Some("").
    fs::write(sys.join("renderD99/device/uevent"), "DRIVER=   \n").unwrap();
    fs::write(sys.join("renderD128/device/uevent"), "DRIVER=amdgpu\n").unwrap();
    // Invalid UTF-8 boot_vga falls back gracefully without panicking.
    fs::write(sys.join("renderD99/device/boot_vga"), [0xff, 0xfe]).unwrap();

    let found = discover_render_node_in(&dri, &sys).expect("render node");
    assert_eq!(found.0, dri.join("renderD99"));
    assert_eq!(found.1, None);
}

#[test]
fn ffmpeg_encoders_contains_matches_whole_tokens_only() {
    assert!(ffmpeg_encoders_contains(MOCK_ENCODERS, "av1_vaapi"));
    assert!(ffmpeg_encoders_contains(MOCK_ENCODERS, "libx264"));
    assert!(!ffmpeg_encoders_contains(MOCK_ENCODERS, "av1_vaap"));
    assert!(!ffmpeg_encoders_contains(MOCK_ENCODERS, "h264_vaapi2"));
    assert!(!ffmpeg_encoders_contains(MOCK_ENCODERS, "NVIDIA"));
    assert!(!ffmpeg_encoders_contains(MOCK_ENCODERS, "V....D"));
    assert!(!ffmpeg_encoders_contains("", "libx264"));
    assert!(!ffmpeg_encoders_contains(" V....D\n", "libx264"));
    assert!(ffmpeg_encoders_contains("  V....D\th264_vaapi\t\u{202E}desc\n", "h264_vaapi"));
}

#[test]
fn selects_vaapi_nvenc_and_software_fallbacks_cleanly() {
    let node = Some(PathBuf::from("/dev/dri/renderD128"));
    let intel =
        select_encoder_backend(Some("xe"), MOCK_ENCODERS, RecordCodecArg::Auto, node.clone());
    assert_eq!(intel.backend, HardwareEncoderBackend::Vaapi);
    assert_eq!(intel.ffmpeg_encoder, "av1_vaapi");

    let amd = select_encoder_backend(
        Some("amdgpu"),
        MOCK_ENCODERS,
        RecordCodecArg::Hevc,
        node.clone(),
    );
    assert_eq!(amd.backend, HardwareEncoderBackend::Vaapi);
    assert_eq!(amd.ffmpeg_encoder, "hevc_vaapi");

    // Driver normalization trims whitespace and lowercases.
    let nv = select_encoder_backend(Some("  NVIDIA  "), MOCK_ENCODERS, RecordCodecArg::H264, node);
    assert_eq!(nv.backend, HardwareEncoderBackend::Nvenc);
    assert_eq!(nv.ffmpeg_encoder, "h264_nvenc");
    assert_eq!(nv.driver.as_deref(), Some("nvidia"));

    // Software fallback honours libx265 for Hevc and libsvtav1 for Av1, libx264 otherwise.
    let sw_hevc = select_encoder_backend(
        None,
        " V....D libx265 x265\n V....D libx264 x264\n",
        RecordCodecArg::Hevc,
        None,
    );
    assert_eq!(sw_hevc.backend, HardwareEncoderBackend::SoftwareX264);
    assert_eq!(sw_hevc.ffmpeg_encoder, "libx265");

    let sw_av1 = select_encoder_backend(
        None,
        " V....D libsvtav1 SVT-AV1\n V....D libx264 x264\n",
        RecordCodecArg::Av1,
        None,
    );
    assert_eq!(sw_av1.backend, HardwareEncoderBackend::SoftwareX264);
    assert_eq!(sw_av1.ffmpeg_encoder, "libsvtav1");

    let sw_default = select_encoder_backend(None, " V....D libx264 x264\n", RecordCodecArg::Av1, None);
    assert_eq!(sw_default.backend, HardwareEncoderBackend::SoftwareX264);
    assert_eq!(sw_default.ffmpeg_encoder, "libx264");
}

#[test]
fn select_encoder_strict_vendor_isolation_and_fallback_order() {
    let node = Some(PathBuf::from("/dev/dri/renderD128"));

    // Non-NVIDIA hosts never pick NVENC, even when only NVENC is listed.
    for drv in [Some("xe"), Some("i915"), Some("amdgpu"), Some("nouveau"), None] {
        let sel = select_encoder_backend(
            drv,
            " V....D av1_nvenc NVENC\n V....D h264_nvenc NVENC\n V....D libx264 x264\n",
            RecordCodecArg::Auto,
            node.clone(),
        );
        assert_eq!(sel.backend, HardwareEncoderBackend::SoftwareX264, "driver={drv:?}");
        assert_eq!(sel.ffmpeg_encoder, "libx264");
    }

    // NVIDIA host without NVENC falls back to software, never VA-API.
    let nv_no_nvenc = select_encoder_backend(
        Some("nvidia"),
        " V....D av1_vaapi VAAPI\n V....D libx264 x264\n",
        RecordCodecArg::Auto,
        node.clone(),
    );
    assert_eq!(nv_no_nvenc.backend, HardwareEncoderBackend::SoftwareX264);
    assert_eq!(nv_no_nvenc.ffmpeg_encoder, "libx264");

    // Without a render node, VA-API is skipped even on Intel/AMD.
    let intel_no_node = select_encoder_backend(Some("xe"), MOCK_ENCODERS, RecordCodecArg::Auto, None);
    assert_eq!(intel_no_node.backend, HardwareEncoderBackend::SoftwareX264);

    // VA-API codec downgrade chain: Auto -> hevc_vaapi when av1_vaapi is absent -> h264_vaapi.
    let vaapi_hevc = select_encoder_backend(
        Some("xe"),
        " V....D hevc_vaapi HEVC\n V....D h264_vaapi H264\n",
        RecordCodecArg::Auto,
        node.clone(),
    );
    assert_eq!(vaapi_hevc.ffmpeg_encoder, "hevc_vaapi");

    let vaapi_h264 = select_encoder_backend(
        Some("xe"),
        " V....D h264_vaapi H264\n",
        RecordCodecArg::Av1,
        node.clone(),
    );
    assert_eq!(vaapi_h264.ffmpeg_encoder, "h264_vaapi");

    // Explicit H264 request never picks av1_vaapi / hevc_vaapi.
    let vaapi_only_av1 = select_encoder_backend(
        Some("xe"),
        " V....D av1_vaapi AV1\n V....D libx264 x264\n",
        RecordCodecArg::H264,
        node,
    );
    assert_eq!(vaapi_only_av1.backend, HardwareEncoderBackend::SoftwareX264);
}

#[test]
fn ffmpeg_args_option_injection_protocol_and_source_guards() {
    let mut spec = base_spec(HardwareEncoderBackend::SoftwareX264, "libx264");
    spec.width = 0;
    spec.height = 1;
    spec.fps = 0;
    spec.output_path = PathBuf::from("-weird.mp4");
    spec.include_desktop_audio = true;
    spec.include_microphone = true;
    spec.desktop_audio_source = "-bad-src".to_string();
    spec.microphone_source = UNICODE_WS_18.iter().collect::<String>();

    let args = build_ffmpeg_record_args(&spec);
    assert!(args.windows(2).any(|w| w == ["-s", "2x2"]));
    assert!(args.windows(2).any(|w| w == ["-framerate", "1"]));
    assert_eq!(args.last().map(String::as_str), Some("./-weird.mp4"));
    assert!(args.iter().any(|a| a == "@DEFAULT_MONITOR@"));
    assert!(args.iter().any(|a| a == "@DEFAULT_SOURCE@"));

    // fps clamped to 240 even on u32::MAX.
    spec.fps = u32::MAX;
    assert!(build_ffmpeg_record_args(&spec).windows(2).any(|w| w == ["-framerate", "240"]));

    // Protocol prefixes before `/` or `?` are neutralized with `./`.
    for evil in ["file:out.mp4", "pipe:1", "http://example/x.mp4", "concat:a|b"] {
        spec.output_path = PathBuf::from(evil);
        let a = build_ffmpeg_record_args(&spec);
        assert_eq!(a.last().map(String::as_str), Some(format!("./{evil}").as_str()));
    }
    // Colon after `/` is a normal path component and stays unmodified.
    spec.output_path = PathBuf::from("dir/2026:01:01.mp4");
    assert_eq!(
        build_ffmpeg_record_args(&spec).last().map(String::as_str),
        Some("dir/2026:01:01.mp4")
    );

    // All 65 C0/DEL/C1 control chars and all 17 canonical Bidi/invisible format chars
    // in pulse sources (both desktop monitor and microphone) must fall back safely.
    spec.microphone_source = "valid_mic".to_string();
    for ch in all_control_chars_65() {
        let injected = format!("sink{ch}evil");
        spec.desktop_audio_source = injected.clone();
        let a = build_ffmpeg_record_args(&spec);
        assert!(
            a.iter().any(|x| x == "@DEFAULT_MONITOR@"),
            "control U+{:04X} was not neutralized in desktop source",
            ch as u32
        );
        assert!(!a.iter().any(|x| x == &injected));
    }
    assert_eq!(crate::sanitize::BIDI_ALL_17.chars().count(), 17);
    for ch in crate::sanitize::BIDI_ALL_17.chars() {
        let injected = format!("sink{ch}name");
        spec.desktop_audio_source = injected.clone();
        let a = build_ffmpeg_record_args(&spec);
        assert!(
            a.iter().any(|x| x == "@DEFAULT_MONITOR@"),
            "bidi/format U+{:04X} was not neutralized in desktop source",
            ch as u32
        );
        assert!(!a.iter().any(|x| x == &injected));
    }
    spec.desktop_audio_source = "alsa_output.monitor".to_string();
    spec.microphone_source = "mic\u{202E}evil".to_string();
    let mic_args = build_ffmpeg_record_args(&spec);
    assert!(mic_args.iter().any(|x| x == "alsa_output.monitor"));
    assert!(mic_args.iter().any(|x| x == "@DEFAULT_SOURCE@"));
    assert!(!mic_args.iter().any(|x| x == "mic\u{202E}evil"));
    spec.microphone_source = "mic\x1B[31mevil".to_string();
    let mic_ctrl_args = build_ffmpeg_record_args(&spec);
    assert!(mic_ctrl_args.iter().any(|x| x == "@DEFAULT_SOURCE@"));
    assert!(!mic_ctrl_args.iter().any(|x| x == "mic\x1B[31mevil"));
}

#[test]
fn builds_ffmpeg_args_for_vaapi_nvenc_software_and_audio_modes() {
    // VA-API with dual audio.
    let mut vaapi = base_spec(HardwareEncoderBackend::Vaapi, "av1_vaapi");
    vaapi.width = 1920;
    vaapi.height = 1080;
    vaapi.include_desktop_audio = true;
    vaapi.include_microphone = true;
    vaapi.desktop_audio_source = "@DEFAULT_MONITOR@".to_string();
    vaapi.microphone_source = "@DEFAULT_SOURCE@".to_string();
    let args = build_ffmpeg_record_args(&vaapi);
    assert!(args.windows(2).any(|w| w == ["-vaapi_device", "/dev/dri/renderD128"]));
    assert!(args.windows(2).any(|w| w == ["-pix_fmt", "bgr0"]));
    assert!(args.iter().any(|a| a.contains("amix=inputs=2")));
    assert!(args.windows(2).any(|w| w == ["-movflags", "+faststart"]));
    assert!(args.windows(2).any(|w| w == ["-qp", "20"]));

    // VA-API with render_node = None omits -vaapi_device.
    vaapi.selection.render_node = None;
    assert!(!build_ffmpeg_record_args(&vaapi).iter().any(|a| a == "-vaapi_device"));

    // NVENC with desktop audio only: single map, no amix, -preset p4 -cq 20.
    let mut nv = base_spec(HardwareEncoderBackend::Nvenc, "h264_nvenc");
    nv.include_desktop_audio = true;
    nv.desktop_audio_source = "my_monitor".to_string();
    let nv_args = build_ffmpeg_record_args(&nv);
    assert!(nv_args.windows(2).any(|w| w == ["-preset", "p4"]));
    assert!(nv_args.windows(2).any(|w| w == ["-cq", "20"]));
    assert!(!nv_args.iter().any(|a| a == "-vaapi_device"));
    assert!(!nv_args.iter().any(|a| a.contains("amix=")));
    assert!(nv_args.windows(2).any(|w| w == ["-map", "1:a"]));
    assert!(nv_args.windows(2).any(|w| w == ["-c:a", "aac"]));

    // Software libsvtav1 omits libx264/libx265 -preset/-crf flags; no audio omits -c:a.
    let sw_av1 = base_spec(HardwareEncoderBackend::SoftwareX264, "libsvtav1");
    let sw_args = build_ffmpeg_record_args(&sw_av1);
    assert!(!sw_args.iter().any(|a| a == "-preset"));
    assert!(!sw_args.iter().any(|a| a == "-crf"));
    assert!(!sw_args.iter().any(|a| a == "-c:a"));

    // Software libx265 includes -preset veryfast -crf 22.
    let sw_hevc = base_spec(HardwareEncoderBackend::SoftwareX264, "libx265");
    let hevc_args = build_ffmpeg_record_args(&sw_hevc);
    assert!(hevc_args.windows(2).any(|w| w == ["-preset", "veryfast"]));
    assert!(hevc_args.windows(2).any(|w| w == ["-crf", "22"]));
}

#[test]
fn drain_stream_tail_bounded_handles_large_zero_exact_eintr_and_errors() {
    let sentinel = b"END-SENTINEL-OK";
    let mut payload = vec![b'x'; 160 * 1024];
    payload.extend_from_slice(sentinel);
    let max_bytes = 64 * 1024;
    let drained = drain_stream_tail_bounded(io::Cursor::new(&payload), max_bytes);
    assert_eq!(drained.len(), max_bytes);
    assert!(drained.ends_with(sentinel));

    // max_bytes == 0 drains completely and returns empty Vec.
    assert!(drain_stream_tail_bounded(io::Cursor::new(&payload), 0).is_empty());

    // Exact boundary and smaller-than-max.
    assert_eq!(drain_stream_tail_bounded(io::Cursor::new(b"abcde"), 5), b"abcde");
    assert_eq!(drain_stream_tail_bounded(io::Cursor::new(b"abc"), 10), b"abc");

    // Single chunk larger than max_bytes keeps exact trailing bytes.
    assert_eq!(
        drain_stream_tail_bounded(io::Cursor::new(b"0123456789"), 4),
        b"6789"
    );

    // Retries EINTR and stops cleanly on non-Interrupted I/O errors.
    struct FlakyReader {
        step: u8,
    }
    impl Read for FlakyReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.step += 1;
            match self.step {
                1 => {
                    buf[..3].copy_from_slice(b"foo");
                    Ok(3)
                }
                2 => Err(io::Error::new(io::ErrorKind::Interrupted, "retry")),
                3 => {
                    buf[..3].copy_from_slice(b"bar");
                    Ok(3)
                }
                _ => Err(io::Error::new(io::ErrorKind::BrokenPipe, "eof")),
            }
        }
    }
    assert_eq!(drain_stream_tail_bounded(FlakyReader { step: 0 }, 16), b"foobar");
}

#[test]
fn wait_child_bounded_handles_success_failure_and_timeout() {
    let mut ok_child = Command::new("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn true");
    let status = wait_child_bounded(&mut ok_child, Duration::from_secs(2), "test-true").unwrap();
    assert!(status.success());

    let mut fail_child = Command::new("false")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn false");
    let status = wait_child_bounded(&mut fail_child, Duration::from_secs(2), "test-false").unwrap();
    assert!(!status.success());

    let mut child = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .expect("spawn sleep 30");
    let started = Instant::now();
    let res = wait_child_bounded(&mut child, Duration::from_millis(150), "test-sleep");
    assert!(started.elapsed() < Duration::from_secs(2));
    match res {
        Err(CaptureError::CommandFailed(msg)) => assert!(msg.contains("timed out"), "{msg}"),
        other => panic!("expected timeout error, got {other:?}"),
    }
}

#[test]
fn recorder_env_guards_and_path_lookup_reject_dot_segments() {
    use super::super::{is_safe_abs_env_path, is_safe_display, is_safe_ffmpeg_env, is_safe_wayland_display};
    use super::process_utils::resolve_bin_in_path_env;

    for good in ["/run/user/1000", "/usr/bin", "/opt/a..b/c", "/.config/app"] {
        let os = OsStr::new(good);
        assert!(is_safe_abs_env_path(os), "expected safe abs path: {good}");
        assert!(is_safe_wayland_display(os), "expected safe wayland display: {good}");
        assert!(is_safe_display(os), "expected safe display: {good}");
    }
    for bad in ["", "rel/dir", "/a/./b", "/./x", "/a/.", "/a/../b", "/..", "/a/b/.."] {
        let os = OsStr::new(bad);
        assert!(!is_safe_abs_env_path(os), "expected rejected abs path: {bad:?}");
        assert!(!is_safe_wayland_display(os), "expected rejected wayland display: {bad:?}");
    }
    for bad_remote in ["", "/a/./b", "/./x", "/a/.", "/a/../b", "/..", "/a/b/..", ".", "..", "./pipewire-0", "a/./b"] {
        assert!(!is_safe_ffmpeg_env("PIPEWIRE_REMOTE", OsStr::new(bad_remote)), "expected rejected remote: {bad_remote:?}");
    }
    for bad_abs in ["/a/./b", "/a/../b", "/."] {
        assert!(!is_safe_display(OsStr::new(bad_abs)), "expected rejected display: {bad_abs:?}");
    }
    assert!(is_safe_ffmpeg_env("PIPEWIRE_REMOTE", OsStr::new("pipewire-0")));
    assert!(is_safe_wayland_display(OsStr::new("wayland-0")));
    assert!(!is_safe_wayland_display(OsStr::new(".")));
    assert!(!is_safe_wayland_display(OsStr::new("..")));

    let tmp = TempDir::new("dot-path");
    let bin_dir = tmp.path.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let fake = bin_dir.join("fake-ffmpeg");
    fs::write(&fake, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();

    let dot_sub = format!("{}/./bin", tmp.path.display());
    let dotdot_sub = format!("{}/bin/../bin", tmp.path.display());
    let dot_end = format!("{}/.", tmp.path.display());
    let bad_only = format!("{dot_sub}:{dotdot_sub}:{dot_end}");
    assert_eq!(resolve_bin_in_path_env("fake-ffmpeg", OsStr::new(&bad_only)), None);
    let mixed = format!("{dot_sub}:{dotdot_sub}:{}", bin_dir.display());
    assert_eq!(resolve_bin_in_path_env("fake-ffmpeg", OsStr::new(&mixed)), Some(fake));
    let dotdot_name = bin_dir.join("foo..bar");
    fs::write(&dotdot_name, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&dotdot_name, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(resolve_bin_in_path_env("foo..bar", OsStr::new(&mixed)), Some(dotdot_name));
    assert_eq!(resolve_bin_in_path_env(".", OsStr::new(&mixed)), None);
    assert_eq!(resolve_bin_in_path_env("..", OsStr::new(&mixed)), None);
}
