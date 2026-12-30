//! Fixed protocol-1 discriminants for two independent extensions. A display
//! layout must never decode as a start or stop, including after refactoring.

use crate::*;
use protocol::{WallpaperIntent, WallpaperPresentation};

#[test]
fn media_controls_append_after_the_reviewed_rail() {
    for (id, request) in [
        (
            69u32,
            DaemonRequest::ReloadRailLayoutReviewed { revision: [3; 32] },
        ),
        (70, DaemonRequest::GetScreenRecording),
        (
            71,
            DaemonRequest::SetScreenRecording {
                active: true,
                revision: [9; 16],
                settings: Some([7; 32]),
            },
        ),
        (
            71,
            DaemonRequest::SetScreenRecording {
                active: false,
                revision: [9; 16],
                settings: None,
            },
        ),
        (
            72,
            DaemonRequest::WallpaperReviewed {
                revision: [34; 32],
                intent: WallpaperIntent::Layout {
                    outputs: vec!["virtual-one".into(), "virtual-two".into()],
                },
            },
        ),
        (
            72,
            DaemonRequest::WallpaperReviewed {
                revision: [35; 32],
                intent: WallpaperIntent::Preferences,
            },
        ),
        (
            72,
            DaemonRequest::WallpaperReviewed {
                revision: [36; 32],
                intent: WallpaperIntent::Next,
            },
        ),
    ] {
        for codec in [WireCodec::Bincode, WireCodec::Json] {
            let bytes = encode_frame_to_vec(codec, &request).unwrap();
            if codec == WireCodec::Bincode {
                assert_eq!(&bytes[8..12], &id.to_le_bytes());
            }
            let (decoded, format, used) = decode_frame_from_slice::<DaemonRequest>(&bytes).unwrap();
            assert_eq!(decoded, request);
            assert_eq!(format, codec);
            assert_eq!(used, bytes.len());
            assert!(decode_frame_from_slice::<DaemonRequest>(&bytes[..bytes.len() - 1]).is_err());
        }
    }
}

#[test]
fn recording_and_wallpaper_receipts_have_separate_ordinals() {
    for (id, reply) in [
        (
            15u32,
            DaemonResponse::RailLayoutLoaded { revision: [44; 32] },
        ),
        (
            16,
            DaemonResponse::ScreenRecording {
                active: false,
                revision: [21; 16],
                output_path: "sample.mp4".into(),
                duration_ms: 632,
                file_size_bytes: 8132,
            },
        ),
        (
            17,
            DaemonResponse::WallpaperApplied {
                requested: [5; 32],
                current: [6; 32],
                presentation: WallpaperPresentation::Independent {
                    active: 1,
                    offline: 1,
                },
            },
        ),
    ] {
        for codec in [WireCodec::Bincode, WireCodec::Json] {
            let bytes = encode_frame_to_vec(codec, &reply).unwrap();
            if codec == WireCodec::Bincode {
                assert_eq!(&bytes[8..12], &id.to_le_bytes());
            }
            assert_eq!(
                decode_frame_from_slice::<DaemonResponse>(&bytes).unwrap().0,
                reply
            );
        }
    }
}
