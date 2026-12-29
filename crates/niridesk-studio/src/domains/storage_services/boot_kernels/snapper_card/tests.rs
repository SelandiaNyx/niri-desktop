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
