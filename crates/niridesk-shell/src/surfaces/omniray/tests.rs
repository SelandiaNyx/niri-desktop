use niridesk_design::validate_single_language_copy;
    use niridesk_ipc::{ShellSurface, StudioTab, SurfaceAction};
    use niridesk_sys::{StateStore, UserDesktopState, eval_omni_expression};
    use tokio::sync::mpsc;

    use super::input_handlers::{
        activate_omni_item, should_activate_row_on_single_click, should_debounce_preview,
    };
    use super::list_rendering::{
        format_calc_subtitle_for_locale, format_color_swatch_readouts, render_preview_pane,
        swatch_foreground_is_light,
    };
    use super::query_engine::TEXTURE_CACHE_CAP;
    use super::*;
    use crate::state::PowerActionKind;

    #[test]
    fn texture_lru_cache_evicts_oldest_and_calc_mode_detects_equals_prefix() {
        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            // 1. Verify LRU eviction keeps recently used entry #1 and evicts entry #2
            let mut lru = TextureLruCache::default();
            let bytes = glib::Bytes::from_static(&[255, 0, 0, 255]);
            for id in 1..=(TEXTURE_CACHE_CAP as i64) {
                let tex =
                    gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
                        .upcast::<gdk4::Texture>();
                lru.insert(id, tex);
            }
            assert!(lru.get(1).is_some());
            let tex9 = gdk4::MemoryTexture::new(1, 1, gdk4::MemoryFormat::R8g8b8a8, &bytes, 4)
                .upcast::<gdk4::Texture>();
            lru.insert(9, tex9);
            assert!(lru.get(2).is_none());
            assert!(lru.get(1).is_some());
            assert!(lru.get(9).is_some());

            // 2. Verify `=` prefix highlights Calc mode chip and updates primary icon
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.OmniUnit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let store = StateStore::open_in_memory().unwrap();
            let model = ShellModel::new(true, store, UserDesktopState::default());
            let (ui_tx, mut ui_rx) = mpsc::unbounded_channel();
            let omni = OmniRaySurface::new(&app, &model, ui_tx);

            omni.set_query("=2+2", &model);
            assert!(omni.mode_buttons[3].has_css_class("active"));
            assert!(!omni.mode_buttons[0].has_css_class("active"));
            assert_eq!(
                omni.search_entry.primary_icon_name().as_deref(),
                Some("accessories-calculator-symbolic")
            );

            // 3. Verify `>` command palette shows actions/settings and Enter fires OpenStudioCard / UiEvent
            omni.set_query(">net-vpn", &model);
            assert_eq!(
                omni.search_entry.primary_icon_name().as_deref(),
                Some("preferences-system-symbolic")
            );
            assert!(!omni.items.borrow().is_empty());
            let selected = omni.items.borrow()[0].clone();
            assert!(matches!(
                selected,
                OmniItem::StudioSetting(s) if s.card_id == "net-vpn"
            ));
            activate_omni_item(&selected, false, UiLocale::ZhCn, &omni.ui_tx, &omni.preview_ctx_base);
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close
                })
            ));
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::OpenStudioCard {
                    tab: StudioTab::NetworkRemote,
                    ref card_id
                }) if card_id == "net-vpn"
            ));

            omni.set_query(">lock", &model);
            let act_item = omni.items.borrow()[0].clone();
            activate_omni_item(&act_item, false, UiLocale::EnUs, &omni.ui_tx, &omni.preview_ctx_base);
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close
                })
            ));
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::ExecutePowerAction(PowerActionKind::Lock))
            ));

            // 3b. Verify mouse-click parity (`row.activate()` & preview footer button click &
            // single-click activation predicates + pointer cursors) matches Enter identically!
            omni.set_query(">net-vpn", &model);
            let setting_item = omni.items.borrow()[0].clone();
            assert!(should_activate_row_on_single_click(&setting_item));
            assert!(!should_debounce_preview(Some(&setting_item)));
            let row0 = omni.listbox.row_at_index(0).expect("row 0 exists");
            assert_eq!(
                row0.cursor().and_then(|c| c.name()).as_deref(),
                Some("pointer")
            );
            row0.emit_activate();
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close
                })
            ));
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::OpenStudioCard {
                    tab: StudioTab::NetworkRemote,
                    ref card_id
                }) if card_id == "net-vpn"
            ));
            omni.set_query(">lock", &model);
            let os_item = omni.items.borrow()[0].clone();
            assert!(should_activate_row_on_single_click(&os_item));
            assert!(!should_debounce_preview(Some(&os_item)));
            omni.listbox.row_at_index(0).unwrap().emit_activate();
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::Surface {
                    surface: ShellSurface::Launcher,
                    action: SurfaceAction::Close
                })
            ));
            assert!(matches!(
                ui_rx.try_recv(),
                Ok(UiEvent::ExecutePowerAction(PowerActionKind::Lock))
            ));

            // 4. Verify Ctrl+1..4 shortcuts map cleanly to all 4 OmniMode tabs
            assert_eq!(mode_for_ctrl_shortcut(false, gdk4::Key::_1), None);
            assert_eq!(mode_for_ctrl_shortcut(true, gdk4::Key::_1), Some(OmniMode::Apps));
            assert_eq!(
                mode_for_ctrl_shortcut(true, gdk4::Key::_2),
                Some(OmniMode::Clipboard)
            );
            assert_eq!(
                mode_for_ctrl_shortcut(true, gdk4::Key::_3),
                Some(OmniMode::Windows)
            );
            assert_eq!(mode_for_ctrl_shortcut(true, gdk4::Key::_4), Some(OmniMode::Calc));
            assert_eq!(mode_for_ctrl_shortcut(true, gdk4::Key::KP_3), Some(OmniMode::Windows));

            // 5. Verify Alt+Return forces dGPU launch in Apps mode cleanly
            assert!(!should_force_dgpu_launch(OmniMode::Apps, false, false, false));
            assert!(should_force_dgpu_launch(OmniMode::Apps, false, false, true));
            assert!(should_force_dgpu_launch(OmniMode::Apps, true, false, false));
            assert!(!should_force_dgpu_launch(OmniMode::Calc, false, false, true));
        });
    }

    #[test]
    fn color_swatch_readouts_and_calc_subtitle_format_cleanly_in_both_locales() {
        let eval_hex = eval_omni_expression("#39C5BB").expect("eval #39C5BB");
        let sw = eval_hex.color.as_ref().expect("color swatch");
        let en = format_color_swatch_readouts(sw, UiLocale::EnUs);
        assert_eq!(en.hex, "#39C5BB");
        assert_eq!(en.rgb_display, "RGB(57, 197, 187)");
        assert_eq!(en.rgb_copy, "rgb(57, 197, 187)");
        assert_eq!(en.hsl_tag, "HSL");
        assert!(en.hsl_copy.starts_with("hsl("));
        assert!(en.oklch_copy.starts_with("oklch("));
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en.rgb_display),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en.hsl_display),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::EnUs, &en.oklch_display),
            Ok(())
        );

        let zh = format_color_swatch_readouts(sw, UiLocale::ZhCn);
        assert_eq!(zh.hsl_tag, "色相明度");
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh.hex), Ok(()));
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh.rgb_display),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh.hsl_tag),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh.hsl_display),
            Ok(())
        );
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh.oklch_display),
            Ok(())
        );

        let eval_alpha = eval_omni_expression("rgba(57, 197, 187, 0.5)").expect("eval rgba");
        let alpha_ro = format_color_swatch_readouts(
            eval_alpha.color.as_ref().unwrap(),
            UiLocale::EnUs,
        );
        assert!(alpha_ro.rgb_copy.starts_with("rgba(57, 197, 187,"));
        assert!(alpha_ro.hsl_copy.starts_with("hsla("));
        assert!(alpha_ro.oklch_copy.contains('/'));

        let eval_hz = eval_omni_expression("160hz in ms").expect("eval 160hz in ms");
        assert_eq!(eval_hz.primary_output, "6.25 ms");
        let zh_hz = format_calc_subtitle_for_locale(&eval_hz, UiLocale::ZhCn);
        assert!(zh_hz.contains("6.25 ms"));
        assert_eq!(
            format_calc_subtitle_for_locale(&eval_hz, UiLocale::EnUs),
            eval_hz.subtitle
        );
        let eval_int = eval_omni_expression("3840/1.25").expect("eval 3840/1.25");
        let zh_int = format_calc_subtitle_for_locale(&eval_int, UiLocale::ZhCn);
        assert_eq!(validate_single_language_copy(UiLocale::ZhCn, &zh_int), Ok(()));
        let zh_hex_sub = format_calc_subtitle_for_locale(&eval_hex, UiLocale::ZhCn);
        assert_eq!(
            validate_single_language_copy(UiLocale::ZhCn, &zh_hex_sub),
            Ok(())
        );

        assert!(!swatch_foreground_is_light(15, 23, 42, 32));
        assert!(swatch_foreground_is_light(15, 23, 42, 230));
        assert!(!swatch_foreground_is_light(57, 197, 187, 255));
    }

    #[test]
    fn bounded_app_icon_cache_enforces_cap_evicts_lru_and_prunes_stale_entries() {
        let mut cache = BoundedIconCache::new(APP_ICON_CACHE_CAP);
        for i in 0..APP_ICON_CACHE_CAP {
            cache.insert(format!("app-{i}"), i);
        }
        assert_eq!(cache.len(), APP_ICON_CACHE_CAP);

        cache.insert("app-0".to_string(), 999);
        assert_eq!(cache.len(), APP_ICON_CACHE_CAP);

        cache.insert("new-arch-app".to_string(), 42);
        assert_eq!(cache.len(), APP_ICON_CACHE_CAP);
        assert_eq!(cache.get("new-arch-app"), Some(&42));
        assert_eq!(cache.get("app-0"), Some(&999));
        assert_eq!(cache.get("app-1"), None);

        let half = APP_ICON_CACHE_CAP / 2;
        let active_refs: Vec<String> = (half..APP_ICON_CACHE_CAP)
            .map(|i| format!("app-{i}"))
            .chain(std::iter::once("new-arch-app".to_string()))
            .collect();
        let active_set: HashSet<&str> = active_refs.iter().map(String::as_str).collect();
        cache.retain_active(&active_set);
        assert_eq!(cache.len(), (APP_ICON_CACHE_CAP - half) + 1);
        assert!(cache.get("app-2").is_none());
        assert_eq!(cache.get(&format!("app-{half}")), Some(&half));
        assert_eq!(cache.get("new-arch-app"), Some(&42));
    }

    #[test]
    fn clipboard_2_filter_pills_and_preview_transforms_respect_single_language_and_url_safety() {
        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for cat in ClipboardCategory::ALL {
                let lbl = clipboard_category_label(cat, loc);
                assert_eq!(
                    validate_single_language_copy(loc, lbl),
                    Ok(()),
                    "category pill label {lbl:?} failed single-language purity for {loc:?}"
                );
            }
        }

        crate::run_on_gtk_test_thread(|| {
            if !crate::init_gtk_test_display() {
                return;
            }
            let app = gtk4::Application::builder()
                .application_id("org.niridesk.Shell.Clip2Unit")
                .flags(gio::ApplicationFlags::NON_UNIQUE)
                .build();
            app.register(None::<&gio::Cancellable>).unwrap();
            let store = StateStore::open_in_memory().unwrap();
            let id_json = store
                .record_clipboard("text/plain", br#"{"hello":"world"}"#, 100)
                .unwrap();
            let id_url = store
                .record_clipboard("text/plain", b"https://archlinux.org", 200)
                .unwrap();
            let id_js = store
                .record_clipboard("text/plain", b"javascript:alert(1)", 250)
                .unwrap();
            let id_img = store
                .record_clipboard("image/png", b"\x89PNG\r\n\x1a\nfake", 300)
                .unwrap();
            store.set_clipboard_pinned(id_json, true).unwrap();

            let model = ShellModel::new(true, store, UserDesktopState::default());
            let (ui_tx, _ui_rx) = mpsc::unbounded_channel();
            let omni = OmniRaySurface::new(&app, &model, ui_tx);

            // Filter bar hidden in Apps mode, visible in Clipboard mode
            omni.set_mode_and_reset_query(OmniMode::Apps, true);
            omni.refresh_results(&model);
            assert!(!omni.clip_filter_bar.property::<bool>("visible"));

            omni.set_mode_and_reset_query(OmniMode::Clipboard, true);
            omni.refresh_results(&model);
            assert!(omni.clip_filter_bar.property::<bool>("visible"));

            // Pinned JSON row floats to index 0
            assert!(matches!(
                omni.items.borrow().first(),
                Some(OmniItem::Clipboard(c)) if c.id == id_json && c.pinned
            ));

            fn collect_button_labels(w: &gtk4::Widget, out: &mut Vec<String>) {
                if let Ok(btn) = w.clone().downcast::<gtk4::Button>()
                    && let Some(lbl) = btn.label()
                {
                    out.push(lbl.to_string());
                }
                let mut child = w.first_child();
                while let Some(c) = child {
                    collect_button_labels(&c, out);
                    child = c.next_sibling();
                }
            }

            // JSON clip shows Copy Plain + Format JSON, NOT Open Link
            let mut btns_json = Vec::new();
            collect_button_labels(omni.preview_box.upcast_ref(), &mut btns_json);
            assert!(btns_json.iter().any(|b| b == "复制纯文本"));
            assert!(btns_json.iter().any(|b| b == "格式化文本"));
            assert!(!btns_json.iter().any(|b| b == "打开链接"));

            let second = omni.listbox.row_at_index(1).unwrap();
            omni.listbox.select_row(Some(&second));
            omni.refresh_results(&model);
            assert_eq!(omni.listbox.selected_row().unwrap().index(), 1);
            omni.set_mode_and_reset_query(OmniMode::Clipboard, true);
            omni.refresh_results(&model);
            assert_eq!(omni.listbox.selected_row().unwrap().index(), 0);

            // Click Links pill -> only id_url shown (javascript: excluded!)
            omni.clip_filter_buttons[3].emit_clicked();
            assert_eq!(omni.items.borrow().len(), 1);
            assert!(matches!(
                omni.items.borrow()[0],
                OmniItem::Clipboard(ref c) if c.id == id_url
            ));
            let mut btns_link = Vec::new();
            collect_button_labels(omni.preview_box.upcast_ref(), &mut btns_link);
            assert!(btns_link.iter().any(|b| b == "打开链接"));
            assert!(!btns_link.iter().any(|b| b == "格式化文本"));

            // Click Text pill -> javascript: clip is in Text and MUST NOT show Open Link
            omni.clip_filter_buttons[2].emit_clicked();
            let js_idx = omni
                .items
                .borrow()
                .iter()
                .position(|it| matches!(it, OmniItem::Clipboard(c) if c.id == id_js))
                .expect("javascript: entry stays in Text");
            let js_item = omni.items.borrow()[js_idx].clone();
            render_preview_pane(
                &omni.preview_box,
                Some(&js_item),
                None,
                OmniMode::Clipboard,
                true,
                UiLocale::ZhCn,
                &omni.tex_cache,
                &omni.app_icon_cache.borrow(),
                &omni.ui_tx,
                &omni.preview_ctx_base,
            );
            let mut btns_js = Vec::new();
            collect_button_labels(omni.preview_box.upcast_ref(), &mut btns_js);
            assert!(btns_js.iter().any(|b| b == "复制纯文本"));
            assert!(!btns_js.iter().any(|b| b == "打开链接"));

            // Click Images pill -> only id_img shown with Extract Text button
            omni.clip_filter_buttons[4].emit_clicked();
            assert_eq!(omni.items.borrow().len(), 1);
            assert!(matches!(
                omni.items.borrow()[0],
                OmniItem::Clipboard(ref c) if c.id == id_img
            ));
            let mut btns_img = Vec::new();
            collect_button_labels(omni.preview_box.upcast_ref(), &mut btns_img);
            assert!(btns_img.iter().any(|b| b == "提取文字"));
        });
    }

    #[test]
    fn clipboard_ctrl_p_handles_pin_sorting_and_clear_unpinned_preserves_pinned_rows() {
        let store = StateStore::open_in_memory().unwrap();
        let id_old = store
            .record_clipboard("text/plain", b"keep-me", 100)
            .unwrap();
        let _id_new = store
            .record_clipboard("text/plain", b"drop-me", 500)
            .unwrap();
        assert!(store.set_clipboard_pinned(id_old, true).unwrap());
        let rows = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(rows[0].id, id_old);
        assert!(rows[0].pinned);
        assert_eq!(store.clear_unpinned_clipboard().unwrap(), 1);
        let remaining = store.recent_clipboard_summaries(10).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, id_old);
    }

    fn make_test_app_item(icon: Option<&str>) -> OmniItem {
        let label = icon.unwrap_or("none").to_string();
        OmniItem::App(Box::new(niridesk_sys::DesktopAppEntry {
            desktop_id: format!("{label}.desktop"),
            desktop_path: std::path::PathBuf::from(format!("/usr/share/applications/{label}.desktop")),
            name_en: label,
            name_zh: None,
            generic_name: None,
            comment_en: None,
            comment_zh: None,
            icon: icon.map(str::to_string),
            exec_raw: "true".to_string(),
            exec_argv: vec!["true".to_string()],
            working_dir: None,
            terminal: false,
            categories: Vec::new(),
            keywords: Vec::new(),
            startup_wm_class: None,
            prefers_dgpu: false,
        }))
    }

    #[test]
    fn enqueue_missing_lazy_icons_deduplicates_filters_and_caps() {
        use std::collections::VecDeque;

        use super::preview_and_state::enqueue_missing_lazy_icons;
        use super::query_engine::APP_ICON_CACHE_CAP;

        let mut cached = HashSet::new();
        cached.insert("cached-app".to_string());
        let mut failed = HashSet::new();
        failed.insert("broken-app".to_string());
        let mut queue = VecDeque::new();
        let mut queued = HashSet::new();

        let items = vec![
            make_test_app_item(None),
            make_test_app_item(Some("")),
            make_test_app_item(Some("system-search-symbolic")),
            make_test_app_item(Some("cached-app")),
            make_test_app_item(Some("broken-app")),
            make_test_app_item(Some("firefox")),
            make_test_app_item(Some("firefox")),
            make_test_app_item(Some("kitty")),
        ];

        let added = enqueue_missing_lazy_icons(
            &items,
            &[],
            |name| cached.contains(name),
            &failed,
            &mut queue,
            &mut queued,
        );
        assert_eq!(added, 2);
        assert_eq!(queue, VecDeque::from(["firefox".to_string(), "kitty".to_string()]));

        // Repeated refresh burst over overlapping items enqueues zero duplicate work.
        let added_again = enqueue_missing_lazy_icons(
            &items,
            &[],
            |name| cached.contains(name),
            &failed,
            &mut queue,
            &mut queued,
        );
        assert_eq!(added_again, 0);
        assert_eq!(queue.len(), 2);

        // Respects APP_ICON_CACHE_CAP ceiling.
        let extra = vec![
            make_test_app_item(Some("alacritty")),
            make_test_app_item(Some("zed")),
        ];
        queue.extend((queue.len()..APP_ICON_CACHE_CAP).map(|k| format!("icon-{k}")));
        let capped = enqueue_missing_lazy_icons(
            &extra,
            &[],
            |_| false,
            &failed,
            &mut queue,
            &mut queued,
        );
        assert_eq!(capped, 0);

        let mut near_full_q = VecDeque::from_iter((0..APP_ICON_CACHE_CAP - 1).map(|k| format!("icon-{k}")));
        let mut near_full_set = HashSet::new();
        let capped_one = enqueue_missing_lazy_icons(
            &extra,
            &[],
            |_| false,
            &failed,
            &mut near_full_q,
            &mut near_full_set,
        );
        assert_eq!(capped_one, 1);
        assert_eq!(near_full_q.back().map(String::as_str), Some("alacritty"));
    }

    #[test]
    fn decode_icon_bitmap_from_path_handles_valid_png_and_missing_files() {
        use super::list_rendering::decode_icon_bitmap_from_path;

        let dir = std::env::temp_dir().join(format!(
            "niridesk-omni-icon-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let png_path = dir.join("icon.png");
        let pb = gdk4::gdk_pixbuf::Pixbuf::new(
            gdk4::gdk_pixbuf::Colorspace::Rgb,
            true,
            8,
            8,
            8,
        )
        .expect("allocate 8x8 RGBA pixbuf");
        pb.fill(0x39_c5_bb_ff);
        pb.savev(&png_path, "png", &[]).expect("save PNG icon");

        let bmp = decode_icon_bitmap_from_path(&png_path).expect("decode PNG icon");
        assert_eq!(bmp.width, 48);
        assert_eq!(bmp.height, 48);
        assert!(bmp.has_alpha);
        assert!(bmp.rowstride >= 48 * 4);
        assert!(!bmp.pixels.is_empty());

        let missing_path = dir.join("does-not-exist.png");
        assert!(decode_icon_bitmap_from_path(&missing_path).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clamp_scroll_value_guards_bounds_and_non_finite() {
        use super::preview_and_state::clamp_scroll_value;

        assert_eq!(clamp_scroll_value(f64::NAN, 0.0, 500.0, 200.0), 0.0);
        assert_eq!(clamp_scroll_value(120.0, 0.0, f64::INFINITY, 200.0), 0.0);
        assert_eq!(clamp_scroll_value(450.0, 0.0, 500.0, 200.0), 300.0);
        assert_eq!(clamp_scroll_value(-20.0, 10.0, 500.0, 200.0), 10.0);
        assert_eq!(clamp_scroll_value(50.0, 10.0, 80.0, 200.0), 10.0);
        assert_eq!(clamp_scroll_value(150.0, 0.0, 500.0, 200.0), 150.0);
    }

    #[test]
    fn ocr_toast_label_passes_single_language_audit_in_both_locales() {
        use super::callbacks::format_ocr_toast_label;

        for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
            for truncated in [false, true] {
                let lbl = format_ocr_toast_label(loc, 128, truncated);
                assert_eq!(
                    validate_single_language_copy(loc, &lbl),
                    Ok(()),
                    "OCR toast violation ({loc:?}, truncated={truncated}): {lbl:?}"
                );
            }
        }
    }

    #[test]
    fn resolve_clamped_scroll_target_guards_non_finite_and_overflow() {
        use super::input_handlers::resolve_clamped_scroll_target;

        assert_eq!(resolve_clamped_scroll_target(f64::NAN, 0.0, 500.0, 200.0), None);
        assert_eq!(resolve_clamped_scroll_target(10.0, f64::NAN, 500.0, 200.0), None);
        assert_eq!(resolve_clamped_scroll_target(10.0, 0.0, f64::NAN, 200.0), None);
        assert_eq!(resolve_clamped_scroll_target(10.0, 0.0, 500.0, f64::NAN), None);
        assert_eq!(resolve_clamped_scroll_target(f64::INFINITY, 0.0, 500.0, 200.0), None);
        assert_eq!(
            resolve_clamped_scroll_target(10.0, 0.0, f64::MAX, -f64::MAX),
            None
        );

        assert_eq!(resolve_clamped_scroll_target(-20.0, 10.0, 500.0, 200.0), Some(10.0));
        assert_eq!(resolve_clamped_scroll_target(150.0, 0.0, 500.0, 200.0), Some(150.0));
        assert_eq!(resolve_clamped_scroll_target(450.0, 0.0, 500.0, 200.0), Some(300.0));
        assert_eq!(resolve_clamped_scroll_target(50.0, 10.0, 80.0, 200.0), Some(10.0));
    }

    #[test]
    fn omniray_top_margin_for_edge_and_rail_ez_match_dock_rules() {
        use super::{compute_omniray_top_margin, compute_omniray_top_margin_for_edge};
        use crate::surfaces::compute_rail_exclusive_zone_px;
        use niridesk_design::CornerProfile;
        use niridesk_ipc::{DockEdge, RailStyle};

        let base = compute_omniray_top_margin(1080);
        for edge in [DockEdge::Bottom, DockEdge::Left, DockEdge::Right] {
            assert_eq!(compute_omniray_top_margin_for_edge(1080, edge, true, 60), base);
            assert_eq!(compute_omniray_top_margin_for_edge(1080, edge, false, 60), base);
        }
        assert_eq!(compute_omniray_top_margin_for_edge(1080, DockEdge::Top, true, 60), base + 60);
        assert_eq!(compute_omniray_top_margin_for_edge(1080, DockEdge::Top, false, 60), base);
        assert_eq!(compute_omniray_top_margin_for_edge(1080, DockEdge::Top, true, -10), base);
        assert_eq!(
            compute_omniray_top_margin_for_edge(1080, DockEdge::Top, true, i32::MAX),
            base + 256
        );

        assert_eq!(
            compute_rail_exclusive_zone_px(false, RailStyle::FloatingIslands, CornerProfile::SoftTactile, 48, 12),
            0
        );
        assert_eq!(
            compute_rail_exclusive_zone_px(true, RailStyle::FloatingIslands, CornerProfile::ArchitecturalCrisp, 48, 12),
            60
        );
        assert_eq!(
            compute_rail_exclusive_zone_px(true, RailStyle::UnifiedSpine, CornerProfile::SoftTactile, 48, 12),
            56
        );
        assert_eq!(
            compute_rail_exclusive_zone_px(true, RailStyle::UnifiedSpine, CornerProfile::ArchitecturalCrisp, 48, 12),
            48
        );
    }


