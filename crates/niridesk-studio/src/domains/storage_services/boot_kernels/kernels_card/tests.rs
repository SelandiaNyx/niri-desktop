//! Fixture-only boot cards. No live loader, EFI files, credentials or
//! services are inspected, even when a real display is available.

use super::*;
use niridesk_design::validate_single_language_copy;
use niridesk_sys::{
    BootEvidenceIssue as E, BootKernelStatus, BootloaderKind, GrubSelection as G,
    InstalledKernelEntry,
};

#[test]
fn confirmation_requires_the_exact_final_entry_and_a_recoverable_change() {
    let applied = || {
        Some(Ok(Receipt {
            id: "linux.conf".into(),
            undo: false,
        }))
    };
    for fresh in [
        Err(BootIssue::Unavailable),
        Ok(None),
        Ok(Some(("linux-lts.conf", true))),
        Ok(Some(("linux.conf", false))),
    ] {
        assert_eq!(
            confirmation(applied(), fresh),
            Some(Err(BootIssue::Unconfirmed))
        );
    }
    assert_eq!(
        confirmation(applied(), Ok(Some(("linux.conf", true)))),
        Some(Ok(false))
    );
    assert_eq!(
        confirmation(
            Some(Ok(Receipt {
                id: "linux.conf".into(),
                undo: true
            })),
            Ok(Some(("linux.conf", false)))
        ),
        Some(Ok(true))
    );
    assert_eq!(
        confirmation(
            Some(Err(BootIssue::Cancelled)),
            Ok(Some(("linux.conf", true)))
        ),
        Some(Err(BootIssue::Cancelled))
    );
}

#[test]
fn all_boot_reasons_are_localized_and_actionable() {
    use BootIssue::*;
    for loc in UiLocale::ALL {
        let codes = [
            Grub(G::Unknown),
            Grub(G::Menu),
            Grub(G::Saved),
            Grub(G::OneShot),
            NoBackup,
            NoHelper,
            Unavailable,
            Changed,
            Busy,
            Denied,
            Cancelled,
            Unconfirmed,
        ];
        let evidence = [
            E::NoEfi,
            E::UnknownLoader,
            E::Unsupported,
            E::Firmware,
            E::Override,
            E::Volume,
            E::Entries,
            E::Default,
            E::Unavailable,
            E::Changed,
        ];
        for code in codes.into_iter().chain(evidence.map(Evidence)) {
            let text = messages::issue(loc, code);
            assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
            assert!(!text.is_empty());
        }
        for locked in [true, false] {
            let text = messages::guidance(loc, None, locked);
            assert_eq!(validate_single_language_copy(loc, text), Ok(()), "{text}");
        }
    }
}

fn buttons(root: &impl IsA<gtk4::Widget>, out: &mut Vec<gtk4::Button>) {
    let mut child = root.first_child();
    while let Some(widget) = child {
        child = widget.next_sibling();
        if let Ok(button) = widget.clone().downcast::<gtk4::Button>() {
            out.push(button);
        } else {
            buttons(&widget, out);
        }
    }
}

#[test]
fn long_equal_titles_preserve_exact_ids_and_hide_unknown_actions() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let status = BootKernelStatus {
                bootloader: BootloaderKind::SystemdBoot,
                running_kernel: "x".repeat(280),
                cmdline: String::new(),
                installed_kernels: ["a", "b"]
                    .map(|id| InstalledKernelEntry {
                        id: format!("{}{id}.conf", "x".repeat(160)),
                        display_name: "version\u{202e}".repeat(100),
                        vmlinuz_path: format!("/example/{}", "w".repeat(490)).into(),
                        is_default: id == "a",
                        is_running: id == "b",
                    })
                    .into(),
                grub_default_entry: None,
                snapper_available: false,
                snapper_configs: vec![],
            };
            let (card, ui) = layout::build(loc);
            let clicked = Rc::new(RefCell::new(String::new()));
            for (issue, locked) in [
                (None, false),
                (None, true),
                (Some(BootIssue::Grub(G::OneShot)), false),
                (Some(BootIssue::Evidence(E::Default)), false),
            ] {
                let receive = Rc::clone(&clicked);
                ui.render(
                    loc,
                    &status,
                    issue,
                    locked,
                    true,
                    Rc::new(move |id| {
                        receive.replace(id);
                    }),
                );
                let enabled = issue.is_none() && !locked;
                assert_eq!(ui.undo.is_visible(), enabled);
                let mut all_buttons = vec![];
                buttons(&card, &mut all_buttons);
                assert_eq!(all_buttons.len(), if enabled { 3 } else { 2 });
                if enabled {
                    all_buttons.last().expect("change button").emit_clicked();
                    assert_eq!(clicked.borrow().as_str(), status.installed_kernels[1].id);
                }
                ui.pending(true);
                assert!(!ui.refresh.is_sensitive() && !ui.undo.is_sensitive());
                ui.pending(false);
                let width = card.measure(gtk4::Orientation::Horizontal, -1).0;
                let height = card.measure(gtk4::Orientation::Vertical, 480).0;
                eprintln!("boot {loc:?} {issue:?} locked={locked} min={width}px h480={height}px");
                assert!((1..=480).contains(&width));
            }
            ui.failed(loc);
            assert!(!ui.undo.is_visible());
        }
    });
}
