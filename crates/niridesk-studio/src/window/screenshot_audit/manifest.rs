//! Static export names and routing. Keep historical file names for callers.
//! Only these basenames may enter the destination transaction, never UI text.

use niridesk_ipc::{StudioTab, UiLocale};

#[derive(Clone, Copy)]
pub(super) struct Step {
    pub tab: StudioTab,
    pub anchor: Option<&'static str>,
    pub locale: UiLocale,
    pub name: &'static str,
}

struct Page {
    tab: StudioTab,
    anchor: Option<&'static str>,
    zh: &'static str,
    en: &'static str,
}

const PAGES: &[Page] = &[
    Page {
        tab: StudioTab::Home,
        anchor: None,
        zh: "studio-00-home-zh.png",
        en: "studio-00-home-en.png",
    },
    Page {
        tab: StudioTab::Appearance,
        anchor: None,
        zh: "studio-01-appearance-zh.png",
        en: "studio-02-appearance-en.png",
    },
    Page {
        tab: StudioTab::Wallpapers,
        anchor: None,
        zh: "studio-03-wallpapers-workshop.png",
        en: "studio-03-wallpapers-workshop-en.png",
    },
    Page {
        tab: StudioTab::DisplayInput,
        anchor: None,
        zh: "studio-04-display-input.png",
        en: "studio-04-display-input-en.png",
    },
    Page {
        tab: StudioTab::AudioCapture,
        anchor: Some("audio-master"),
        zh: "studio-05-audio-capture.png",
        en: "studio-05e-audio-devices-en.png",
    },
    Page {
        tab: StudioTab::AudioCapture,
        anchor: Some("audio-input-quantum"),
        zh: "studio-05b-audio-mixer.png",
        en: "studio-05b-audio-mixer-en.png",
    },
    Page {
        tab: StudioTab::AudioCapture,
        anchor: Some("capture-center"),
        zh: "studio-05c-audio-capture-rec.png",
        en: "studio-05c-audio-capture-rec-en.png",
    },
    Page {
        tab: StudioTab::AudioCapture,
        anchor: Some("capture-ocr-swatches"),
        zh: "studio-05d-audio-ocr-colors.png",
        en: "studio-05d-audio-ocr-colors-en.png",
    },
    Page {
        tab: StudioTab::NetworkRemote,
        anchor: None,
        zh: "studio-06-network-remote.png",
        en: "studio-06-network-remote-en.png",
    },
    Page {
        tab: StudioTab::PerformanceGaming,
        anchor: None,
        zh: "studio-07-performance-gaming.png",
        en: "studio-07-performance-gaming-en.png",
    },
    Page {
        tab: StudioTab::StorageServices,
        anchor: None,
        zh: "studio-08-storage-services.png",
        en: "studio-08-storage-services-en.png",
    },
    Page {
        tab: StudioTab::PackagesSecurity,
        anchor: None,
        zh: "studio-09-packages-security.png",
        en: "studio-09-packages-security-en.png",
    },
    Page {
        tab: StudioTab::NotificationsKeybinds,
        anchor: None,
        zh: "studio-10-notifications-keybinds.png",
        en: "studio-10-notifications-keybinds-en.png",
    },
    Page {
        tab: StudioTab::ConfigsAudit,
        anchor: None,
        zh: "studio-11-configs-audit-zh.png",
        en: "studio-12-configs-audit-en.png",
    },
];

pub(super) fn steps() -> impl Iterator<Item = Step> {
    // Switching locale rebuilds every page. Only do that once per language.
    [UiLocale::ZhCn, UiLocale::EnUs]
        .into_iter()
        .flat_map(|locale| {
            PAGES.iter().map(move |page| Step {
                tab: page.tab,
                anchor: page.anchor,
                locale,
                name: match locale {
                    UiLocale::ZhCn => page.zh,
                    UiLocale::EnUs => page.en,
                },
            })
        })
}

#[test]
fn complete_bilingual_gallery_has_unique_names_and_registered_targets() {
    let mut names = std::collections::BTreeSet::new();
    for step in steps() {
        assert!(names.insert(step.name));
        assert!(step.name.starts_with("studio-") && step.name.ends_with(".png"));
        assert!(
            step.name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
        );
        if let Some(id) = step.anchor {
            assert_eq!(crate::resolve_card_tab(id), Some(step.tab));
        }
    }
    for tab in StudioTab::ALL {
        for locale in [UiLocale::ZhCn, UiLocale::EnUs] {
            let page = steps().filter(|s| s.tab == tab && s.locale == locale);
            assert_eq!(
                page.count(),
                if tab == StudioTab::AudioCapture { 4 } else { 1 }
            );
        }
    }
    assert_eq!(names.len(), 28);
}
