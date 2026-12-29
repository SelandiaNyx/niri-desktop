//! Detached GTK widgets and a private synthetic policy. No service starts,
//! authorization, executable invocation, sysfs queries or live defaults.

use super::*;
use niridesk_design::validate_single_language_copy;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    time::{SystemTime, UNIX_EPOCH},
};

fn fixture() -> Prepared {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("nd-sched-ui-{}-{stamp}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
    let files = ConfigFilesManager::new(root.join("niri"), root.join("xdg"), root.join("state"))
        .with_home_dir(root.join("home"))
        .with_etc_root(root.join("etc"));
    let put = |name: &str, data: &[u8], mode| {
        let file = root.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, data).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
    };
    symlink("usr/bin", root.join("bin")).unwrap();
    for name in ["bash", "scx_lavd", "scx_cosmos"] {
        let mut bytes = [0; 20];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..].copy_from_slice(&[3, 0, 62, 0]);
        put(&format!("usr/bin/{name}"), &bytes, 0o755);
    }
    put("usr/lib/systemd/system/scx.service", b"[Unit]\nDescription=service\n[Service]\nType=simple\nEnvironmentFile=/etc/default/scx\nExecStart=/bin/bash -c 'exec ${SCX_SCHEDULER_OVERRIDE:-$SCX_SCHEDULER} ${SCX_FLAGS_OVERRIDE:-$SCX_FLAGS} '\n", 0o644);
    put(
        "etc/default/scx",
        b"# user comment\nSCX_SCHEDULER=scx_cosmos\n",
        0o644,
    );
    let review = files.review_scx_service().unwrap();
    fs::remove_dir_all(root).unwrap();
    Prepared::new(review)
}

#[test]
fn scx_policy_copy_explains_both_names_and_never_exposes_user_comments() {
    let prepared = fixture();
    assert_eq!(
        prepared.choices,
        vec![(Selection::Set(Scheduler::Lavd), Some(Scheduler::Lavd))]
    );
    for loc in UiLocale::ALL {
        let check = |text: &str| {
            assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
            assert!(!text.contains("user comment"));
        };
        check(copy::effects(loc));
        check(&copy::summary(loc, &prepared));
        let modal = copy::confirm(loc, &prepared.review, Some(Scheduler::Lavd));
        check(&modal);
        assert!(modal.contains("/usr/bin/scx_cosmos → /usr/bin/scx_lavd"));
        assert!(modal.contains("/etc/default/scx"));
        assert!(modal.contains("scx.service"));
        for issue in [
            Problem::Missing,
            Problem::VendorOnly,
            Problem::Unsafe,
            Problem::Private,
            Problem::Format,
            Problem::MultipleFiles,
            Problem::Unit,
            Problem::Program,
            Problem::NoChange,
            Problem::Changed,
            Problem::Cancelled,
            Problem::HelperUnavailable,
            Problem::Unconfirmed,
            Problem::Failed,
        ] {
            check(copy::problem(loc, issue));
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
fn scx_policy_widgets_protect_the_second_backend_and_expire_stale_prompts() {
    let prepared = fixture();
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
                assert!(!panel.rows.is_visible() && !panel.status.is_visible());
                panel.check.upgrade().unwrap().emit_clicked();
                assert!(!panel.busy.get());
                panel.show(
                    Err(Problem::Private),
                    Err(Problem::MultipleFiles),
                    Some(Err(Problem::Changed)),
                );
                assert_eq!(panel.status.text(), copy::problem(loc, Problem::Changed));
                assert!(controls(panel.rows.upcast_ref()).is_empty());
                panel.show(Ok(prepared.clone()), Err(Problem::VendorOnly), None);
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
                    eprintln!("SCX policy {loc:?} width {width}");
                    assert!(width <= 728);
                }
                let epoch = panel.generation.get();
                panel.clear();
                assert_ne!(epoch, panel.generation.get());
                assert!(panel.rows.first_child().is_none() && !panel.details.is_expanded());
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
