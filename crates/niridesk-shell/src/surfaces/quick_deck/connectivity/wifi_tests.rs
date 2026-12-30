//! Exercise the real drawer with an in-memory desktop and no backend.
//! Only the explicit scan button may ask for radio activity. Active and
//! idle hotspots with identical names both open a fresh Studio review.

use super::super::QuickDeckSurface;
use crate::state::{ShellModel, UiEvent, WifiCache};
use gtk4::prelude::*;
use niridesk_ipc::{ShellSurface, StudioTab, SurfaceAction, UiLocale};
use niridesk_sys::{NetworkStatus, StateStore, UserDesktopState, WifiAccessPoint, WifiSecurity};
use tokio::sync::mpsc;

fn status() -> NetworkStatus {
    NetworkStatus {
        nm_state: 70,
        connected: true,
        connectivity: 4,
        primary_connection_type: "802-11-wireless".into(),
        wifi_enabled: true,
        wifi_hardware_enabled: true,
        active_ssid: Some("Cafe".into()),
        vpn_active: false,
        active_vpn_names: Vec::new(),
    }
}

fn visit(rx: &mut mpsc::UnboundedReceiver<UiEvent>, action: &gtk4::Button) {
    action.emit_clicked();
    assert!(matches!(
        rx.try_recv(),
        Ok(UiEvent::Surface {
            surface: ShellSurface::QuickDeck,
            action: SurfaceAction::Close,
        })
    ));
    assert!(matches!(rx.try_recv(), Ok(UiEvent::OpenStudioCard {
        tab: StudioTab::NetworkRemote, card_id
    }) if card_id == "net-wifi"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn opening_is_passive_and_rows_route_to_studio_without_an_ssid() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.WifiDrawerUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, tx);
        let section = &deck.connectivity;
        assert!(rx.try_recv().is_err());
        for loc in UiLocale::ALL {
            model.snapshot.locale = loc;
            section.wifi_expand_btn.emit_clicked();
            assert!(matches!(rx.try_recv(), Ok(UiEvent::RefreshWifiCache)));
            assert!(rx.try_recv().is_err());
            let cache = WifiCache::Read {
                revision: 9,
                scan_allowed: true,
                partial: false,
            };
            let rows = [true, false]
                .into_iter()
                .map(|active| WifiAccessPoint {
                    ap_path: format!("/ap/{}", u8::from(active)),
                    device_path: "/device/1".into(),
                    ssid: "Cafe\u{202e}\n📶".into(),
                    signal_percent: 99,
                    security: WifiSecurity::Wpa2,
                    frequency_mhz: 5180,
                    active,
                })
                .collect();
            model.receive_wifi(Some(status()), rows, cache, None);
            assert!(model.wifi_scan_revision().is_none());
            // Only flip the in-memory presentation flag. There is no
            // command worker, bus connection or NetworkManager client.
            model.ephemeral = false;
            section.sync_from_model(&model);
            visit(&mut rx, &section.wifi_toggle_btn);
            visit(&mut rx, &section.wifi_studio_btn);
            let mut row = section.wifi_list_box.first_child().unwrap();
            for _ in 0..2 {
                row = row.next_sibling().unwrap();
                let button = row.downcast_ref::<gtk4::Button>().unwrap();
                assert!(button.has_css_class("nd-user-content"));
                let hint = button.tooltip_text().unwrap();
                assert!(hint.contains("Cafe 📶"));
                assert!(!hint.contains('\u{202e}'));
                visit(&mut rx, button);
            }
            let scan = row
                .next_sibling()
                .unwrap()
                .downcast::<gtk4::Button>()
                .unwrap();
            assert!(scan.is_sensitive());
            scan.emit_clicked();
            assert!(matches!(rx.try_recv(), Ok(UiEvent::RefreshWifiScan(9))));
            assert!(rx.try_recv().is_err());
            model.wifi_scanning = true;
            model.receive_wifi(Some(status()), vec![], cache, None);
            assert!(model.wifi_scanning);
            assert!(model.wifi_scan_revision().is_none());
            model.receive_wifi(None, vec![], WifiCache::Unavailable, Some(false));
            assert!(!model.wifi_scanning && model.wifi_scan_failed);
            section.sync_from_model(&model);
            assert!(!section.wifi_list_box.last_child().unwrap().is_sensitive());
            model.ephemeral = true;
            section.wifi_expand_btn.emit_clicked();
            assert!(rx.try_recv().is_err());
            eprintln!("WIFI_DRAWER_GTK_COMPLETED");
        }
    });
}
