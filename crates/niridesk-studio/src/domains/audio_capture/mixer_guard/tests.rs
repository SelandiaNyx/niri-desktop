//! Unit tests for `mixer_guard/` formatting helpers and single-language copy purity.

use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioGuardStatus, UsbAudioSinkGuardInfo};

use super::formatters::{
    format_audio_guard_badge, format_audio_guard_hw_summary, format_quantum_caption,
    format_quantum_choice_label, format_quantum_short_label, format_stream_count,
};

#[test]
fn audio_formatting_works_in_both_locales() {
    assert_eq!(format_stream_count(0, UiLocale::ZhCn), "0 个活动音频流");
    assert_eq!(format_stream_count(3, UiLocale::EnUs), "3 Active Streams");

    assert_eq!(
        format_quantum_choice_label(None, 48000, UiLocale::ZhCn),
        "自动适应"
    );
    assert_eq!(
        format_quantum_choice_label(None, 48000, UiLocale::EnUs),
        "Automatic"
    );
    assert_eq!(
        format_quantum_choice_label(Some(256), 48000, UiLocale::EnUs),
        "256 (5.3ms Ultra-Low)"
    );
    assert_eq!(
        format_quantum_choice_label(Some(512), 48000, UiLocale::ZhCn),
        "512 (10.7ms 均衡)"
    );
    assert_eq!(
        format_quantum_choice_label(Some(1024), 48000, UiLocale::ZhCn),
        "1024 (21.3ms 节能)"
    );

    assert_eq!(format_quantum_short_label(None, UiLocale::ZhCn), "自动");
    assert_eq!(format_quantum_short_label(None, UiLocale::EnUs), "Auto");
    assert_eq!(format_quantum_short_label(Some(512), UiLocale::EnUs), "512");
    assert_eq!(
        format_quantum_caption(512, 48000, UiLocale::ZhCn),
        "当前 512 帧 · 48000 Hz · 延迟 10.7ms"
    );
    assert_eq!(
        format_quantum_caption(1024, 48000, UiLocale::EnUs),
        "Now 1024 frames · 48000 Hz · 21.3ms latency"
    );
    // Zero sample rate must never divide by zero.
    assert!(format_quantum_caption(256, 0, UiLocale::EnUs).contains("256000.0ms"));
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        assert_eq!(
            niridesk_design::validate_single_language_copy(
                d_loc,
                &format_quantum_caption(512, 48000, loc)
            ),
            Ok(())
        );
    }
}

#[test]
fn audio_guard_badges_and_hw_summary_pass_single_language_copy() {
    let empty = AudioGuardStatus {
        wireplumber_guard_installed: false,
        pulse_wine_guard_installed: false,
        wireplumber_conf_path: PathBuf::from("/tmp/wp.conf"),
        pipewire_pulse_conf_path: PathBuf::from("/tmp/pw.conf"),
        high_rate_usb_sinks: Vec::new(),
        total_usb_xruns: 0,
    };
    assert_eq!(format_audio_guard_hw_summary(&empty, UiLocale::ZhCn), None);
    assert_eq!(format_audio_guard_hw_summary(&empty, UiLocale::EnUs), None);

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };
        for (wp, pulse, underbuf) in [
            (false, false, false),
            (true, true, false),
            (false, false, true),
        ] {
            let st = AudioGuardStatus {
                wireplumber_guard_installed: wp,
                pulse_wine_guard_installed: pulse,
                wireplumber_conf_path: PathBuf::from("/tmp/wp.conf"),
                pipewire_pulse_conf_path: PathBuf::from("/tmp/pw.conf"),
                high_rate_usb_sinks: if underbuf {
                    vec![UsbAudioSinkGuardInfo {
                        node_name: "alsa_output.usb-Test-00.analog-stereo".into(),
                        display_name: "Test USB DAC".into(),
                        hardware_rate_hz: 192_000,
                        current_headroom: 512,
                        current_period_size: 512,
                        recommended_headroom: 2048,
                        recommended_period_size: 1024,
                        xrun_errors: 10,
                    }]
                } else {
                    Vec::new()
                },
                total_usb_xruns: if underbuf { 10 } else { 0 },
            };
            let (_kind, txt) = format_audio_guard_badge(&st, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, txt),
                Ok(())
            );
            if underbuf {
                let summary =
                    format_audio_guard_hw_summary(&st, loc).expect("hw summary for USB DAC");
                assert!(summary.contains("192 kHz"));
                assert!(summary.contains("10"));
                assert!(summary.contains("ms"));
            }
        }
    }
}
