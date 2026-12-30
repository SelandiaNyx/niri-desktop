//! Test candidate ordering without starting FFmpeg or enumerating the host.
//! The one real blank encoder fixture is called only by the private portal gate.

use super::*;
use crate::recorder::{RecordCodecArg, discover_render_node_in};
use niridesk_fs::transaction::PrivateStage;
use std::fs;

const BUILD: &str = " V..... av1_vaapi\n V..... hevc_vaapi\n V..... h264_vaapi\n V..... h264_nvenc\n V..... libx264\n";

fn spec(encoders: &str, codec: RecordCodecArg) -> FfmpegRecordSpec {
    FfmpegRecordSpec {
        width: 320,
        height: 240,
        fps: 25,
        output_path: "/proc/self/fd/1".into(),
        selection: select_encoder_backend(
            Some("testdriver"),
            encoders,
            codec,
            Some("/nonexistent/renderD42".into()),
        ),
        include_desktop_audio: true,
        include_microphone: true,
        desktop_audio_source: "unused".into(),
        microphone_source: "unused".into(),
    }
}

#[test]
fn removes_only_failed_codec_and_remains_on_reviewed_node() {
    let mut s = spec(BUILD, RecordCodecArg::Auto);
    let mut attempts = Vec::new();
    select(&mut s, BUILD, |probe| {
        attempts.push(probe.selection.ffmpeg_encoder.clone());
        assert_eq!(
            probe.selection.render_node.as_deref(),
            Some(std::path::Path::new("/nonexistent/renderD42"))
        );
        Ok(attempts.len() == 2)
    })
    .unwrap();
    assert_eq!(attempts, ["av1_vaapi", "hevc_vaapi"]);
    assert_eq!(s.selection.ffmpeg_encoder, "hevc_vaapi");
    assert!(s.include_microphone && s.include_desktop_audio);
}

#[test]
fn three_rejections_fall_back_without_crossing_devices() {
    let mut s = spec(BUILD, RecordCodecArg::Auto);
    let mut count = 0;
    select(&mut s, BUILD, |probe| {
        assert_eq!(probe.selection.backend, HardwareEncoderBackend::Vaapi);
        count += 1;
        Ok(false)
    })
    .unwrap();
    assert_eq!(count, 3);
    assert_eq!(label(&s.selection), "software_x264");
    assert_eq!(s.selection.render_node, None);
    for (codec, enc, expected) in [
        (RecordCodecArg::Av1, "libsvtav1", "software_av1"),
        (RecordCodecArg::Hevc, "libx265", "software_x265"),
        (RecordCodecArg::Auto, "libx265", "software_x265"),
    ] {
        let build = format!(" V..... {enc}");
        let mut s = spec(&build, codec);
        select(&mut s, &build, |_| panic!("software started in dry run")).unwrap();
        assert_eq!(label(&s.selection), expected);
    }
}

#[test]
fn no_encoder_and_explicit_cancellation_do_not_continue() {
    let mut no = spec(" V..... libx264-extra", RecordCodecArg::H264);
    assert!(select(&mut no, " V..... libx264-extra", |_| Ok(false)).is_err());
    let mut s = spec(BUILD, RecordCodecArg::Auto);
    assert!(matches!(
        select(&mut s, BUILD, |_| Err(CaptureError::Cancelled)),
        Err(CaptureError::Cancelled)
    ));
    assert_eq!(s.selection.ffmpeg_encoder, "av1_vaapi");
}

#[test]
fn ignores_non_numeric_nodes_and_suspended_adapters() {
    let tmp = PrivateStage::in_runtime("encoder-pm").unwrap();
    let dri = tmp.path().join("dri");
    let sys = tmp.path().join("drm");
    fs::create_dir(&dri).unwrap();
    for (name, driver, state, boot) in [
        ("renderD+1", "nvidia", "active", "1"),
        ("renderD2", "nvidia", "suspended", "1"),
        ("renderD3", "nvidia", "active", "0"),
        ("renderD4", "amdgpu", "suspending", "0"),
    ] {
        fs::write(dri.join(name), "").unwrap();
        let device = sys.join(name).join("device");
        fs::create_dir_all(device.join("power")).unwrap();
        fs::write(device.join("power/runtime_status"), state).unwrap();
        fs::write(device.join("boot_vga"), boot).unwrap();
        fs::write(device.join("uevent"), format!("DRIVER={driver}")).unwrap();
    }
    // NVENC cannot unambiguously target the awake adapter here.
    assert!(discover_render_node_in(&dri, &sys).is_none());
    fs::write(sys.join("renderD3/device/uevent"), "DRIVER=nouveau").unwrap();
    assert_eq!(
        discover_render_node_in(&dri, &sys).unwrap().0,
        dri.join("renderD3")
    );
}

pub(in crate::recorder) fn real_blank_frame() {
    let mut s = spec(BUILD, RecordCodecArg::Auto);
    // No real audio source or DRM device is visible inside this gate.
    // An advertised but unusable adapter must yield a valid software movie.
    choose(&mut s, BUILD, false).unwrap();
    assert_eq!(label(&s.selection), "software_x264");
    sample(&s, Duration::from_secs(4), false).unwrap();
}
