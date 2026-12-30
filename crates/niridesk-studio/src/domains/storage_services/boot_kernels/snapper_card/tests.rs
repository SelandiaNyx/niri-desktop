//! Exercise the local snapshot form using synthetic choices. Neither the
//! real system bus nor a snapshot is needed to test the unloaded state.
use super::*;

#[test]
fn creation_starts_disarmed_until_the_user_loads_a_volume() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let ui = layout(loc);
            assert!(!ui.create.is_sensitive() && !ui.entry.is_sensitive());
            assert!(ui.refresh.is_sensitive() && !ui.scope.is_visible());
            assert!(!ui.policy.is_visible() && ui.policy.first_child().is_none());
            let labels = [
                config_choice(0, &"w".repeat(64)),
                config_choice(1, &"w".repeat(62)),
            ];
            ui.dropdown
                .set_model(Some(&gtk4::StringList::new(&[&labels[0], &labels[1]])));
            ui.dropdown.set_visible(true);
            ui.scope.set_visible(true);
            ui.scope.set_text(&"w".repeat(128));
            let width = ui.card.measure(gtk4::Orientation::Horizontal, -1).0;
            let height = ui.card.measure(gtk4::Orientation::Vertical, 480).0;
            eprintln!("create snapshots {loc:?} min={width}px h480={height}px");
            assert!((1..=480).contains(&width));
        }
    });
}

#[test]
fn snapshot_settings_queries_find_the_existing_system_card() {
    use crate::search_jump::{JumpAction, build_jump_catalog, search_jump_catalog};
    use niridesk_ipc::StudioTab;
    let catalog = build_jump_catalog(&[]);
    for query in [
        "快照数量",
        "自动快照",
        "快照时间",
        "snapper retention",
        "snapshot minimum age",
    ] {
        assert!(
            search_jump_catalog(&catalog, query, 6)
                .iter()
                .any(|hit| matches!(
                    hit.item.action,
                    JumpAction::NavigateCard {
                        tab: StudioTab::StorageServices,
                        card_id: "storage-snapper"
                    }
                )),
            "{query}"
        );
    }
}
