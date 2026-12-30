//! End-to-end integration tests exercising the REAL `niridesk-shell --ephemeral --socket <path>`
//! GTK4 + Tokio spatial daemon binary, Unix IPC (`Bincode` & `Json` + `SubscribeEvents`),
//! `org.freedesktop.Notifications` D-Bus server on a private activation-free broker,
//! all `DaemonRequest` & `MonkeyAction` variants, CSS hot-swap zero-warnings, and `SIGTERM` exit `0`.

use std::collections::HashMap;
mod daemon_fixture;

use daemon_fixture::IsolatedDaemonFixture;
use std::time::{Duration, Instant};

use niridesk_design::all_presets;
use niridesk_ipc::{
    DaemonEvent, DaemonRequest, DaemonResponse, DockEdge, IpcClient, MediaCommand, MonkeyAction,
    OsdPayload, PerfMode, ShellSurface, StudioTab, SurfaceAction, UiLocale, WireCodec,
};
use zbus::{Str, Variant, interface};

struct MockSniItem;

#[interface(name = "org.kde.StatusNotifierItem")]
impl MockSniItem {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "ApplicationStatus"
    }

    #[zbus(property)]
    fn id(&self) -> &'static str {
        "niridesk-e2e-tray"
    }

    #[zbus(property)]
    fn title(&self) -> &'static str {
        "NiriDesk Tray Probe"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "Active"
    }

    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        vec![(16, 16, vec![0xaa; 16 * 16 * 4])]
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    fn activate(&self, _x: i32, _y: i32) {}
    fn secondary_activate(&self, _x: i32, _y: i32) {}
    fn context_menu(&self, _x: i32, _y: i32) {}
    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

