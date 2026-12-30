//! Bilingual copy and real GTK picker. No container targets, observations,
//! external commands or policy helpers are constructed in these tests.

use super::*;
use niridesk_design::validate_single_language_copy;
use std::time::{Duration, Instant};

#[test]
fn exact_period_inheritance_and_errors_in_each_locale() {
    for loc in UiLocale::ALL {
        let check =
            |text: &str| assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
        check(copy::lifetime(loc));
        for issue in [
            Issue::Unsupported,
            Issue::Denied,
            Issue::Changed,
            Issue::NoHelper,
            Issue::NoSession,
            Issue::Invalid,
            Issue::Cancelled,
            Issue::Unconfirmed,
        ] {
            check(copy::problem(loc, issue));
        }
        let text = copy::before_after(loc, &Limit::Time(None), &Limit::Time(Some(42371)), 80000);
        check(&text);
        assert!(text.contains("42371") && text.contains("80") && text.contains('→'));
        let text = copy::before_after(
            loc,
            &Limit::Cores("4,9-12".into()),
            &Limit::Cores(String::new()),
            0,
        );
        check(&text);
        assert!(
            text.contains("4,9-12") && text.contains(tr(loc, "继承上级", "Inherit from parent"))
        );
    }
}

fn until(ready: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    let end = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(Instant::now() < end, "container review did not settle");
        let _ = context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn mapped_picker_has_no_default_write_and_keeps_manual_and_fixed_targets_separate() {
    use editor::{Editor, OptionRow};
    crate::run_on_adw_test_thread(move || {
        for loc in UiLocale::ALL {
            let window = libadwaita::Window::builder()
                .default_width(650)
                .default_height(580)
                .build();
            window.present();
            until(|| window.is_mapped());
            let area = gtk4::Box::new(gtk4::Orientation::Vertical, 9);
            let text = line(&format!(
                "{}\n/user.slice/user-24830.slice/user@24830.service/user.slice/libpod-{}.scope",
                "测".repeat(128),
                "a".repeat(64)
            ));
            assert!(text.has_css_class("nd-user-content"));
            area.append(&text);
            let prompt = dialog(
                loc,
                tr(loc, "本次运行的处理器限制", "CPU limits for this run"),
                &area,
            );
            prompt.add_response("review", tr(loc, "审阅", "Review"));
            let fixed = Choice::Set(Limit::Time(Some(40000)));
            let rows = vec![
                (
                    tr(loc, "选择一项更改", "Choose one change").to_owned(),
                    OptionRow::Placeholder,
                ),
                (
                    tr(loc, "自选核心编号", "Choose core IDs").to_owned(),
                    OptionRow::CoreList,
                ),
                ("50%".into(), OptionRow::Exact(fixed.clone())),
            ];
            let editor = Editor::install(loc, &prompt, rows, "0,2-3");
            area.append(&editor.area);
            let done = Rc::new(Cell::new(false));
            let closed = done.clone();
            prompt
                .clone()
                .choose(Some(&window), gtk4::gio::Cancellable::NONE, move |r| {
                    assert_eq!(r.as_str(), "cancel");
                    closed.set(true);
                });
            until(|| editor.menu.is_mapped());
            assert_eq!(prompt.default_response().as_deref(), Some("cancel"));
            assert_eq!(prompt.close_response().as_str(), "cancel");
            assert!(!prompt.is_response_enabled("review"));
            assert_eq!(editor.selected(), None);
            editor.menu.set_selected(1);
            assert!(prompt.is_response_enabled("review"));
            until(|| editor.field.is_mapped());
            editor.field.set_text("2-3");
            assert_eq!(
                editor.selected(),
                Some(Choice::Set(Limit::Cores("2-3".into())))
            );
            editor.menu.set_selected(2);
            assert!(!gtk4::prelude::WidgetExt::is_visible(&editor.field));
            assert_eq!(editor.selected(), Some(fixed));
            let width = area.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728, "container picker requires {width}px");
            editor.menu.set_selected(0);
            assert!(!prompt.is_response_enabled("review"));
            prompt.force_close();
            until(|| done.get());
            window.close();
            eprintln!("MAPPED_CONTAINER_PICKER locale={loc:?} width={width} cancel=true");
        }
    });
}
