//! Exercise the real timer controls on a test display. Model data comes from
//! a private document, and the submit callback records actions without IPC.

use super::*;
use niridesk_design::{tr, validate_single_language_copy};
use std::time::{Duration, Instant};

fn find<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut items = Vec::new();
    let mut next = root.first_child();
    while let Some(widget) = next {
        next = widget.next_sibling();
        if let Ok(item) = widget.clone().downcast::<T>() {
            items.push(item);
        } else {
            items.extend(find(&widget));
        }
    }
    items
}

fn until(ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready() {
        assert!(
            Instant::now() < deadline,
            "timed out mapping timer controls"
        );
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn idle_policy_custom_rows_are_localized_independent_and_explicit() {
    let fixture = SocketWorkspace::new().unwrap();
    fs::write(
        fixture.join("power.json"),
        r#"{"lock_minutes":7,"screen_minutes":0,"suspend_minutes":60}"#,
    )
    .unwrap();
    let source = PowerTimersDocument::open_in(&fixture).unwrap();
    let saved = source.set(PowerTimer::Lock, 47).unwrap();
    crate::run_on_adw_test_thread(move || {
        let window = gtk4::Window::new();
        window.set_default_size(640, 720);
        for loc in UiLocale::ALL {
            let (card, ui, actions) = controls::build(loc);
            let submissions = Rc::new(RefCell::new(Vec::new()));
            let sink = submissions.clone();
            ui.connect_custom(move |key, value| sink.borrow_mut().push((key, value)));
            ui.update(Some(&source), Status::Ready, loc, false);
            window.set_child(Some(&card));
            window.present();
            let buttons = find::<gtk4::Button>(&card);
            let matching = |name: &str| {
                buttons
                    .iter()
                    .filter(|b| b.label().as_deref() == Some(name))
                    .cloned()
                    .collect::<Vec<_>>()
            };
            let custom = matching(tr(loc, "自定义", "Custom"));
            let save = matching(tr(loc, "保存", "Save"));
            let cancel = matching(tr(loc, "取消", "Cancel"));
            let entries = find::<gtk4::Entry>(&card);
            assert_eq!(
                (custom.len(), save.len(), cancel.len(), entries.len()),
                (3, 3, 3, 3)
            );
            until(|| custom.iter().all(|b| b.is_mapped()));
            let options = match loc {
                UiLocale::ZhCn => ["15 分钟", "30 分钟", "60 分钟", "永不休眠", "自定义"],
                UiLocale::EnUs => ["15 min", "30 min", "60 min", "Never", "Custom"],
            };
            let rows = find::<gtk4::FlowBox>(&card);
            for (index, key) in PowerTimer::ALL.into_iter().enumerate() {
                let pills = find::<gtk4::Button>(&rows[index]);
                let labels: Vec<_> = pills
                    .iter()
                    .map(|b| b.label().unwrap().to_string())
                    .collect();
                assert_eq!(labels, options);
                assert_eq!(
                    pills.iter().filter(|b| b.has_css_class("active")).count(),
                    1
                );
                assert!(pills[[4, 3, 2][index]].has_css_class("active"));
                let never = &pills[3];
                assert!(never.tooltip_text().is_some());
                assert!(
                    actions
                        .iter()
                        .any(|(b, a)| b == never && *a == Action::Set(key, 0))
                );
                custom[index].emit_clicked();
                until(|| entries[index].is_mapped());
                assert_eq!(entries[index].text().as_str(), ["7", "", "60"][index]);
                assert!(!save[index].is_sensitive());
                for invalid in ["", "0", "-1", "2.5", "71583", "715821"] {
                    entries[index].set_text(invalid);
                    assert!(!save[index].is_sensitive());
                    entries[index].emit_activate();
                }
            }
            assert!(submissions.borrow().is_empty());
            for label in find::<gtk4::Label>(&card) {
                let text = label.label();
                assert_eq!(validate_single_language_copy(loc, &text), Ok(()), "{text}");
            }
            let min_width = card.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(min_width <= 640, "{min_width}");
            entries[0].set_text("47");
            entries[1].set_text("52");
            entries[2].set_text("71582");
            assert!(save.iter().all(|b| b.is_sensitive()));
            save[0].emit_clicked();
            assert_eq!(*submissions.borrow(), [(PowerTimer::Lock, 47)]);
            ui.update(Some(&source), Status::Working, loc, false);
            assert!(custom.iter().all(|b| !b.is_sensitive()));
            entries[1].emit_activate();
            assert_eq!(submissions.borrow().len(), 1);
            ui.update(Some(&saved), Status::Ready, loc, false);
            assert!(!entries[0].is_mapped());
            assert_eq!(entries[1].text().as_str(), "52");
            entries[1].emit_activate();
            cancel[2].emit_clicked();
            assert!(!entries[2].is_mapped());
            assert_eq!(
                *submissions.borrow(),
                [(PowerTimer::Lock, 47), (PowerTimer::Screen, 52)]
            );
            custom[2].emit_clicked();
            assert_eq!(entries[2].text().as_str(), "60");
            entries[2].set_text("71582");
            entries[2].emit_activate();
            assert_eq!(
                submissions.borrow().last(),
                Some(&(PowerTimer::Suspend, 71582))
            );
            ui.update(
                Some(&saved),
                Status::Failed(ErrorKind::AlreadyExists),
                loc,
                false,
            );
            assert!(entries.iter().all(|e| !e.is_mapped()));
            ui.update(Some(&saved), Status::Ready, loc, true);
            assert!(custom.iter().all(|b| !b.is_sensitive()));
            let weak = card.downgrade();
            window.set_child(None::<&gtk4::Widget>);
            drop(card);
            assert!(weak.upgrade().is_none());
            eprintln!("IDLE_POLICY_CUSTOM_MAPPED {loc:?} min={min_width}");
        }
        window.destroy();
    });
}
