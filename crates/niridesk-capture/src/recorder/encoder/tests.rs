//! Unit tests for `recorder/encoder/` covering render-node sorting, vendor-strict encoder
//! selection, option-injection guards, bounded pipe draining, and timeout reaping.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::os::unix::process::CommandExt;
use std::time::{Duration, Instant};

use super::*;
use crate::error::CaptureError;

const MOCK_ENCODERS: &str = "\
 V....D av1_nvenc            NVIDIA NVENC av1 encoder (codec av1)
 V....D av1_vaapi            AV1 (VAAPI) (codec av1)
 V....D libx264              libx264 H.264 (codec h264)
 V....D h264_nvenc           NVIDIA NVENC H.264 encoder (codec h264)
 V....D h264_vaapi           H.264/AVC (VAAPI) (codec h264)
 V....D hevc_nvenc           NVIDIA NVENC hevc encoder (codec hevc)
 V....D hevc_vaapi           H.265/HEVC (VAAPI) (codec hevc)
";

#[test]
fn discovers_render_node_dynamically_preferring_boot_vga() {
    let tmp = std::env::temp_dir().join(format!("niridesk-rec-drm-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let dri = tmp.join("dri");
    let sys = tmp.join("drm");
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
    let _ = fs::remove_dir_all(&tmp);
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

    let nv = select_encoder_backend(Some("nvidia"), MOCK_ENCODERS, RecordCodecArg::H264, node);
    assert_eq!(nv.backend, HardwareEncoderBackend::Nvenc);
    assert_eq!(nv.ffmpeg_encoder, "h264_nvenc");

    let sw = select_encoder_backend(
        None,
        " V....D libx264 libx264\n",
        RecordCodecArg::Av1,
        None,
    );
    assert_eq!(sw.backend, HardwareEncoderBackend::SoftwareX264);
    assert_eq!(sw.ffmpeg_encoder, "libx264");
}

#[test]
fn select_encoder_never_picks_nvenc_on_non_nvidia_or_headless_hosts() {
    let intel_no_node = select_encoder_backend(Some("xe"), MOCK_ENCODERS, RecordCodecArg::Auto, None);
    assert_eq!(intel_no_node.backend, HardwareEncoderBackend::SoftwareX264);
    assert_eq!(intel_no_node.ffmpeg_encoder, "libx264");

    let amd_no_vaapi = select_encoder_backend(
        Some("amdgpu"),
        " V....D av1_nvenc NVENC\n V....D h264_nvenc NVENC\n V....D libx264 x264\n",
        RecordCodecArg::Auto,
        Some(PathBuf::from("/dev/dri/renderD128")),
    );
    assert_eq!(amd_no_vaapi.backend, HardwareEncoderBackend::SoftwareX264);

    let headless = select_encoder_backend(None, MOCK_ENCODERS, RecordCodecArg::Auto, None);
    assert_eq!(headless.backend, HardwareEncoderBackend::SoftwareX264);
}

#[test]
fn numeric_render_node_order_and_ffmpeg_option_injection_guards() {
    let tmp = std::env::temp_dir().join(format!("niridesk-rec-num-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    let dri = tmp.join("dri");
    let sys = tmp.join("drm");
    fs::create_dir_all(&dri).unwrap();
    fs::create_dir_all(sys.join("renderD99/device")).unwrap();
    fs::create_dir_all(sys.join("renderD128/device")).unwrap();
    fs::write(dri.join("renderD128"), "").unwrap();
    fs::write(dri.join("renderD99"), "").unwrap();
    fs::write(sys.join("renderD99/device/uevent"), "DRIVER=i915\n").unwrap();
    fs::write(sys.join("renderD128/device/uevent"), "DRIVER=amdgpu\n").unwrap();

    let found = discover_render_node_in(&dri, &sys).expect("render node");
    assert_eq!(found.0, dri.join("renderD99"));
    assert_eq!(found.1.as_deref(), Some("i915"));
    let _ = fs::remove_dir_all(&tmp);

    let spec = FfmpegRecordSpec {
        width: 1280,
        height: 720,
        fps: 60,
        output_path: PathBuf::from("-weird.mp4"),
        selection: EncoderSelection {
            backend: HardwareEncoderBackend::SoftwareX264,
            ffmpeg_encoder: "libx264".to_string(),
            render_node: None,
            driver: None,
            requested_codec: RecordCodecArg::H264,
        },
        include_desktop_audio: true,
        include_microphone: true,
        desktop_audio_source: "-bad-src".to_string(),
        microphone_source: "   ".to_string(),
    };
    let args = build_ffmpeg_record_args(&spec);
    assert_eq!(args.last().map(String::as_str), Some("./-weird.mp4"));
    assert!(args.iter().any(|a| a == "@DEFAULT_MONITOR@"));
    assert!(args.iter().any(|a| a == "@DEFAULT_SOURCE@"));
}

#[test]
fn builds_ffmpeg_args_with_dual_audio_amix_and_vaapi_device() {
    let spec = FfmpegRecordSpec {
        width: 1920,
        height: 1080,
        fps: 60,
        output_path: PathBuf::from("/tmp/out.mp4"),
        selection: EncoderSelection {
            backend: HardwareEncoderBackend::Vaapi,
            ffmpeg_encoder: "av1_vaapi".to_string(),
            render_node: Some(PathBuf::from("/dev/dri/renderD128")),
            driver: Some("xe".to_string()),
            requested_codec: RecordCodecArg::Av1,
        },
        include_desktop_audio: true,
        include_microphone: true,
        desktop_audio_source: "@DEFAULT_MONITOR@".to_string(),
        microphone_source: "@DEFAULT_SOURCE@".to_string(),
    };
    let args = build_ffmpeg_record_args(&spec);
    assert!(
        args.windows(2)
            .any(|w| w == ["-vaapi_device", "/dev/dri/renderD128"])
    );
    assert!(args.windows(2).any(|w| w == ["-pix_fmt", "bgr0"]));
    assert!(args.iter().any(|a| a.contains("amix=inputs=2")));
    assert!(args.windows(2).any(|w| w == ["-movflags", "+faststart"]));
    assert_eq!(args.last().map(String::as_str), Some("/tmp/out.mp4"));
}

#[test]
fn drain_stream_tail_bounded_drains_large_stream_and_keeps_tail() {
    let sentinel = b"END-SENTINEL-OK";
    let mut payload = vec![b'x'; 160 * 1024];
    payload.extend_from_slice(sentinel);
    let max_bytes = 64 * 1024;
    let drained = drain_stream_tail_bounded(std::io::Cursor::new(&payload), max_bytes);
    assert_eq!(drained.len(), max_bytes);
    assert!(drained.ends_with(sentinel));
}

#[test]
fn wait_child_bounded_kills_hung_process_group_on_timeout() {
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
