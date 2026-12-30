//! Verify request ordering, ownership and host invalidation offscreen. No service, seat,
//! or user profile is needed to reproduce stale responses and duplicate clicks here.

use super::*;
use niridesk_sys::{SniItemCategory, SniItemSnapshot, SniItemStatus, StateStore, UserDesktopState};

const ADDRESS: &str = ":1.12/StatusNotifierItem";
const ALIAS: &str = "org.example.Tray";

fn request() -> Arc<TrayMenuRequest> {
    TrayMenuRequest::new(
        TrayDestination {
            address: ADDRESS.into(),
            bus_name: ALIAS.into(),
        },
        Some("/Menu".into()),
        (11, 22),
        true,
    )
}

#[test]
fn a_reverse_order_reply_and_old_click_cannot_consume_the_latest_ticket() {
    let slot = TrayRequests::default();
    let old = request();
    let current = request();
    slot.install(&old, Phase::Fetching);
    slot.install(&current, Phase::Fetching);
    assert!(old.cancelled());
    assert!(!slot.take(&old, Phase::Fetching));
    assert!(slot.take(&current, Phase::Fetching));
    assert!(!slot.take(&current, Phase::Fetching));
    slot.install(&current, Phase::Presented);
    assert!(!slot.take(&old, Phase::Presented));
    assert!(!slot.take(&current, Phase::Fetching));
    assert!(slot.take(&current, Phase::Presented));
    slot.install(&current, Phase::Dispatched);
    assert!(!slot.take(&current, Phase::Presented));
    drop(slot);
    assert!(current.cancelled());
}

#[tokio::test]
async fn cancellation_wakes_active_work_and_persists_before_worker_start() {
    let slot = TrayRequests::default();
    let current = request();
    slot.install(&current, Phase::Fetching);
    let cancel = async {
        tokio::task::yield_now().await;
        slot.cancel();
    };
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        tokio::join!(current.cancellation(), cancel);
        current.cancellation().await;
    })
    .await
    .unwrap();
    assert!(!slot.take(&current, Phase::Fetching));
}

#[test]
fn same_pid_or_menu_path_cannot_substitute_a_new_connection() {
    let mut model = ShellModel::new(
        true,
        StateStore::open_in_memory().unwrap(),
        UserDesktopState::default(),
    );
    model.snapshot.rail_visible = true;
    model.rail_layout.show_tray = true;
    let request = request();
    assert!(!request.matches(&model, true));
    let item = SniItemSnapshot {
        registered_id: ADDRESS.into(),
        bus_name: ALIAS.into(),
        object_path: "/StatusNotifierItem".into(),
        interface_name: "org.kde.StatusNotifierItem".into(),
        id: "tray".into(),
        title: "tray".into(),
        status: SniItemStatus::Active,
        category: SniItemCategory::ApplicationStatus,
        icon_name: String::new(),
        icon_theme_path: None,
        icon_pixmap: None,
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: None,
        item_is_menu: false,
        menu_path: Some("/Menu".into()),
        owner_pid: Some(1234),
        process_name: None,
    };
    model.tray_items.push(item.clone());
    assert!(request.matches(&model, true));
    assert!(!request.matches(&model, false));
    model.tray_items[0].title = "unrelated tooltip refresh".into();
    model.tray_items[0].status = SniItemStatus::NeedsAttention;
    assert!(request.matches(&model, true));
    for changed in [
        SniItemSnapshot {
            status: SniItemStatus::Passive,
            ..item.clone()
        },
        SniItemSnapshot {
            bus_name: "org.example.Other".into(),
            ..item.clone()
        },
        SniItemSnapshot {
            menu_path: None,
            ..item.clone()
        },
        SniItemSnapshot {
            registered_id: ":1.13/StatusNotifierItem".into(),
            ..item.clone()
        },
        SniItemSnapshot {
            registered_id: format!("{ALIAS}/StatusNotifierItem"),
            ..item.clone()
        },
    ] {
        model.tray_items[0] = changed;
        assert!(!request.matches(&model, true));
    }
    model.tray_items[0] = item;
    model.rail_layout.show_tray = false;
    assert!(!request.matches(&model, true));
    model.rail_layout.show_tray = true;
    model.snapshot.rail_visible = false;
    assert!(!request.matches(&model, true));
}
