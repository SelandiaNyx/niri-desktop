//! Unit tests for `devices_profiles`: strict single-language audit of card count badges,
//! localized profile labels (Bluetooth codecs, HDMI/DP, optical, analog), and echo-cancel badges.

use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardBus, AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, BluetoothCodecKind,
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus,
};

use super::card_profiles::{format_card_count_badge, localize_card_profile_label};
use super::echo_cancel::{format_easyeffects_badge, format_echo_cancel_badge};

#[test]
fn card_profile_labels_and_badges_pass_single_language_audit() {
    for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
        let d_loc = match loc {
            UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
            UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
        };

        for (pactl_ok, pw_ok, bt) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, true, true),
        ] {
            let probe = AudioCardsProbe {
                pactl_available: pactl_ok,
                pipewire_online: pw_ok,
                cards: if pw_ok && bt {
                    vec![AudioCardInfo {
                        index: 1,
                        name: "bluez_card.11_22_33_44_55_66".into(),
                        description: "Test BT".into(),
                        driver: "bluez5".into(),
                        bus: AudioCardBus::Bluetooth,
                        bus_raw: Some("bluetooth".into()),
                        icon_name: None,
                        active_profile: Some("a2dp-sink-ldac".into()),
                        bluetooth_address: Some("11:22:33:44:55:66".into()),
                        profiles: vec![],
                    }]
                } else {
                    vec![]
                },
                error: None,
            };
            let (_k, txt) = format_card_count_badge(&probe, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, &txt),
                Ok(()),
                "badge failed: {txt:?}"
            );
        }

        let sample_profiles = [
            ("off", None),
            ("pro-audio", None),
            ("a2dp-sink-ldac", Some(BluetoothCodecKind::Ldac)),
            ("a2dp-sink-aptx_hd", Some(BluetoothCodecKind::AptxHd)),
            ("a2dp-sink-aptx", Some(BluetoothCodecKind::Aptx)),
            ("a2dp-sink-aac", Some(BluetoothCodecKind::Aac)),
            ("a2dp-sink-sbc_xq", Some(BluetoothCodecKind::SbcXq)),
            ("a2dp-sink-sbc", Some(BluetoothCodecKind::Sbc)),
            ("headset-head-unit", Some(BluetoothCodecKind::HeadsetUnit)),
            ("output:hdmi-stereo", None),
            ("output:hdmi-surround71-extra1", None),
            ("output:analog-stereo+input:analog-stereo", None),
            ("output:iec958-ac3-surround-51", None),
        ];
        for (name, codec) in sample_profiles {
            let p = AudioCardProfileInfo {
                name: name.into(),
                description: name.into(),
                sinks: 1,
                sources: 0,
                priority: 100,
                available: true,
                active: false,
                bluetooth_codec: codec,
            };
            let (txt, is_user) = localize_card_profile_label(&p, loc);
            assert!(!is_user, "expected known profile {name} to be localized");
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, &txt),
                Ok(()),
                "profile label failed ({loc}): {txt:?}"
            );
        }

        for (installed, active, mod_ok) in [
            (false, false, false),
            (false, false, true),
            (true, false, true),
            (true, true, true),
        ] {
            let st = EchoCancelStatus {
                conf_installed: installed,
                conf_path: PathBuf::from("/tmp/52-niridesk-echo-cancel.conf"),
                module_available: mod_ok,
                webrtc_aec_available: mod_ok,
                runtime_node_active: active,
                options: EchoCancelOptions::default(),
                easyeffects: EasyEffectsStatus {
                    installed: true,
                    binary_path: Some(PathBuf::from("/usr/bin/easyeffects")),
                    flatpak_installed: false,
                    running: active,
                },
            };
            let (_ek, etxt) = format_echo_cancel_badge(&st, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, etxt),
                Ok(())
            );
            let (_eek, eetxt) = format_easyeffects_badge(&st.easyeffects, loc);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, eetxt),
                Ok(())
            );
        }
    }
}
