//! Wallpaper color-field sampling bridge for `niridesk-wallpaperd`.
//!
//! ## What This Module Owns
//! - Static image extraction delegating directly to the shared
//!   [`niridesk_design::extract_or_load_cached_color_field`] helper (`$XDG_CACHE_HOME/niridesk/color-cache/<sha256>_v1.json`)
//!   so `niridesk-wallpaperd` and `niridesk-shell` share one single extraction & SHA-256 cache path.
//! - Video first-frame `64×36` RGBA8 buffer conversion (`sample_video_rgba_color_field`) and
//!   compact NDJSON [`WallpaperEvent::ColorFieldUpdated`] payload encoding (integer permille fields
//!   preserving `Eq` on `WallpaperEvent`).
//!
//! ## What This Module Does NOT Own
//! - GLES FBO blitting or `glReadPixels` (`renderer/`).
//! - Theme solving or CSS generation (`niridesk-design` / `niridesk-shell`).
//!
//! ## Performance & Safety Boundaries
//! - Static images hit the SHA-256 disk cache in `<0.1 ms`; videos sample strictly ONCE on first
//!   rendered frame per media switch (`0%` steady-state CPU/GPU overhead thereafter).

use std::path::Path;

use niridesk_design::{
    ColorFieldFrame, SAMPLE_HEIGHT, SAMPLE_WIDTH, default_color_cache_dir,
    extract_color_field_from_rgba, extract_or_load_cached_color_field,
};

use crate::image_decode::DecodedImage;
use crate::ipc::WallpaperEvent;

/// Extract (or load from shared SHA-256 disk cache) the color field for a decoded static image.
pub fn sample_static_image_color_field(path: &Path, decoded: &DecodedImage) -> ColorFieldFrame {
    let cache_dir = default_color_cache_dir();
    extract_or_load_cached_color_field(cache_dir.as_deref(), path, |_| {
        Some((decoded.rgba.clone(), decoded.width, decoded.height))
    })
    .unwrap_or_else(|| extract_color_field_from_rgba(&decoded.rgba, decoded.width, decoded.height))
}

/// Extract a color field from a GLES `64×36` first-frame RGBA8 readback buffer.
pub fn sample_video_first_frame_color_field(rgba: &[u8]) -> ColorFieldFrame {
    extract_color_field_from_rgba(rgba, SAMPLE_WIDTH as u32, SAMPLE_HEIGHT as u32)
}

/// Encode a [`ColorFieldFrame`] into an NDJSON [`WallpaperEvent::ColorFieldUpdated`] event.
pub fn frame_to_color_field_event(
    output: String,
    path: String,
    frame: &ColorFieldFrame,
    scene_cut: bool,
) -> WallpaperEvent {
    let to_permille = |v: f32| -> u16 {
        if v.is_finite() {
            (v.clamp(0.0, 1.0) * 1000.0).round() as u16
        } else {
            0
        }
    };
    WallpaperEvent::ColorFieldUpdated {
        output,
        path,
        seeds_hex: frame.seeds.iter().map(|c| c.to_hex()).collect(),
        edge_luma_p95_permille: [
            to_permille(frame.edge_luma_p95[0]),
            to_permille(frame.edge_luma_p95[1]),
            to_permille(frame.edge_luma_p95[2]),
            to_permille(frame.edge_luma_p95[3]),
        ],
        mean_luma_permille: to_permille(frame.mean_luma),
        scene_cut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_field_event_roundtrips_json_and_encodes_permille() {
        let mut rgba = vec![0_u8; SAMPLE_WIDTH * SAMPLE_HEIGHT * 4];
        for px in rgba.as_chunks_mut::<4>().0 {
            *px = [0x39, 0xC5, 0xBB, 0xFF];
        }
        let frame = sample_video_first_frame_color_field(&rgba);
        let ev = frame_to_color_field_event(
            "output-1".to_string(),
            "/tmp/video.mp4".to_string(),
            &frame,
            true,
        );
        let json = serde_json::to_string(&ev).expect("serialize");
        let parsed: WallpaperEvent = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, ev);
        match parsed {
            WallpaperEvent::ColorFieldUpdated {
                seeds_hex,
                mean_luma_permille,
                scene_cut,
                ..
            } => {
                assert!(!seeds_hex.is_empty());
                assert!(mean_luma_permille > 350 && mean_luma_permille < 650);
                assert!(scene_cut);
            }
            other => panic!("unexpected event {other:?}"),
        }
    }

    #[test]
    fn frame_to_color_field_event_sanitizes_non_finite_and_out_of_range_luma() {
        let frame = ColorFieldFrame {
            seeds: Vec::new(),
            edge_luma_p95: [f32::NAN, f32::NEG_INFINITY, f32::INFINITY, 1.5],
            mean_luma: -0.25,
            luma_hist: [0.0; 16],
        };
        let ev = frame_to_color_field_event(
            "output-1".to_string(),
            "/tmp/video.mp4".to_string(),
            &frame,
            false,
        );
        match ev {
            WallpaperEvent::ColorFieldUpdated {
                edge_luma_p95_permille,
                mean_luma_permille,
                ..
            } => {
                assert_eq!(edge_luma_p95_permille, [0, 0, 0, 1000]);
                assert_eq!(mean_luma_permille, 0);
            }
            other => panic!("unexpected event {other:?}"),
        }
    }
}
