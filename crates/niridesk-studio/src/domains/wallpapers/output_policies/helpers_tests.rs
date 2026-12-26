//! Unit tests for output_policies::helpers display sanitization and dropdown builders.
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    use niridesk_ipc::UiLocale;
    use niridesk_sys::{
        AspectCategory, NiriLogicalOutput, NiriOutput, NiriOutputMode, WallpaperItem,
        WallpaperKind, WallpaperOutputOverride, WallpaperResolution, WallpaperSelectionEntry,
        WallpaperSource,
    };

    use super::helpers::*;

    fn mk_output(name: &str, make: &str, model: &str) -> NiriOutput {
        NiriOutput {
            name: name.to_string(),
            make: make.to_string(),
            model: model.to_string(),
            serial: None,
            physical_size: None,
            modes: vec![NiriOutputMode {
                width: 2560,
                height: 1440,
                refresh_rate: 165_000,
                is_preferred: true,
            }],
            current_mode: Some(0),
            is_custom_mode: false,
            vrr_supported: true,
            vrr_enabled: false,
            logical: Some(NiriLogicalOutput {
                x: 0,
                y: 0,
                width: 2560,
                height: 1440,
                scale: 1.25,
                transform: "Normal".to_string(),
            }),
        }
    }

    fn mk_item(key: &str, title: &str, media_path: &str, workshop_id: Option<&str>) -> WallpaperItem {
        WallpaperItem {
            id: key.to_string(),
            workshop_id: workshop_id.map(str::to_string),
            title: title.to_string(),
            kind: WallpaperKind::Image,
            source: WallpaperSource::Local,
            canonical_key: key.to_string(),
            project_dir: None,
            media_path: PathBuf::from(media_path),
            preview_path: None,
            tags: Vec::new(),
            resolution: WallpaperResolution::Qhd2K,
            dimensions: Some((2560, 1440)),
            aspect: AspectCategory::Standard16x9,
            content_rating: String::new(),
            favorite: false,
            file_size_bytes: 0,
            modified_unix_secs: 0,
        }
    }

    #[test]
    fn sanitize_output_display_text_strips_bidi_invisible_and_controls_with_bounded_ellipsis() {
        let hostile = " \tfoo\r\n\u{202E}bar\u{2066}\u{0000}\u{0085}\u{200B}\u{2060}\u{FEFF}baz\u{200F}\u{061C}\u{00A0}\u{3000}qux\x1b\x7f ";
        assert_eq!(sanitize_output_display_text(hostile, 64), "foo bar baz qux");
        assert_eq!(sanitize_output_display_text("alpha beta", 7), "alpha…");
        assert_eq!(sanitize_output_display_text("hello\u{200B}", 5), "hello");
        assert_eq!(sanitize_output_display_text("hello   ", 5), "hello");
        assert_eq!(sanitize_output_display_text("abc", 1), "…");
        assert_eq!(sanitize_output_display_text("abc", 0), "");
        assert_eq!(
            sanitize_output_display_text("\r\n\t\u{202E}\u{200B}\u{FEFF}\x07", 64),
            ""
        );
    }

    #[test]
    fn format_output_hardware_summary_sanitizes_fields_and_falls_back_cleanly() {
        let dirty = mk_output(
            "DP-1\u{202E}\n\x07",
            " \u{2066}Acme\u{200B}",
            "Monitor\r\nX\u{FEFF}\x1b ",
        );
        assert_eq!(
            format_output_hardware_summary(&dirty),
            "DP-1 (Acme Monitor X) · 2560x1440 @ 165Hz · 1.25×"
        );
        // Raw connector key remains untouched on the source struct.
        assert_eq!(dirty.name, "DP-1\u{202E}\n\x07");

        let empty_after_strip = mk_output("\u{202E}\x00\u{200B}", "\u{FEFF}\t", "\x1b\u{2069}");
        assert_eq!(
            format_output_hardware_summary(&empty_after_strip),
            "Display · 2560x1440 @ 165Hz · 1.25×"
        );
    }

    #[test]
    fn build_dropdown_wallpaper_choices_sanitizes_titles_and_preserves_raw_keys() {
        let raw_key_1 = "/wallpapers/raw-\u{200B}key-1";
        let raw_key_2 = "/wallpapers/raw-key-2";
        let raw_key_3 = "/wallpapers/raw-key-3";
        let raw_key_4 = "/wallpapers/raw-key-4";
        let items = vec![
            mk_item(
                raw_key_1,
                "  Aurora\r\n\u{202E}gpj.exe\u{2066}\u{200B}\x07\u{FEFF} ",
                "/wallpapers/a.png",
                None,
            ),
            mk_item(
                raw_key_2,
                "",
                "/wallpapers/stem\t\u{2067}name\u{FEFF}.png",
                None,
            ),
            mk_item(
                raw_key_3,
                "\u{200B}\x07",
                "/wallpapers/fallback.png",
                None,
            ),
            mk_item(
                raw_key_4,
                "",
                "",
                Some("123\u{202E}\u{200B}456"),
            ),
        ];

        let mut wp_outputs = BTreeMap::new();
        wp_outputs.insert(
            "DP-1".to_string(),
            WallpaperOutputOverride {
                selection: Some(WallpaperSelectionEntry {
                    path: raw_key_1.to_string(),
                    mode: "preview".to_string(),
                    fallback: None,
                }),
                ..WallpaperOutputOverride::default()
            },
        );

        let zh = build_dropdown_wallpaper_choices(&items, &wp_outputs, None, None, UiLocale::ZhCn);
        assert_eq!(zh.len(), 5);
        assert_eq!(zh[1].0.as_deref(), Some(raw_key_1));
        assert_eq!(
            zh[1].2.as_ref().map(|e| e.path.as_str()),
            Some(raw_key_1)
        );
        assert_eq!(zh[1].1, "Aurora gpj.exe");
        assert_eq!(zh[2].0.as_deref(), Some(raw_key_2));
        assert_eq!(zh[2].1, "stem name");
        assert_eq!(zh[3].0.as_deref(), Some(raw_key_3));
        assert_eq!(zh[3].1, "fallback");
        assert_eq!(zh[4].0.as_deref(), Some(raw_key_4));
        assert_eq!(zh[4].1, "创意工坊 #123456");

        let en = build_dropdown_wallpaper_choices(&items, &wp_outputs, None, None, UiLocale::EnUs);
        assert_eq!(en[3].1, "fallback");
        assert_eq!(en[4].1, "Workshop #123456");
        // Verify localized fallback strings remain single-language pure when no stem/id exists.
        let bare = mk_item("/wallpapers/bare", "\u{200B}\x07", "", None);
        let bare_zh =
            build_dropdown_wallpaper_choices(std::slice::from_ref(&bare), &wp_outputs, None, None, UiLocale::ZhCn);
        let bare_en =
            build_dropdown_wallpaper_choices(&[bare], &wp_outputs, None, None, UiLocale::EnUs);
        assert_eq!(bare_zh[1].1, "本地壁纸 #01");
        assert_eq!(bare_en[1].1, "Local Wallpaper #01");
        assert_eq!(
            niridesk_design::validate_single_language_copy(
                niridesk_design::UiLocale::ZhCn,
                &bare_zh[1].1,
            ),
            Ok(())
        );
        assert_eq!(
            niridesk_design::validate_single_language_copy(
                niridesk_design::UiLocale::EnUs,
                &bare_en[1].1,
            ),
            Ok(())
        );
    }
