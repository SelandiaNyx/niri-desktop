//! Temporary installation and detached GTK controls. No system policy,
//! elevated action, physical lid, hardware or login D-Bus name is used.

use super::*;
use niridesk_design::validate_single_language_copy;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    time::{SystemTime, UNIX_EPOCH},
};

fn fixture(with_files: bool) -> Prepared {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("nd-login-ui-{}-{stamp}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let files = ConfigFilesManager::new(root.join("niri"), root.join("xdg"), root.join("state"))
        .with_home_dir(root.join("home"))
        .with_etc_root(root.join("etc"));
    let units = root.join("etc/systemd/logind.conf.d");
    fs::create_dir_all(&units).unwrap();
    if with_files {
        for (name, body) in [
            (
                "50-niridesk-power.conf",
                "[Login]\nHandlePowerKey=suspend\nHandleLidSwitch=ignore\n",
            ),
            (
                "91-local.conf",
                "[Login]\nHandlePowerKey=lock\nHandleLidSwitchDocked=lock\n",
            ),
        ] {
            let file = units.join(name);
            fs::write(&file, body).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
        }
    }
    let review = files.review_login_power().unwrap();
    fs::remove_dir_all(root).unwrap();
    Prepared::new(review)
}

#[test]
fn login_policy_bilingual_review_and_actions_are_per_key() {
    let prepared = fixture(true);
    assert_eq!(prepared.choices.len(), Action::EDITABLE.len() - 1);
    for loc in UiLocale::ALL {
        let check = |line: &str| {
            assert_eq!(
                validate_single_language_copy(loc, line),
                Ok(()),
                "{loc:?} {line}"
            );
        };
        for key in Key::ALL {
            check(copy::key(loc, key));
            check(&copy::comparison(loc, Some(&prepared.review), None, key));
        }
        for action in [
            Action::Reboot,
            Action::Halt,
            Action::HybridSleep,
            Action::Sleep,
            Action::Kexec,
            Action::SuspendThenHibernate,
            Action::FactoryReset,
            Action::SecureAttentionKey,
        ] {
            check(copy::action(loc, action));
        }
        for issue in [
            Problem::Unavailable,
            Problem::Ambiguous,
            Problem::Unsafe,
            Problem::Private,
            Problem::Unsupported,
            Problem::Overridden,
            Problem::NoChange,
            Problem::Changed,
            Problem::Cancelled,
            Problem::HelperUnavailable,
            Problem::Unconfirmed,
            Problem::Failed,
        ] {
            check(copy::problem(loc, issue));
        }
        check(&copy::details(loc, None, None));
        let mut live = Runtime::default();
        live.block = Some(Inhibitors {
            power: true,
            lid: false,
            sleep: true,
            shutdown: false,
        });
        assert!(copy::delegation(loc, Some(live), Key::Lid).is_none());
        check(copy::delegation(loc, Some(live), Key::Power).unwrap());
        check(&copy::details(loc, Some(&prepared.review), Some(live)));
        for &(item, change) in &prepared.choices {
            assert!(matches!(item, Selection::Set(Key::Lid, _)));
            assert_eq!(change.local_before, Some(Action::Ignore));
            let text = copy::confirm(loc, change);
            assert!(text.contains(PATH));
            assert!(text.contains(copy::action(loc, Action::Ignore)));
            check(&text);
            check(&copy::confirm(
                loc,
                Change {
                    key: Key::Power,
                    local_before: Some(Action::Lock),
                    local_after: None,
                    configured_before: Some(Action::Lock),
                    configured_after: None,
                    create: false,
                    remove: true,
                },
            ));
        }
    }
}

fn controls(row: &gtk4::Widget) -> Vec<(gtk4::DropDown, gtk4::Button)> {
    let mut result = Vec::new();
    let mut child = row.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if widget.is::<gtk4::DropDown>() {
            result.push((
                widget.downcast().unwrap(),
                child.clone().unwrap().downcast().unwrap(),
            ));
        } else {
            result.extend(controls(&widget));
        }
    }
    result
}

#[test]
fn login_policy_widgets_expire_reviews_and_disable_unverified_or_read_only_edits() {
    let prepared = fixture(true);
    let empty = fixture(false);
    crate::run_on_adw_test_thread(move || {
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            gtk4::Overlay::new(),
            niridesk_ipc::StudioTab::PerformanceGaming,
        );
        let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
        for loc in UiLocale::ALL {
            for readonly in [true, false] {
                rt.read_only_mode = readonly;
                let (root, panel) = assemble(&rt, &coord, loc);
                assert!(!panel.details.is_visible() && !panel.status.is_visible());
                panel.check.upgrade().unwrap().emit_clicked();
                assert!(!panel.busy.get());
                panel.show(Err(Problem::Private), None, None);
                assert!(!panel.rows.is_visible());
                assert!(
                    panel
                        .status
                        .text()
                        .contains(copy::problem(loc, Problem::Private))
                );
                panel.show(Err(Problem::Unsafe), Some(Runtime::default()), None);
                assert!(panel.rows.is_visible() && panel.details.is_visible());
                assert!(controls(panel.rows.upcast_ref()).is_empty());
                panel.show(Ok(empty.clone()), Some(Runtime::default()), None);
                assert!(controls(panel.rows.upcast_ref()).is_empty());
                panel.show(Ok(prepared.clone()), None, None);
                let choices = controls(panel.rows.upcast_ref());
                assert_eq!(choices.len(), usize::from(!readonly));
                for (dropdown, button) in &choices {
                    assert!(!button.is_sensitive());
                    dropdown.set_selected(1);
                    assert!(button.is_sensitive());
                    button.emit_clicked();
                    assert!(!panel.busy.get());
                    dropdown.set_selected(0);
                    assert!(!button.is_sensitive());
                }
                for expanded in [false, true] {
                    panel.details.set_expanded(expanded);
                    let width = root.measure(gtk4::Orientation::Horizontal, -1).0;
                    eprintln!("Login policy {loc:?} width {width}");
                    assert!(width <= 728);
                }
                let epoch = panel.generation.get();
                panel.clear();
                assert_ne!(epoch, panel.generation.get());
                assert!(panel.rows.first_child().is_none());
                assert!(panel.text.text().is_empty() && !panel.details.is_expanded());
                for (dropdown, button) in &choices {
                    dropdown.set_selected(1);
                    button.emit_clicked();
                    assert!(!panel.busy.get());
                }
                let weak = Rc::downgrade(&panel);
                drop(root);
                drop(panel);
                assert!(weak.upgrade().is_none());
            }
        }
    })
}
