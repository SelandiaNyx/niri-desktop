//! Unit tests for Domain 2 (`wallpapers/`): LRU cache, backend badges, grayscale expansion,
//! and rotation-aware primary output resolution.

use niridesk_ipc::UiLocale;
use niridesk_sys::{NiriLogicalOutput, NiriOutput, NiriOutputMode, WallpaperBackendsInstalled};

use super::helpers::{expand_grayscale_thumb_to_rgba, resolve_primary_output_info};
use super::{BoundedLruCache, format_wallpaper_backend_badge};
use crate::domains::BadgeKind;

#[test]
fn bounded_lru_cache_evicts_oldest_and_promotes_hits() {
    let mut cache: BoundedLruCache<&'static str, usize> = BoundedLruCache::new(3);
    cache.insert("a", 1);
    cache.insert("b", 2);
    cache.insert("c", 3);
    assert_eq!(cache.len(), 3);

    // Promote "a" so "b" becomes least recently used.
    assert_eq!(cache.get(&"a"), Some(1));
    cache.insert("d", 4);
    assert_eq!(cache.len(), 3);
    assert_eq!(cache.get(&"b"), None);
    assert_eq!(cache.get(&"a"), Some(1));
    assert_eq!(cache.get(&"c"), Some(3));
    assert_eq!(cache.get(&"d"), Some(4));
}

#[test]
fn wallpaperd_backend_badges_pass_i18n_and_retire_aur_prompts() {
    let cases = [
        (
            WallpaperBackendsInstalled {
                niridesk_wallpaperd: true,
                niridesk_capture: true,
                mpvpaper: false,
                linux_wallpaperengine: false,
                ffmpeg: true,
            },
            BadgeKind::Ok,
        ),
        (
            WallpaperBackendsInstalled {
                niridesk_wallpaperd: false,
                niridesk_capture: false,
                mpvpaper: true,
                linux_wallpaperengine: false,
                ffmpeg: false,
            },
            BadgeKind::Warn,
        ),
        (WallpaperBackendsInstalled::default(), BadgeKind::Warn),
    ];

    for (backends, expected_kind) in cases {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };
            let (kind, text, tip) = format_wallpaper_backend_badge(backends, loc);
            assert_eq!(kind, expected_kind);
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, text),
                Ok(())
            );
            assert_eq!(
                niridesk_design::validate_single_language_copy(d_loc, tip),
                Ok(())
            );
            assert!(!text.contains("paru") && !tip.contains("linux-wallpaperengine-git"));
        }
    }
}

#[test]
fn grayscale_thumb_expansion_and_primary_output_rotation_work_safely() {
    // 1-channel grayscale with rowstride padding (2x2, stride 4)
    assert_eq!(
        expand_grayscale_thumb_to_rgba(&[10, 200, 0, 0, 50, 255, 0, 0], 2, 2, 1, 4),
        Some(vec![
            10, 10, 10, 255, 200, 200, 200, 255, 50, 50, 50, 255, 255, 255, 255, 255,
        ])
    );
    // 2-channel gray+alpha (2x1)
    assert_eq!(
        expand_grayscale_thumb_to_rgba(&[42, 128, 250, 0], 2, 1, 2, 4),
        Some(vec![42, 42, 42, 128, 250, 250, 250, 0])
    );
    assert_eq!(expand_grayscale_thumb_to_rgba(&[1, 2, 3], 1, 1, 3, 3), None);
    assert_eq!(expand_grayscale_thumb_to_rgba(&[1], 2, 1, 1, 1), None);

    let mut out = NiriOutput {
        name: "TEST-1".to_string(),
        make: String::new(),
        model: String::new(),
        serial: None,
        physical_size: None,
        modes: vec![NiriOutputMode {
            width: 3840,
            height: 2160,
            refresh_rate: 120_000,
            is_preferred: true,
        }],
        current_mode: Some(0),
        is_custom_mode: false,
        vrr_supported: false,
        vrr_enabled: false,
        logical: Some(NiriLogicalOutput {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale: 1.5,
            transform: "90".to_string(),
        }),
    };
    assert_eq!(
        resolve_primary_output_info(std::slice::from_ref(&out), Some("TEST-1")),
        Some(("TEST-1", 2160, 3840, 1.5))
    );
    out.current_mode = None;
    assert_eq!(
        resolve_primary_output_info(std::slice::from_ref(&out), Some("TEST-1")),
        Some(("TEST-1", 1920, 1080, 1.5))
    );
}
