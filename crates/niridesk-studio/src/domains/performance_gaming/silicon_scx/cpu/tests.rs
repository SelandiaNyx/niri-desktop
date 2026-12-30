//! The mapped GTK case uses two synthetic policies with the same name,
//! sparse hardware membership and an inverted, independent global toggle.
//! There is no helper authority in this fixture, even on acceptance.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::deep_kernel::cpu_power::{Block, PolicyIssue};
use std::time::{Duration, Instant};

fn field(key: Key, value: &str, choices: &[&str]) -> Control {
    Control {
        key,
        current: Some(value.into()),
        choices: choices.iter().map(|v| v.to_string()).collect(),
        action: Err(Block::ReadOnly),
    }
}

fn page() -> Page {
    let policy = |id, online, related| Policy {
        id,
        online,
        related,
        driver: "test-driver".into(),
        governor: field(
            Key::Governor(id),
            "powersave",
            &["powersave", "performance"],
        ),
        preference: None,
        boost: None,
    };
    let settings = Inventory {
        policies: vec![
            policy(2, vec![3, 4, 10], vec![2, 3, 4, 10]),
            policy(128, vec![128], vec![128]),
        ],
        global: vec![field(Key::NoTurbo, "0", &["0", "1"])],
        partial: false,
        online: vec![3, 4, 10, 128],
        present: vec![2, 3, 4, 10, 128],
        offline_policies: vec![],
    };
    let mut access: BTreeMap<_, _> = settings
        .controls()
        .map(|c| (c.key, Ok(Grant::Demo)))
        .collect();
    // An offline member blocks the whole-machine switch.
    access.insert(Key::NoTurbo, Err(Issue::Blocked(Block::Unverified)));
    Page { settings, access }
}

#[test]
fn complete_sparse_scope_and_typed_bilingual_results() {
    assert_eq!(
        copy::members(vec![2, 2, 1, 3, 8, u32::MAX]),
        "1–3, 8, 4294967295"
    );
    let page = page();
    for loc in UiLocale::ALL {
        let check =
            |text: &str| assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
        check(copy::coverage(loc));
        check(copy::lifetime(loc));
        for issue in [
            Issue::Unsupported,
            Issue::Unavailable,
            Issue::NoHelper,
            Issue::NoSession,
            Issue::InvalidSelection,
            Issue::Changed,
            Issue::Cancelled,
            Issue::Denied,
            Issue::Unconfirmed,
        ] {
            check(copy::problem(loc, issue));
        }
        for block in [
            Block::Unverified,
            Block::ReadOnly,
            Block::NoAlternative,
            Block::NoRestore,
            Block::CoupledPreference,
            Block::PerformanceLock,
            Block::DynamicPreference,
            Block::ConflictingBoost,
            Block::BoostGate,
            Block::MinimumLimit,
            Block::Policy(PolicyIssue::Unavailable),
            Block::Policy(PolicyIssue::Ppd),
            Block::Policy(PolicyIssue::Manager("tuned.service")),
        ] {
            check(copy::problem(loc, Issue::Blocked(block)));
        }
        let rows = &page.settings.policies;
        let one = copy::scope(loc, Some(&rows[0]), &page.settings);
        assert!(one.contains("3–4, 10") && one.contains("2–4, 10") && !one.contains("128"));
        let all = copy::scope(loc, None, &page.settings);
        assert!(all.contains("3–4, 10, 128") && all.contains("2–4, 10, 128"));
        check(&all);
        for key in [
            Key::Governor(1),
            Key::Preference(2),
            Key::Boost(2),
            Key::GlobalBoost,
            Key::NoTurbo,
        ] {
            check(copy::title(loc, key));
            check(&copy::value(loc, key, None, false));
        }
        assert_eq!(
            copy::value(loc, Key::NoTurbo, Some("0"), false),
            copy::value(loc, Key::Boost(2), Some("1"), false)
        );
        assert_ne!(
            copy::value(loc, Key::NoTurbo, Some("0"), false),
            copy::value(loc, Key::GlobalBoost, Some("0"), false)
        );
        check(&copy::value(loc, Key::Preference(1), Some("dynamic"), true));
    }
}

fn find<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut items = Vec::new();
    let mut child = root.first_child();
    while let Some(node) = child {
        child = node.next_sibling();
        if let Ok(value) = node.clone().downcast::<T>() {
            items.push(value);
        } else {
            items.extend(find(&node));
        }
    }
    items
}

