//! Real Fcitx5 card widgets with no StudioRuntime. Never probe services,
//! files or environment variables, start the IME, or send a D-Bus call.

use super::super::helpers::{CloudBackendChoice, TriggerHotkeyChoice};
use super::*;
use gtk4::prelude::*;

#[test]
fn input_card_is_bounded_and_refresh_never_opts_into_cloud_or_overwrites_a_draft() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let (card, actions, body) = frame(loc);
            let t1 = tier1_sections::build_tier1_sections(&actions, &body, false, "", loc);
            let (info, undo, keep) = super::super::review::controls(&body, loc);
            info.set_text(&"warning ".repeat(32));
            undo.set_visible(true);
            keep.set_visible(true);
            let core = Rc::new(RefCell::new(Fcitx5CoreConfig {
                trigger_keys: vec!["Custom".into(), "Hangul".into()],
                ..Default::default()
            }));
            let panel = Rc::new(RefCell::new(Fcitx5UiConfig::default()));
            let pinyin = Rc::new(RefCell::new(Fcitx5PinyinConfig {
                cloud_backend: "UnknownService".into(),
                ..Default::default()
            }));
            let t2 =
                tier2_sections::build_tier2_sections(&body, &core, &panel, &pinyin, false, "", loc);
            assert!(!t1.reload_btn.is_sensitive() && !t2.cloud_sw.is_active());
            let backend = t2.cloud_backend_seg.downgrade();
            backend.set_active(CloudBackendChoice::Baidu);
            backend.clear_active();
            assert_eq!(pinyin.borrow().cloud_backend, "UnknownService");
            assert!(!pinyin.borrow().cloud_pinyin_enabled);
            let hotkey = t2.hotkey_seg.downgrade();
            hotkey.set_active(TriggerHotkeyChoice::CtrlSpace);
            hotkey.clear_active();
            assert_eq!(core.borrow().trigger_keys, ["Custom", "Hangul"]);
            let button = t2
                .hotkey_seg
                .container
                .first_child()
                .unwrap()
                .downcast::<gtk4::ToggleButton>()
                .unwrap();
            button.set_active(true);
            assert_eq!(core.borrow().trigger_keys, ["Control+space", "Hangul"]);
            assert_eq!(t2.page_size_spin.value_as_int(), 5);
            assert_eq!(t2.page_size_spin.adjustment().lower(), 1.0);
            let min = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(min <= 728, "{loc:?}: {min}");
            eprintln!("FCITX_GTK_COMPLETED {loc:?} min={min}");
        }
    });
}
