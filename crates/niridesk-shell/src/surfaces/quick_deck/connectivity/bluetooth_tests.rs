//! Synthetic Shell model and native drawer. A cached path, name or
//! address never becomes a device command. Opening requests status only.

use super::super::QuickDeckSurface;
use crate::state::{ShellModel, UiEvent};
use gtk4::prelude::*;
use niridesk_ipc::{ShellSurface, StudioTab, SurfaceAction, UiLocale};
use niridesk_sys::{BluetoothAdapterInfo, BluetoothDeviceInfo, StateStore, UserDesktopState};
use tokio::sync::mpsc;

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
    }) if card_id == "net-bluetooth"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn same_peer_on_two_radios_only_opens_a_studio_review() {
    crate::run_on_gtk_test_thread(|| {
        if !crate::init_gtk_test_display() {
            return;
        }
        let app = gtk4::Application::builder()
            .application_id("org.niridesk.Shell.BluetoothDrawerUnit")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gio::Cancellable>).unwrap();
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let deck = QuickDeckSurface::new(&app, &model, tx);
        let section = &deck.connectivity;
        for loc in UiLocale::ALL {
            model.snapshot.locale = loc;
            model.bluetooth = Default::default();
            section.sync_from_model(&model);
            assert_eq!(
                section.bt_subtitle.text(),
                niridesk_design::tr(loc, "暂不可用", "Unavailable")
            );
            section.bt_expand_btn.emit_clicked();
            assert!(matches!(rx.try_recv(), Ok(UiEvent::RefreshBluetooth)));
            assert!(rx.try_recv().is_err());
            for index in [4, 7] {
                let path = format!("/org/bluez/hci{index}");
                model.bluetooth.adapters.push(BluetoothAdapterInfo {
                    object_path: path.clone(),
                    address: format!("02:10:20:30:40:0{index}"),
                    alias: String::new(),
                    powered: index == 7,
                    discovering: false,
                });
                model.bluetooth.devices.push(BluetoothDeviceInfo {
                    object_path: format!("{path}/dev_02_11_22_33_44_55"),
                    address: "02:11:22:33:44:55".into(),
                    name: "Headset\u{202e}\nOne".into(),
                    icon: String::new(),
                    connected: index == 7,
                    trusted: false,
                    paired: true,
                    battery_percent: Some(61),
                });
            }
            section.sync_from_model(&model);
            assert!(section.bt_subtitle.text().contains("61%"));
            visit(&mut rx, &section.bt_toggle_btn);
            visit(&mut rx, &section.bt_studio_btn);
            let mut child = section.bt_list_box.first_child().unwrap();
            for radio in &model.bluetooth.adapters {
                let row = child.downcast_ref::<gtk4::Button>().unwrap();
                let label = row.child().unwrap().downcast::<gtk4::Label>().unwrap();
                assert!(row.has_css_class("nd-user-content"));
                assert!(label.has_css_class("nd-user-content"));
                assert!(label.text().contains(&radio.address));
                assert!(!label.text().contains('\u{202e}'));
                visit(&mut rx, row);
                child = child.next_sibling().unwrap();
            }
            visit(&mut rx, child.downcast_ref().unwrap());
            assert!(child.next_sibling().is_none());
            model.bluetooth.incomplete = true;
            section.sync_from_model(&model);
            assert_eq!(
                section.bt_subtitle.text(),
                niridesk_design::tr(loc, "状态不完整", "Partial status")
            );
            section.bt_expand_btn.emit_clicked();
            assert!(rx.try_recv().is_err());
            eprintln!("BLUETOOTH_DRAWER_GTK_COMPLETED");
        }
    });
}
