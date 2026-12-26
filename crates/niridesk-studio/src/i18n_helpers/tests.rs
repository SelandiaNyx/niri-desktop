//! Unit tests for `i18n_helpers` strict single-language formatting and localization.

use niridesk_design::{UiLocale as DesignLocale, validate_single_language_copy};
use niridesk_ipc::{PerfMode, UiLocale};

use super::*;

#[test]
fn bytes_and_perf_mode_copy_stay_strictly_single_language() {
    assert_eq!(format_bytes_compact(512), "512B");
    assert_eq!(format_bytes_compact(2048), "2KiB");
    assert_eq!(format_bytes_compact(512 * 1024 * 1024), "512.0MiB");

    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => DesignLocale::ZhCn,
            UiLocale::EnUs => DesignLocale::EnUs,
        };
        for mode in [
            PerfMode::Eco,
            PerfMode::Balanced,
            PerfMode::Performance,
            PerfMode::Gaming,
        ] {
            let (title, sub, _slug) = perf_mode_copy(mode, loc);
            assert_eq!(validate_single_language_copy(d_loc, title), Ok(()));
            assert_eq!(validate_single_language_copy(d_loc, sub), Ok(()));
        }
    }
}

#[test]
fn dynamic_localizers_sanitize_foreign_prose_and_pass_copy_audit() {
    let tags = vec![
        "Cyberpunk".into(),
        "Anime".into(),
        "UnknownEnglishPhrase".into(),
        "像素".into(),
    ];
    let zh_tags = localize_wallpaper_tags(&tags, UiLocale::ZhCn);
    assert_eq!(zh_tags, "赛博朋克 / 动漫 / 像素");
    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &zh_tags), Ok(()));

    let en_tags = localize_wallpaper_tags(&tags, UiLocale::EnUs);
    assert_eq!(en_tags, "Cyberpunk / Anime / UnknownEnglishPhrase");
    assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &en_tags), Ok(()));

    let zh_dev = localize_audio_device_name("USB Audio Device Sink", false, 0, UiLocale::ZhCn);
    assert_eq!(zh_dev, "USB Audio Device Sink");
    let empty_zh_dev = localize_audio_device_name("  ", false, 0, UiLocale::ZhCn);
    assert_eq!(empty_zh_dev, "音频输出 #1");
    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &empty_zh_dev), Ok(()));

    let en_dev = localize_audio_device_name("未知中文设备", true, 1, UiLocale::EnUs);
    assert_eq!(en_dev, "未知中文设备");
    let empty_en_dev = localize_audio_device_name("", true, 1, UiLocale::EnUs);
    assert_eq!(empty_en_dev, "Audio Input #2");
    assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &empty_en_dev), Ok(()));

    let zh_stream = localize_audio_stream_name("Some Random Player", Some("Track"), Some(42), UiLocale::ZhCn);
    assert_eq!(zh_stream, "Some Random Player — Track");
    let empty_zh_stream = localize_audio_stream_name("", None, Some(42), UiLocale::ZhCn);
    assert_eq!(empty_zh_stream, "音频应用流 (PID 42)");
    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &empty_zh_stream), Ok(()));

    let en_stream = localize_audio_stream_name("本地音乐", None, Some(7), UiLocale::EnUs);
    assert_eq!(en_stream, "本地音乐");
    let empty_en_stream = localize_audio_stream_name("  ", None, Some(7), UiLocale::EnUs);
    assert_eq!(empty_en_stream, "Audio Stream (PID 7)");
    assert_eq!(validate_single_language_copy(DesignLocale::EnUs, &empty_en_stream), Ok(()));

    let zh_ssid = sanitize_external_device_label("MyHomeNetwork", "无线网络", "Wi-Fi", 2, UiLocale::ZhCn);
    assert_eq!(zh_ssid, "MyHomeNetwork");
    let empty_zh_ssid = sanitize_external_device_label("", "无线网络", "Wi-Fi", 2, UiLocale::ZhCn);
    assert_eq!(empty_zh_ssid, "无线网络 #3");
    assert_eq!(validate_single_language_copy(DesignLocale::ZhCn, &empty_zh_ssid), Ok(()));

    assert_eq!(localize_keychord_badge("XF86AudioMute", UiLocale::ZhCn), "静音键");
    assert_eq!(localize_keybind_category("workspaces", UiLocale::ZhCn), "工作区导航");
    assert_eq!(localize_keybind_category("workspaces", UiLocale::EnUs), "Workspaces");
}

#[test]
fn format_bytes_compact_promotes_cleanly_at_rounding_boundaries() {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;
    const TIB: u64 = GIB * 1024;

    // Normal exact values across all supported units.
    assert_eq!(format_bytes_compact(0), "0B");
    assert_eq!(format_bytes_compact(512), "512B");
    assert_eq!(format_bytes_compact(KIB - 1), "1023B");
    assert_eq!(format_bytes_compact(KIB), "1KiB");
    assert_eq!(format_bytes_compact(MIB + MIB / 2), "1.5MiB");
    assert_eq!(format_bytes_compact(2 * GIB), "2.00GiB");
    assert_eq!(format_bytes_compact(TIB + TIB / 4), "1.25TiB");

    // KiB -> MiB rounding boundary (1023.5 KiB rounds to 1024 under ties-to-even).
    assert_eq!(format_bytes_compact(1_048_063), "1023KiB");
    assert_eq!(format_bytes_compact(1_048_064), "1.0MiB");
    assert_eq!(format_bytes_compact(MIB - 1), "1.0MiB");
    assert_eq!(format_bytes_compact(MIB), "1.0MiB");

    // MiB -> GiB rounding boundary (ceil(1023.95 MiB) = 1_073_689_396).
    assert_eq!(format_bytes_compact(1_073_689_395), "1023.9MiB");
    assert_eq!(format_bytes_compact(1_073_689_396), "1.00GiB");
    assert_eq!(format_bytes_compact(GIB - 1), "1.00GiB");
    assert_eq!(format_bytes_compact(GIB), "1.00GiB");

    // GiB -> TiB rounding boundary (ceil(1023.995 GiB) = 1_099_506_259_067).
    assert_eq!(format_bytes_compact(1_099_506_259_066), "1023.99GiB");
    assert_eq!(format_bytes_compact(1_099_506_259_067), "1.00TiB");
    assert_eq!(format_bytes_compact(TIB - 1), "1.00TiB");
    assert_eq!(format_bytes_compact(TIB), "1.00TiB");
}

#[test]
fn fallback_labels_saturate_at_usize_max() {
    let expected = usize::MAX.to_string();
    assert_eq!(
        localize_audio_device_name("", true, usize::MAX, UiLocale::ZhCn),
        format!("音频输入 #{expected}")
    );
    assert_eq!(
        localize_audio_device_name("  ", false, usize::MAX, UiLocale::ZhCn),
        format!("音频输出 #{expected}")
    );
    assert_eq!(
        localize_audio_device_name("", true, usize::MAX, UiLocale::EnUs),
        format!("Audio Input #{expected}")
    );
    assert_eq!(
        localize_audio_device_name("  ", false, usize::MAX, UiLocale::EnUs),
        format!("Audio Output #{expected}")
    );
    assert_eq!(
        sanitize_external_device_label("", "无线网络", "Wi-Fi", usize::MAX, UiLocale::ZhCn),
        format!("无线网络 #{expected}")
    );
    assert_eq!(
        sanitize_external_device_label("", "无线网络", "Wi-Fi", usize::MAX, UiLocale::EnUs),
        format!("Wi-Fi #{expected}")
    );
}