fn until(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    let main = glib::MainContext::default();
    while !ready() {
        assert!(
            Instant::now() < end,
            "private processor policy widgets did not settle"
        );
        let _ = main.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn mapped<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    find::<T>(root)
        .into_iter()
        .filter(|w| w.is_mapped())
        .collect()
}

fn dialog(panel: &Panel) -> libadwaita::AlertDialog {
    panel.prompt.borrow().as_ref().unwrap().upgrade().unwrap()
}

fn review(root: &impl IsA<gtk4::Widget>, loc: UiLocale) -> gtk4::Button {
    mapped::<gtk4::Button>(root)
        .into_iter()
        .find(|b| b.label().as_deref() == Some(tr(loc, "审阅", "Review")))
        .unwrap()
}

#[test]
fn mapped_groups_require_selection_cancel_and_expire_before_authorization() {
    crate::run_on_adw_test_thread(move || {
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            gtk4::Overlay::new(),
            niridesk_ipc::StudioTab::PerformanceGaming,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            rt.read_only_mode = true;
            let (_root, preview) = assemble(&rt, &coord, loc);
            assert!(!preview.check.upgrade().unwrap().is_sensitive());
            preview.show(Ok(page()), None, None);
            assert!(
                find::<gtk4::Button>(&preview.rows)
                    .into_iter()
                    .all(|b| b.label().as_deref() != Some(tr(loc, "审阅", "Review")))
            );
            rt.read_only_mode = false;
            let (root, panel) = assemble(&rt, &coord, loc);
            let window = libadwaita::Window::builder()
                .default_width(680)
                .default_height(600)
                .content(&root)
                .build();
            window.present();
            until(|| root.is_mapped());
            assert!(!panel.rows.is_visible() && !panel.busy.get());
            panel.show(Ok(page()), None, None);
            let expanders = find::<gtk4::Expander>(&panel.rows);
            assert_eq!(expanders.len(), 2);
            assert!(expanders.iter().all(|e| !e.is_expanded()));
            let picks = mapped::<gtk4::DropDown>(&panel.rows);
            assert_eq!(picks.len(), 1);
            assert_eq!(picks[0].selected(), 0);
            picks[0].set_selected(1);
            until(|| mapped::<gtk4::DropDown>(&panel.rows).len() == 2);
            let pick = mapped::<gtk4::DropDown>(&panel.rows).remove(1);
            let button = review(&panel.rows, loc);
            assert!(!button.is_sensitive());
            pick.set_selected(2); // the reviewed prior value, not an implicit preset
            button.emit_clicked();
            let prompt = dialog(&panel);
            assert_eq!(prompt.close_response().as_str(), "cancel");
            assert_eq!(prompt.default_response().as_deref(), Some("cancel"));
            assert!(
                find::<gtk4::Label>(&prompt)
                    .iter()
                    .any(|l| l.text().contains("2–4, 10")
                        && !l.text().contains("128")
                        && l.text().contains("→"))
            );
            prompt.force_close();
            until(|| panel.prompt.borrow().is_none());
            assert!(!panel.busy.get());
            picks[0].set_selected(0);
            button.emit_clicked();
            assert!(panel.prompt.borrow().is_none());
            // Re-read after a synthetic hotplug. Explicitly inspect
            // the global scope again even when all members are online.
            let mut next = page();
            next.settings.online = next.settings.present.clone();
            next.settings.policies[0].online = next.settings.policies[0].related.clone();
            next.access.insert(Key::NoTurbo, Ok(Grant::Demo));
            panel.show(Ok(next), None, None);
            let current = find::<gtk4::Expander>(&panel.rows);
            current[0].set_expanded(true);
            until(|| mapped::<gtk4::DropDown>(&panel.rows).len() == 2);
            let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!(width <= 728, "processor settings need {width}px");
            mapped::<gtk4::DropDown>(&panel.rows)[1].set_selected(1);
            review(&panel.rows, loc).emit_clicked();
            let global = dialog(&panel);
            assert!(
                find::<gtk4::Label>(&global)
                    .iter()
                    .any(|l| l.text().contains("2–4, 10, 128") && l.text().contains("→"))
            );
            let token = Arc::new(AtomicBool::new(true));
            panel.active.replace(Some(token.clone()));
            root.set_visible(false);
            until(|| !root.is_mapped() && panel.prompt.borrow().is_none());
            assert!(!token.load(Ordering::Acquire));
            assert!(!panel.rows.is_visible());
            assert!(!panel.busy.get());
            window.close();
            let weak = Rc::downgrade(&panel);
            drop(panel);
            drop(window);
            drop(root);
            until(|| weak.upgrade().is_none());
            eprintln!("CPU_MAPPED_GTK_COMPLETED {loc:?} width={width}");
        }
    });
}
