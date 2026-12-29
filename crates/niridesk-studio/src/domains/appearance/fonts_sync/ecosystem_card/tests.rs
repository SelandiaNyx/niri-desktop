//! Private, unmapped widgets only. No external application is contacted.
use super::*;
use niridesk_sys::theme_publication::TARGETS;

#[test]
fn target_controls_fit_both_locales() {
    crate::run_on_adw_test_thread(|| {
        for locale in UiLocale::ALL {
            let (card, ui) = Widgets::build(locale);
            let mut seen = 0;
            for (name, _, _) in &ui.chips {
                let choices = ui.select(name, locale);
                for target in choices {
                    seen += 1;
                    ui.path.set_text(&copy::path(target));
                    ui.help.set_text(copy::warning(target, locale));
                    assert!(card.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
                }
            }
            assert_eq!(seen, TARGETS.len());
        }
    });
}
