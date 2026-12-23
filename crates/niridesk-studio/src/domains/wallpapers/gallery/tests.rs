//! Unit tests for `wallpapers::gallery`.

use std::path::PathBuf;

use niridesk_ipc::UiLocale;
use niridesk_sys::{
    WallpaperItem, WallpaperKind, WallpaperResolution, WallpaperSource, WallpaperStateFile,
};

use super::tile_widget::FilterChip;

    #[test]
    fn filter_chip_playlist_only_matches_curated_items() {
        let mut st = WallpaperStateFile::default();
        st.toggle_playlist_item("/tmp/b.png", "preview");
        let items = vec![
            WallpaperItem {
                id: "a".into(),
                workshop_id: None,
                title: "A".into(),
                kind: WallpaperKind::Video,
                source: WallpaperSource::Local,
                canonical_key: "/tmp/a.mp4".into(),
                project_dir: None,
                media_path: PathBuf::from("/tmp/a.mp4"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: niridesk_sys::AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 1024,
                modified_unix_secs: 0,
            },
            WallpaperItem {
                id: "b".into(),
                workshop_id: None,
                title: "B".into(),
                kind: WallpaperKind::Image,
                source: WallpaperSource::Local,
                canonical_key: "/tmp/b.png".into(),
                project_dir: None,
                media_path: PathBuf::from("/tmp/b.png"),
                preview_path: None,
                tags: Vec::new(),
                resolution: WallpaperResolution::Uhd4K,
                dimensions: Some((3840, 2160)),
                aspect: niridesk_sys::AspectCategory::Standard16x9,
                content_rating: "Everyone".into(),
                favorite: false,
                file_size_bytes: 1024,
                modified_unix_secs: 0,
            },
        ];
        let matched: Vec<_> = items
            .into_iter()
            .filter(|it| st.is_in_playlist(&it.canonical_key))
            .collect();
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].id, "b");
    }

    #[test]
    fn filter_chip_labels_pass_single_language_copy_validation() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            let d_loc = match loc {
                UiLocale::ZhCn => niridesk_design::UiLocale::ZhCn,
                UiLocale::EnUs => niridesk_design::UiLocale::EnUs,
            };
            for chip in FilterChip::ALL {
                assert_eq!(
                    niridesk_design::validate_single_language_copy(d_loc, chip.label(loc)),
                    Ok(())
                );
            }
        }
    }
