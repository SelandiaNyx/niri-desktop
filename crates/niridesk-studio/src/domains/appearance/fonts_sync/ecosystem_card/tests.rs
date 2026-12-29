//! Private, unmapped widgets only. No external application is contacted.
use super::*;
use niridesk_sys::theme_publication::TARGETS;

#[test]
fn target_controls_fit_both_locales() {
    crate::run_on_adw_test_thread(|| {
        for locale in UiLocale::ALL {
            let (card, ui) = Widgets::build(locale);
            ui.show_probes(
                TARGETS.iter().map(|t| (t.app(), Ok(true))).collect(),
                locale,
            );
            let mut seen = 0;
            for (name, _, badge) in &ui.chips {
                let choices = ui.select(name, locale);
                assert!(badge.text().ends_with(&format!(" {0}/{0}", choices.len())));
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

#[test]
fn summary_covers_new_applications_and_keeps_manual_files_separate() {
    use niridesk_sys::theme_publication::App;
    crate::run_on_adw_test_thread(|| {
        let (_card, ui) = Widgets::build(UiLocale::EnUs);
        let badge = |name| {
            ui.chips
                .iter()
                .find(|(n, _, _)| *n == name)
                .unwrap()
                .2
                .text()
        };
        ui.show_probes(
            vec![
                (App::Nvim, Ok(false)),
                (App::Yazi, Ok(true)),
                (App::Gtk3, Ok(false)),
                (App::Gtk4, Ok(true)),
                (App::Qt, Err(Issue::UnsafeFile)),
                (App::Kde, Ok(true)),
            ],
            UiLocale::EnUs,
        );
        assert_eq!(badge("Neovim"), "Manual");
        assert_eq!(badge("Yazi"), "Auto 1/1");
        assert_eq!(badge("GTK3/GTK4"), "Auto 1/2");
        assert_eq!(badge("Qt6/KDE"), "Review");
        assert_eq!(badge("Fish"), "Unknown");
    });
}
