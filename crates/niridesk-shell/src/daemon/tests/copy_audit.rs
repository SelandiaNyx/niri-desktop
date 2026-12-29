//! Offscreen GTK4 widget tree single-language copy audit (`zh_CN` and `en_US`).

use super::*;

#[test]
fn every_surface_widget_tree_obeys_strict_single_language_copy_in_zh_and_en() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }

        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.CopyAudit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>)
            .expect("register offscreen GTK4 test app");

        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        populate_model_fixtures_for_locale(&mut model, UiLocale::ZhCn);

        let (ui_tx, _ui_rx) = mpsc::unbounded_channel::<UiEvent>();

        let wallpaper = WallpaperSurface::new(&app, &model);
        let mut rail = SpatialRailSurface::new(&app, &model, ui_tx.clone());
        let quick_deck = QuickDeckSurface::new(&app, &model, ui_tx.clone());
        let omniray = OmniRaySurface::new(&app, &model, ui_tx.clone());
        let notif_drawer = NotificationDrawerSurface::new(&app, &model, ui_tx.clone());
        let ai_drawer = AiDrawerSurface::new(&app, &model, ui_tx.clone());
        let toast = ToastOverlaySurface::new(&app, model.ephemeral, model.locale(), ui_tx.clone());
        let osd = MicroOsdSurface::new(&app, true, model.locale(), ui_tx.clone());
        let power = PowerOverlaySurface::new(&app, &model, ui_tx.clone());
        let polkit = PolkitDialogSurface::new(&app, &model, ui_tx.clone());
        let passkey = PasskeyPromptSurface::new(&app, &model, ui_tx);

        let mut violations = Vec::new();
        let mut audited_strings = 0usize;

        // Walk all 10 surfaces across BOTH `ZhCn` -> `EnUs` -> `ZhCn` live switches!
        for locale in [UiLocale::ZhCn, UiLocale::EnUs, UiLocale::ZhCn] {
            populate_model_fixtures_for_locale(&mut model, locale);

            wallpaper.set_locale(locale);
            audited_strings += assert_surface_single_language(
                "Wallpaper",
                locale,
                &wallpaper.window,
                &mut violations,
            );

            // Audit SpatialRail across ALL 5 islands in BOTH `FloatingIslands` and `UnifiedSpine`
            // modes and BOTH vertical (`Left`) and horizontal (`Top`) layouts!
            for style in [RailStyle::FloatingIslands, RailStyle::UnifiedSpine] {
                model.snapshot.rail_style = style;
                for edge in [DockEdge::Left, DockEdge::Top] {
                    model.snapshot.rail_edge = edge;
                    rail.apply_geometry_and_edge(&model, false);
                    rail.sync_from_model(&model);
                    let pairs = rail.collect_copy_strings();
                    for (widget_ctx, text) in &pairs {
                        if let Err(err) = validate_single_language_copy(locale, text) {
                            violations.push(format!(
                                "[SpatialRail({style:?}/{edge:?}) @ {}] {widget_ctx}: {err}",
                                locale.as_code()
                            ));
                        }
                    }
                    audited_strings += pairs.len();
                }
            }
            model.snapshot.rail_style = RailStyle::FloatingIslands;

            quick_deck.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "QuickDeck",
                locale,
                &quick_deck.window,
                &mut violations,
            );

            // Audit Omni-Ray across all 4 modes + math & hex-color expressions
            for omni_mode in OmniMode::ALL {
                omniray.set_mode_and_reset_query(omni_mode, true);
                match omni_mode {
                    OmniMode::Calc => {
                        for expr in ["3840/1.25", "#39C5BB"] {
                            omniray.set_query(expr, &model);
                            audited_strings += assert_surface_single_language(
                                "OmniRay(Calc)",
                                locale,
                                &omniray.window,
                                &mut violations,
                            );
                        }
                    }
                    _ => {
                        omniray.refresh_results(&model);
                        audited_strings += assert_surface_single_language(
                            &format!("OmniRay({omni_mode:?})"),
                            locale,
                            &omniray.window,
                            &mut violations,
                        );
                    }
                }
            }
            // Audit Omni-Ray in `>` Command & Settings Palette mode (all OS Actions + Studio Settings!)
            omniray.set_mode_and_reset_query(OmniMode::Apps, true);
            for palette_q in [">", ">net-vpn", ">锁屏"] {
                omniray.set_query(palette_q, &model);
                audited_strings += assert_surface_single_language(
                    &format!("OmniRay({palette_q})"),
                    locale,
                    &omniray.window,
                    &mut violations,
                );
            }

            // Audit Notification Drawer in BOTH empty state AND populated card state + DND
            let _ = model.store.clear_notifications();
            model.snapshot.unread_notifications = 0;
            model.snapshot.dnd_enabled = false;
            notif_drawer.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "NotificationDrawer(empty)",
                locale,
                &notif_drawer.window,
                &mut violations,
            );

            let _ = model.store.replace_notification(None, &NewNotification {
                external_id: Some(7),
                app_name: "NiriDesk".to_string(),
                app_icon: "dialog-information-symbolic".to_string(),
                summary: tr(locale, "系统更新检查完成", "System update check finished")
                    .to_string(),
                body: tr(
                    locale,
                    "Niri 与 PipeWire 状态正常",
                    "Niri and PipeWire services are healthy",
                )
                .to_string(),
                category: "system".to_string(),
                urgency: 2,
                actions: vec![(
                    "default".to_string(),
                    tr(locale, "查看详情", "View Details").to_string(),
                )],
                timestamp_ms: 1_700_000_000_000,
                read: false,
            });
            model.snapshot.unread_notifications = 1;
            model.snapshot.dnd_enabled = true;
            notif_drawer.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "NotificationDrawer(cards+dnd)",
                locale,
                &notif_drawer.window,
                &mut violations,
            );

            // Audit AI Drawer in BOTH empty welcome state AND multi-turn code-block conversation + expanded config
            model.store.chat = crate::state::storage::ChatPage::default();
            ai_drawer.set_active_conversation_id(None);
            ai_drawer.set_config_expanded(true);
            ai_drawer.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "AiDrawer(empty+config)",
                locale,
                &ai_drawer.window,
                &mut violations,
            );

            let profile = model
                .ai_workspace
                .active_profile_entry()
                .cloned()
                .unwrap();
            let chats = StateStore::open_in_memory().unwrap();
            let mgr = AiSessionManager::new(&chats);
            let conv = mgr
                .create_conversation(&profile, tr(locale, "新对话", "New Chat"))
                .unwrap();
            let _ = mgr.record_user_prompt(
                &conv.id,
                tr(
                    locale,
                    "如何查看 Niri 配置文件 config.kdl？",
                    "How do I inspect Niri config.kdl?",
                ),
            );
            let _ = mgr.record_assistant_reply(
                &conv.id,
                tr(
                    locale,
                    "可读取 Niri 配置文件 config.kdl：\n```\n/etc/os-release\n```",
                    "Inspect Niri config.kdl here:\n```\n/etc/os-release\n```",
                ),
            );
            model.store.chat = crate::state::storage::ChatPage::read(&chats, Some(&profile), Some(&conv.id), None).unwrap();
            ai_drawer.set_active_conversation_id(Some(conv.id.clone()));
            ai_drawer.sync_from_model(&model);
            audited_strings += assert_surface_single_language(
                "AiDrawer(messages+code)",
                locale,
                &ai_drawer.window,
                &mut violations,
            );
            let _ = mgr.delete_conversation(&conv.id);

            // Audit Toast Overlay with active notification banner
            toast.set_locale(locale);
            toast.load_items_offscreen(vec![ToastItem {
                db_id: 1,
                external_id: 1,
                app_name: "NiriDesk".to_string(),
                summary: tr(locale, "蓝牙耳机已连接", "Bluetooth headset connected")
                    .to_string(),
                body: tr(locale, "PipeWire 音频通道已就绪", "PipeWire audio channel ready")
                    .to_string(),
                urgency: 1,
                actions: vec![(
                    "default".to_string(),
                    tr(locale, "打开", "Open").to_string(),
                )],
                remaining_ms: 4000,
                sticky_critical: false,
            }]);
            audited_strings += assert_surface_single_language(
                "ToastOverlay",
                locale,
                &toast.window,
                &mut violations,
            );

            // Audit Micro-OSD across all 9 OsdPayload variants (keeping window hidden offscreen)
            osd.set_locale(locale);
            for payload in [
                OsdPayload::Volume {
                    percent: 72,
                    muted: false,
                    device_label: None,
                },
                OsdPayload::Volume {
                    percent: 72,
                    muted: true,
                    device_label: None,
                },
                OsdPayload::MicMute { muted: true },
                OsdPayload::MicMute { muted: false },
                OsdPayload::Brightness {
                    percent: 85,
                    output_name: None,
                },
                OsdPayload::PerformanceMode {
                    mode: PerfMode::Gaming,
                    auto_enabled: true,
                },
                OsdPayload::IdleInhibit { active: true },
                OsdPayload::DoNotDisturb { enabled: true },
                OsdPayload::WallpaperChanged {
                    path: "/usr/share/backgrounds/niridesk.png".to_string(),
                },
                OsdPayload::MediaPlayback {
                    title: tr(locale, "空间原声", "Nocturne").to_string(),
                    artist: "NiriDesk".to_string(),
                    playing: true,
                },
                OsdPayload::Custom {
                    icon: "color-swatch:#39C5BB".to_string(),
                    label: "#39C5BB".to_string(),
                    progress: Some(0.5),
                },
            ] {
                osd.show_payload(&payload);
                osd.window.set_visible(false);
                audited_strings += assert_surface_single_language(
                    "MicroOsd",
                    locale,
                    &osd.window,
                    &mut violations,
                );
            }

            // Audit Power Overlay in BOTH default state AND 2-step confirmation state
            power.set_locale(locale);
            power.reset_state();
            audited_strings += assert_surface_single_language(
                "PowerOverlay(normal)",
                locale,
                &power.window,
                &mut violations,
            );
            power.set_confirming_action(Some(PowerActionKind::PowerOff));
            audited_strings += assert_surface_single_language(
                "PowerOverlay(confirming)",
                locale,
                &power.window,
                &mut violations,
            );

            // Audit Polkit Dialog
            polkit.set_locale(locale);
            audited_strings += assert_surface_single_language(
                "PolkitDialog",
                locale,
                &polkit.window,
                &mut violations,
            );

            // Audit Passkey Verification Prompt
            passkey.set_locale(locale);
            audited_strings += assert_surface_single_language(
                "PasskeyPrompt",
                locale,
                &passkey.window,
                &mut violations,
            );
        }

        assert!(
            audited_strings >= 500,
            "expected to walk >=500 widget copy strings, walked {audited_strings}"
        );
        assert!(
            violations.is_empty(),
            "found {} single-language UI copy violation(s):\n{}",
            violations.len(),
            violations.join("\n")
        );
    });
}

