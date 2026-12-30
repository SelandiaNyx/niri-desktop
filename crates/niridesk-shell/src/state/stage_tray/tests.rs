//! Exercise the existing Stage wire sanitizer with colliding SNI paths. No bus, display,
//! private profile or privileged capability is needed for these identity checks.

use super::*;
use niridesk_ipc::stage::{StageRailState, StageRailTrayItem};
use niridesk_sys::{SniItemCategory, StateStore, UserDesktopState};

const FIRST: &str = "65f227bc-ce19-4e54-81d6-98d15f739022";
const SECOND: &str = "14af4c22-7af1-4fd8-8cc4-512e7cc84c86";

fn entry(path: &str) -> SniItemSnapshot {
    SniItemSnapshot {
        registered_id: format!(":1.6{path}"),
        bus_name: "org.example.Service".into(),
        object_path: path.into(),
        interface_name: "org.kde.StatusNotifierItem".into(),
        id: "service".into(),
        title: "same label".into(),
        category: SniItemCategory::ApplicationStatus,
        status: SniItemStatus::Active,
        icon_name: String::new(),
        icon_theme_path: None,
        icon_pixmap: None,
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: None,
        item_is_menu: false,
        menu_path: Some("/Menu".into()),
        owner_pid: Some(12),
        process_name: None,
    }
}

fn fresh() -> ShellModel {
    let mut model = ShellModel::new(
        true,
        StateStore::open_in_memory().unwrap(),
        UserDesktopState::default(),
    );
    model.snapshot.rail_visible = true;
    model.rail_layout.show_tray = true;
    model
}

fn publish(model: &mut ShellModel, scope: &str, items: Vec<SniItemSnapshot>) -> Vec<String> {
    model.publish_tray(TrayPublication::new(Arc::from(scope), items));
    let tray_items = visible(&model.tray_items)
        .filter_map(|item| model.stage_tray_key(item))
        .map(|key| StageRailTrayItem {
            item_id: key.to_owned(),
            ..Default::default()
        })
        .collect();
    StageRailState {
        tray_items,
        ..Default::default()
    }
    .sanitized()
    .tray_items
    .into_iter()
    .map(|item| item.item_id)
    .collect()
}

#[test]
fn duplicate_aliases_split_only_on_a_verified_owner_change() {
    let mut model = fresh();
    let alias = entry("/Item");
    let direct = SniItemSnapshot {
        bus_name: ":1.6".into(),
        ..alias.clone()
    };
    let sibling = SniItemSnapshot {
        bus_name: "org.example.Second".into(),
        ..alias.clone()
    };
    for pair in [
        vec![alias.clone(), direct.clone()],
        vec![direct.clone(), alias.clone()],
    ] {
        assert_eq!(publish(&mut model, FIRST, pair).len(), 1);
        assert_eq!(model.tray_items.as_slice(), std::slice::from_ref(&direct));
    }
    let keys = publish(&mut model, FIRST, vec![alias.clone(), sibling.clone()]);
    assert_eq!(keys.len(), 1);
    assert_eq!(model.stage_tray_item(&keys[0]), Some(&alias));
    let replacement = SniItemSnapshot {
        registered_id: ":1.7/Item".into(),
        ..alias
    };
    let split = publish(
        &mut model,
        SECOND,
        vec![replacement.clone(), sibling.clone()],
    );
    assert_eq!(split.len(), 2);
    assert!(model.stage_tray_item(&keys[0]).is_none());
    assert_eq!(model.stage_tray_item(&split[0]), Some(&replacement));
    assert_eq!(model.stage_tray_item(&split[1]), Some(&sibling));
}

#[test]
fn same_prefix_same_process_routes_to_exact_live_object_after_wire_sanitizing() {
    let mut model = fresh();
    let path = format!("/{}", "x".repeat(123));
    let short = entry(&path);
    let mut long = entry(&format!("{path}/Different"));
    assert_eq!(short.registered_id.len(), 128);
    assert!(long.registered_id.starts_with(&short.registered_id));
    let keys = publish(&mut model, FIRST, vec![short.clone(), long.clone()]);
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);
    for key in &keys {
        assert!(key.is_ascii() && key.len() < 128 && !key.contains('/'));
    }
    assert!(model.stage_tray_item(&short.registered_id).is_none());
    assert_eq!(model.stage_tray_item(&keys[1]), Some(&long));
    long.title = "updated".into();
    long.status = SniItemStatus::NeedsAttention;
    let after = publish(&mut model, FIRST, vec![long.clone(), short.clone()]);
    assert_eq!(after, [keys[1].clone(), keys[0].clone()]);
    assert_eq!(model.stage_tray_item(&keys[1]), Some(&long));
    publish(&mut model, FIRST, vec![short]);
    assert!(model.stage_tray_item(&keys[1]).is_none());
}

#[test]
fn pending_input_cannot_cross_role_restarts_registration_or_menu_changes() {
    let mut model = fresh();
    let original = entry("/Tray");
    let first = publish(&mut model, FIRST, vec![original.clone()]).remove(0);
    model.renew_stage_tray();
    assert!(model.stage_tray_item(&first).is_none());
    let next = publish(&mut model, FIRST, vec![original.clone()]).remove(0);
    model.rail_layout.show_tray = false;
    assert!(model.stage_tray_item(&next).is_none());
    model.rail_layout.show_tray = true;
    for replacement in [
        SniItemSnapshot {
            registered_id: ":1.7/Tray".into(),
            ..original.clone()
        },
        SniItemSnapshot {
            status: SniItemStatus::Passive,
            ..original.clone()
        },
        SniItemSnapshot {
            menu_path: Some("/Changed".into()),
            ..original.clone()
        },
        SniItemSnapshot {
            item_is_menu: true,
            ..original.clone()
        },
    ] {
        let old = publish(&mut model, FIRST, vec![original.clone()]).remove(0);
        publish(&mut model, FIRST, vec![replacement]);
        assert!(model.stage_tray_item(&old).is_none());
        publish(&mut model, FIRST, vec![original.clone()]);
        assert!(model.stage_tray_item(&old).is_none());
    }
    let old = publish(&mut model, FIRST, vec![original.clone()]).remove(0);
    publish(&mut model, SECOND, vec![original.clone()]);
    assert!(model.stage_tray_item(&old).is_none());
    let mut restarted = fresh();
    let restarted_key = publish(&mut restarted, SECOND, vec![original]).remove(0);
    assert_ne!(first, restarted_key);
    assert!(restarted.stage_tray_item(&first).is_none());
}

#[test]
fn only_current_rendered_rows_are_addressable() {
    let mut model = fresh();
    let mut rows = (0..=MAX_STAGE_RAIL_TRAY_ITEMS)
        .map(|n| entry(&format!("/Tray/{n}")))
        .collect::<Vec<_>>();
    let keys = publish(&mut model, FIRST, rows.clone());
    assert_eq!(keys.len(), MAX_STAGE_RAIL_TRAY_ITEMS);
    assert!(model.stage_tray_key(rows.last().unwrap()).is_none());
    rows.rotate_left(1);
    publish(&mut model, FIRST, rows);
    assert!(model.stage_tray_item(&keys[0]).is_none());
    assert!(model.stage_tray_item(&keys[1]).is_some());
    model.stage_tray.serial = u64::MAX;
    model.renew_stage_tray();
    assert!(model.stage_tray_item(&keys[1]).is_none());
}