#[test]
fn cli_self_test_and_version_succeed() {
    let ver = daemon_fixture::cli("--version");
    assert!(ver.status.success());
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(stdout.contains("org.niridesk.Shell"));

    let st = daemon_fixture::cli("--self-test");
    assert!(
        st.status.success(),
        "self-test stderr: {}",
        String::from_utf8_lossy(&st.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_ephemeral_daemon_handles_all_rpc_dbus_monkey_and_graceful_sigterm() {
    let mut fixture = IsolatedDaemonFixture::spawn().await;

    let mut bincode_client =
        IpcClient::connect_with_codec(&fixture.socket_path, WireCodec::Bincode)
            .await
            .unwrap();
    let mut json_client = IpcClient::connect_with_codec(&fixture.socket_path, WireCodec::Json)
        .await
        .unwrap();

    for client in [&mut json_client, &mut bincode_client] {
        let pid = client.peer_pid().expect("Unix peer process");
        assert_eq!(
            client.call(DaemonRequest::MonkeyProbe(MonkeyAction::ProbeSession)).await.unwrap(),
            DaemonResponse::ProbeSession { pid, ephemeral: true },
        );
    }
    // Subscribe to live DaemonEvents over JSON framing
    let mut ev_stream = IpcClient::connect_with_codec(&fixture.socket_path, WireCodec::Json)
        .await
        .unwrap()
        .subscribe_events()
        .await
        .unwrap();

    // 1. Exercise core surface & hardware RPCs across both Bincode and JSON codecs
    for req in [
        DaemonRequest::Launcher,
        DaemonRequest::Clipboard,
        DaemonRequest::QuickDeck,
        DaemonRequest::AiDrawer,
        DaemonRequest::Studio(Some(StudioTab::VisualThemes)),
        DaemonRequest::Notifications,
        DaemonRequest::PowerMenu,
        DaemonRequest::BarToggle,
        DaemonRequest::BarToggle,
        DaemonRequest::PerfCycle,
        DaemonRequest::PerfSet {
            mode: PerfMode::Gaming,
            auto_enabled: None,
        },
        DaemonRequest::PerfToggleAuto,
        DaemonRequest::IdleToggle,
        DaemonRequest::VolumeStep { delta: 5 },
        DaemonRequest::VolumeMuteToggle,
        DaemonRequest::MicMuteToggle,
        DaemonRequest::BrightnessStep { delta: -10 },
        DaemonRequest::MediaControl {
            command: MediaCommand::PlayPause,
        },
        DaemonRequest::WallpaperCycle,
        DaemonRequest::LockSession,
    ] {
        let resp = bincode_client.call(req).await.unwrap();
        assert!(
            !matches!(resp, DaemonResponse::Error { .. }),
            "unexpected RPC error: {resp:?}"
        );
    }

    // Verify live event push arrived
    let pushed = tokio::time::timeout(Duration::from_secs(1), ev_stream.next_event())
        .await
        .expect("event push timeout")
        .unwrap();
    assert!(matches!(pushed, Some(DaemonEvent::SurfaceVisibilityChanged { .. })));

    // 2. Verify InspectTree reports real GTK4 widget counts > 0 when surfaces are open
    let tree = match json_client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::InspectTree))
        .await
        .unwrap()
    {
        DaemonResponse::MonkeyReport(r) => r,
        other => panic!("expected MonkeyReport, got {other:?}"),
    };
    assert!(tree.ok, "warnings: {:?}", tree.warnings);
    assert!(tree.widget_count >= 50, "widget_count={}", tree.widget_count);
    assert!(tree.mapped_surfaces.contains(&"niridesk-rail".to_string()));

    // 3. Exercise D-Bus `org.freedesktop.Notifications` on isolated private bus
    {
        let addr = &fixture.dbus_addr;
        let conn = zbus::connection::Builder::address(addr.as_str())
            .build()
            .await
            .unwrap();

        // A responsive IPC listener does not imply that both asynchronous bus
        // registrations belong to it yet. Never activate a missing service.
        let bus = zbus::fdo::DBusProxy::new(&conn).await.unwrap();
        for name in ["org.freedesktop.Notifications", "org.kde.StatusNotifierWatcher"] {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    if let Ok(owner) = bus.get_name_owner(name.try_into().unwrap()).await {
                        let pid = bus.get_connection_unix_process_id((&owner).into()).await.unwrap();
                        assert_eq!(Some(pid), json_client.peer_pid());
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(15)).await;
                }
            }).await.expect("private service owner");
        }

        let caps_reply = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "GetCapabilities",
                &(),
            )
            .await
            .unwrap();
        let caps: Vec<String> = caps_reply.body().deserialize().unwrap();
        assert!(caps.contains(&"actions".to_string()));

        // Send toxic broken Pango markup + wrong Variant type urgency
        let mut hints: HashMap<&str, Variant<'_>> = HashMap::new();
        hints.insert("urgency", Variant::Str(Str::from_static("critical")));
        let notify_reply = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "e2e-test",
                    0u32,
                    "dialog-information-symbolic",
                    "<b>Broken <& Markup 空间测试",
                    "<span bad='1'>Unclosed body &amp; CJK",
                    vec!["default", "打开"],
                    hints,
                    2000i32,
                ),
            )
            .await
            .unwrap();
        let assigned_id: u32 = notify_reply.body().deserialize().unwrap();
        assert!(assigned_id >= 1);

        let _ = conn
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "CloseNotification",
                &(assigned_id,),
            )
            .await
            .unwrap();

        // 3B. Exercise live SNI `org.kde.StatusNotifierWatcher` registration + ARGB32 IconPixmap + NameOwnerChanged disconnect!
        let sni_conn = zbus::connection::Builder::address(addr.as_str())
            .serve_at("/StatusNotifierItem", MockSniItem)
            .build()
            .await
            .unwrap();
        let unique = sni_conn.unique_name().unwrap().as_str().to_string();
        sni_conn
            .call_method(
                Some("org.kde.StatusNotifierWatcher"),
                "/StatusNotifierWatcher",
                Some("org.kde.StatusNotifierWatcher"),
                "RegisterStatusNotifierItem",
                &(unique.as_str(),),
            )
            .await
            .unwrap();

        let tray_deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_tray_one = false;
        while Instant::now() < tray_deadline {
            if let DaemonResponse::StateSnapshot(s) =
                json_client.call(DaemonRequest::GetStateSnapshot).await.unwrap()
                && s.tray_item_count == 1
            {
                saw_tray_one = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(saw_tray_one, "expected snapshot.tray_item_count == 1 after SNI register");

        drop(sni_conn);
        let drop_deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_tray_zero = false;
        while Instant::now() < drop_deadline {
            if let DaemonResponse::StateSnapshot(s) =
                json_client.call(DaemonRequest::GetStateSnapshot).await.unwrap()
                && s.tray_item_count == 0
            {
                saw_tray_zero = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(saw_tray_zero, "expected snapshot.tray_item_count == 0 after SNI disconnect");
    }

    // 3C. Exercise 4-way `SetDockEdge`, `SetLocale`, `ReloadTheme` overrides, `ScreenRecordToggle`, and `SyntheticKey` shortcuts!
    for edge in [
        DockEdge::Right,
        DockEdge::Top,
        DockEdge::Bottom,
        DockEdge::Left,
    ] {
        let resp = json_client
            .call(DaemonRequest::SetDockEdge { edge })
            .await
            .unwrap();
        assert!(matches!(resp, DaemonResponse::Ack { .. }));
        let snap = match json_client.call(DaemonRequest::GetStateSnapshot).await.unwrap() {
            DaemonResponse::StateSnapshot(s) => *s,
            other => panic!("expected StateSnapshot, got {other:?}"),
        };
        assert_eq!(snap.rail_edge, edge);
    }

    for locale in [UiLocale::EnUs, UiLocale::ZhCn] {
        let resp = json_client
            .call(DaemonRequest::SetLocale { locale })
            .await
            .unwrap();
        assert!(matches!(resp, DaemonResponse::Ack { .. }));
        let snap = match json_client.call(DaemonRequest::GetStateSnapshot).await.unwrap() {
            DaemonResponse::StateSnapshot(s) => *s,
            other => panic!("expected StateSnapshot, got {other:?}"),
        };
        assert_eq!(snap.locale, locale);
    }

    let wp_reload_ack = json_client
        .call(DaemonRequest::WallpaperReloadDisplay)
        .await
        .unwrap();
    assert!(
        matches!(wp_reload_ack, DaemonResponse::Ack { .. }),
        "WallpaperReloadDisplay failed: {wp_reload_ack:?}"
    );

    // ReloadTheme (`SetTheme` equivalent) -> GetStateSnapshot (`QuerySnapshot` equivalent)
    let alt_preset = all_presets()
        .iter()
        .find(|p| p.id == "miku_blueprint")
        .unwrap_or(&all_presets()[0])
        .id
        .to_string();
    let reload_light = json_client
        .call(DaemonRequest::ReloadTheme {
            preset: Some(alt_preset.clone()),
            dark: Some(false),
            eye_care: Some("comfort".to_string()),
            corner_profile: Some("crisp".to_string()),
            rail_edge: Some(DockEdge::Top),
            locale: Some(UiLocale::EnUs),
            opacity_override: Some(0.95),
            font_scale: Some(1.0),
            reduced_motion: None,
            clear_opacity_override: false,
            dynamic_palette: None,
            wallpaper_seed: None,
            dynamic_variant: None,
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
        })
        .await
        .unwrap();
    assert!(
        matches!(reload_light, DaemonResponse::Ack { .. }),
        "ReloadTheme light error: {reload_light:?}"
    );
    let snap_light = match json_client.call(DaemonRequest::GetStateSnapshot).await.unwrap() {
        DaemonResponse::StateSnapshot(s) => *s,
        other => panic!("expected StateSnapshot, got {other:?}"),
    };
    assert_eq!(snap_light.active_theme_preset, alt_preset);
    assert!(!snap_light.dark_mode);
    assert_eq!(snap_light.rail_edge, DockEdge::Top);
    assert_eq!(snap_light.locale, UiLocale::EnUs);

    let reload_ack = json_client
        .call(DaemonRequest::ReloadTheme {
            preset: Some(all_presets()[0].id.to_string()),
            dark: Some(true),
            eye_care: Some("comfort".to_string()),
            corner_profile: Some("soft_tactile".to_string()),
            rail_edge: Some(DockEdge::Left),
            locale: Some(UiLocale::ZhCn),
            opacity_override: Some(0.88),
            font_scale: Some(1.05),
            reduced_motion: Some(true),
            clear_opacity_override: false,
            dynamic_palette: None,
            wallpaper_seed: None,
            dynamic_variant: None,
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
        })
        .await
        .unwrap();
    assert!(
        !matches!(reload_ack, DaemonResponse::Error { .. }),
        "ReloadTheme error: {reload_ack:?}"
    );
    let snap_dark = match json_client.call(DaemonRequest::GetStateSnapshot).await.unwrap() {
        DaemonResponse::StateSnapshot(s) => *s,
        other => panic!("expected StateSnapshot, got {other:?}"),
    };
    assert_eq!(snap_dark.active_theme_preset, all_presets()[0].id);
    assert!(snap_dark.dark_mode);
    assert_eq!(snap_dark.rail_edge, DockEdge::Left);
    assert_eq!(snap_dark.locale, UiLocale::ZhCn);

    // Regression: bare empty `ReloadTheme` (`Super+Ctrl+R` / `niridesk-ctl reload`) must NOT
    // dead-code early-return; it must execute cleanly and succeed, plus newly added absolute
    // volume/brightness, night light, overamp, swatch, and live policy reload RPCs must succeed.
    for req in [
        DaemonRequest::reload_theme_simple(None, None),
        DaemonRequest::reload_theme_simple(None, Some(false)),
        DaemonRequest::ReloadTheme {
            preset: None,
            dark: Some(true),
            eye_care: None,
            corner_profile: None,
            rail_edge: None,
            locale: None,
            opacity_override: None,
            font_scale: None,
            reduced_motion: Some(false),
            clear_opacity_override: true,
            dynamic_palette: None,
            wallpaper_seed: None,
            dynamic_variant: None,
            optical_frost_ring: None,
            hue_nudge_deg: None,
            chroma_scale: None,
        },
        DaemonRequest::VolumeSet { percent: 65 },
        DaemonRequest::BrightnessSet { percent: 70 },
        DaemonRequest::SetAudioOveramp { enabled: true },
        DaemonRequest::SetNightLight {
            enabled: true,
            kelvin: Some(4200),
        },
        DaemonRequest::ReloadNotificationRules,
        DaemonRequest::ReloadPowerTimers,
        DaemonRequest::ReloadPerformancePolicy,
        DaemonRequest::ReloadRailLayout,
        DaemonRequest::RecordColorSwatch {
            r: 0x39,
            g: 0xC5,
            b: 0xBB,
        },
    ] {
        let resp = json_client.call(req).await.unwrap();
        assert!(
            matches!(resp, DaemonResponse::Ack { .. }),
            "expected Ack for live hot-reload / sync RPC, got {resp:?}"
        );
    }

    // ScreenRecordToggle (`true` -> `false`)
    let _ = bincode_client
        .call(DaemonRequest::ScreenRecordToggle)
        .await
        .unwrap();
    let rec_deadline = Instant::now() + Duration::from_secs(1);
    let mut rec_on = false;
    while Instant::now() < rec_deadline {
        if let DaemonResponse::StateSnapshot(s) =
            bincode_client.call(DaemonRequest::GetStateSnapshot).await.unwrap()
            && s.recording_active
        {
            rec_on = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(rec_on, "expected snapshot.recording_active == true");

    let _ = bincode_client
        .call(DaemonRequest::ScreenRecordToggle)
        .await
        .unwrap();
    let stop_deadline = Instant::now() + Duration::from_secs(1);
    let mut rec_off = false;
    while Instant::now() < stop_deadline {
        if let DaemonResponse::StateSnapshot(s) =
            bincode_client.call(DaemonRequest::GetStateSnapshot).await.unwrap()
            && !s.recording_active
        {
            rec_off = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(rec_off, "expected snapshot.recording_active == false");

    // Keyboard navigation on `Notifications` (`d` toggles DND, `Escape` closes) & `AiDrawer` (`Escape` closes)
    let _ = bincode_client
        .call(DaemonRequest::Surface {
            surface: ShellSurface::Notifications,
            action: SurfaceAction::Open,
        })
        .await
        .unwrap();
    let _ = bincode_client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::SyntheticKey {
            surface: ShellSurface::Notifications,
            keyval: u32::from(b'd'),
            modifiers: 0,
        }))
        .await
        .unwrap();
    let dnd_deadline = Instant::now() + Duration::from_millis(800);
    let mut dnd_on = false;
    while Instant::now() < dnd_deadline {
        if let DaemonResponse::StateSnapshot(s) =
            bincode_client.call(DaemonRequest::GetStateSnapshot).await.unwrap()
            && s.dnd_enabled
        {
            dnd_on = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(dnd_on, "expected 'd' key in Notifications to enable DND");
    let _ = bincode_client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::SyntheticKey {
            surface: ShellSurface::Notifications,
            keyval: u32::from(b'd'),
            modifiers: 0,
        }))
        .await
        .unwrap();
    let _ = bincode_client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::SyntheticKey {
            surface: ShellSurface::Notifications,
            keyval: 0xff1b,
            modifiers: 0,
        }))
        .await
        .unwrap();
    let _ = bincode_client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::SyntheticKey {
            surface: ShellSurface::AiDrawer,
            keyval: 0xff1b,
            modifiers: 0,
        }))
        .await
        .unwrap();

    // 4. Exercise MonkeyProbe ClipboardInject (corrupt PNG + secret + valid UTF-8), OSD non-focus-steal, and every theme hot-swap
    for (mime, bytes) in [
        ("image/png", b"\x89PNG\r\n\x1a\ncorrupt".to_vec()),
        ("x-kde-passwordManagerHint", b"secret".to_vec()),
        ("text/plain;charset=utf-8", b"#39C5BB".to_vec()),
    ] {
        let rep = bincode_client
            .call(DaemonRequest::MonkeyProbe(MonkeyAction::ClipboardInject {
                mime_type: mime.to_string(),
                payload: bytes,
            }))
            .await
            .unwrap();
        assert!(matches!(rep, DaemonResponse::MonkeyReport(r) if r.ok && r.warnings.is_empty()));
    }

    let _ = bincode_client
        .call(DaemonRequest::Osd(OsdPayload::Custom {
            icon: "color-swatch:#39C5BB".to_string(),
            label: "#39C5BB".to_string(),
            progress: Some(0.75),
        }))
        .await
        .unwrap();

    for preset in all_presets() {
        for dark in [true, false] {
            let rep = json_client
                .call(DaemonRequest::MonkeyProbe(MonkeyAction::ThemeCycleStep {
                    preset_id: preset.id.to_string(),
                    dark,
                }))
                .await
                .unwrap();
            match rep {
                DaemonResponse::MonkeyReport(r) => {
                    assert!(
                        r.ok && r.warnings.is_empty(),
                        "CSS warning on {} dark={dark}: {:?}",
                        preset.id,
                        r.warnings
                    );
                }
                other => panic!("unexpected ThemeCycleStep response: {other:?}"),
            }
        }
    }

    // Close all interactive surfaces and verify convergence
    for s in [
        ShellSurface::Launcher,
        ShellSurface::Clipboard,
        ShellSurface::QuickDeck,
        ShellSurface::AiDrawer,
        ShellSurface::Studio(None),
        ShellSurface::Notifications,
        ShellSurface::PowerMenu,
    ] {
        let _ = bincode_client
            .call(DaemonRequest::Surface {
                surface: s,
                action: SurfaceAction::Close,
            })
            .await
            .unwrap();
    }
    let snap = match bincode_client
        .call(DaemonRequest::GetStateSnapshot)
        .await
        .unwrap()
    {
        DaemonResponse::StateSnapshot(s) => *s,
        other => panic!("expected StateSnapshot, got {other:?}"),
    };
    assert!(snap.open_surfaces.is_empty(), "open={:?}", snap.open_surfaces);

    let health = match bincode_client
        .call(DaemonRequest::MonkeyProbe(MonkeyAction::HealthMetrics))
        .await
        .unwrap()
    {
        DaemonResponse::MonkeyReport(r) => r,
        other => panic!("expected MonkeyReport HealthMetrics, got {other:?}"),
    };
    assert!(health.ok && health.warnings.is_empty(), "health warnings={:?}", health.warnings);

    drop(bincode_client);
    drop(json_client);
    drop(ev_stream);

    // 5. Verify graceful `SIGTERM` exits with status `0` and cleans up socket!
    fixture.terminate().await;
}
