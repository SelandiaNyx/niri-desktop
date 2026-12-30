//! In-memory Studio controls. No scheduler, documents, authentication or
//! system changes. Present real Adwaita dialogs and emit button clicks
//! under both locales, including duplicate and withdrawn responses.

use super::*;
use libadwaita::prelude::*;
use niridesk_design::validate_single_language_copy;
use niridesk_ipc::StudioTab;
use std::time::{Duration, Instant};

const ACTIONS: [Option<CupsAction>; 4] = [
    None,
    Some(CupsAction::Pause),
    Some(CupsAction::Resume),
    Some(CupsAction::SetDefault),
];

fn find<T: IsA<gtk4::Widget>>(root: &impl IsA<gtk4::Widget>) -> Vec<T> {
    let mut cursor = root.first_child();
    let mut result = Vec::new();
    while let Some(child) = cursor {
        cursor = child.next_sibling();
        if let Ok(target) = child.clone().downcast::<T>() {
            result.push(target);
        } else {
            result.extend(find(&child));
        }
    }
    result
}

fn wait_for(ready: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(6);
    let context = glib::MainContext::default();
    while !ready() {
        assert!(Instant::now() < end);
        let _ = context.iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn fits(view: &impl IsA<gtk4::Widget>) {
    let width = view.measure(gtk4::Orientation::Horizontal, -1).0;
    assert!(width <= 728, "minimum width {width}");
}

#[test]
fn actions_risks_and_failures_are_single_language() {
    use CupsIssue::*;
    for loc in UiLocale::ALL {
        let check = |text| validate_single_language_copy(loc, text).unwrap();
        for action in ACTIONS {
            check(copy::title(loc, action));
            check(copy::consent(loc, action));
            check(confirm::safe(loc, action));
            for undo in [false, true] {
                check(copy::effect(loc, action, undo));
                check(copy::verified(loc, action, undo, true));
                check(copy::verified(loc, action, undo, false));
            }
        }
        for error in [
            Unavailable,
            Unsafe,
            Account,
            Denied,
            Timeout,
            Invalid,
            NotFound,
            Changed,
            Unverified,
            Incomplete,
            Busy,
            CupsIssue::Stopped,
            Unsupported,
            NoDefault,
        ] {
            check(copy::issue(loc, error.into()));
        }
        for error in [
            PrintError::MissingHelper,
            PrintError::Dismissed,
            PrintError::Authorization,
            PrintError::InProgress,
        ] {
            check(copy::issue(loc, error));
        }
        use PrintJobState::*;
        for job in [
            Pending,
            Held,
            Printing,
            PrintJobState::Stopped,
            Cancelled,
            Aborted,
            Completed,
        ] {
            check(copy::job_state(loc, job));
        }
    }
}

#[test]
fn preview_and_visits_never_load_implicitly_and_hide_old_controls() {
    crate::run_on_adw_test_thread(|| {
        let host = gtk4::Overlay::new();
        let coord = DomainCoordinator::new(
            libadwaita::ToastOverlay::new(),
            host.clone(),
            StudioTab::NetworkRemote,
        );
        let (runtime, _) = StudioRuntime::initialize_fast(true).unwrap();
        let window = libadwaita::Window::builder().default_width(650).build();
        window.present();
        for loc in UiLocale::ALL {
            let preview = build_cups_printers_card(&runtime, &coord, loc);
            let weak = preview.downgrade();
            fits(&preview);
            for button in find::<gtk4::Button>(&preview) {
                assert!(!button.is_sensitive());
                button.emit_clicked();
            }
            drop(preview);
            assert!(weak.upgrade().is_none());

            // Construct controls using only the prepared in-memory preview.
            // Mapping them must be passive even in the regular UI mode.
            let mut interactive = runtime.clone();
            interactive.read_only_mode = false;
            let (card, view) = controls(&interactive, &coord, loc);
            let epoch = view.state.epoch.get();
            window.set_content(Some(&card));
            wait_for(|| card.is_mapped());
            assert!(view.current(epoch) && !view.state.busy.get());
            let rows = view.rows.upgrade().unwrap();
            assert!(rows.first_child().is_none());
            let undo = view.undo.upgrade().unwrap();
            assert!(!undo.is_visible());
            let name = "<literal>_&".repeat(13);
            for state in [
                PrinterState::Idle,
                PrinterState::Printing,
                PrinterState::Paused,
                PrinterState::Stopped,
            ] {
                let item = rows::QueueView {
                    name: &name,
                    state,
                    accepting: true,
                    queued: Some(2),
                    marker: Some(15),
                    default: true,
                };
                let row = item.row(loc);
                assert!(row.title.has_css_class("nd-user-content"));
                assert_eq!(row.title.text(), name);
                assert!(!row.title.uses_markup());
                assert!(row.subtitle.as_ref().unwrap().text().contains("15%"));
                for action in [Some(CupsAction::SetDefault), Some(CupsAction::Pause)] {
                    row.trailing
                        .append(&make_pill_button(copy::title(loc, action), false));
                }
                fits(&row.root);
                rows.append(&row.root);
            }
            let job = rows::job_row(loc, &name, 155, PrintJobState::Held);
            assert!(job.title.has_css_class("nd-user-content") && !job.title.uses_markup());
            assert!(job.subtitle.as_ref().unwrap().text().contains("#155"));
            job.trailing
                .append(&make_pill_button(copy::title(loc, None), false));
            rows.append(&job.root);
            fits(&card);
            window.set_content(None::<&gtk4::Widget>);
            wait_for(|| !card.is_mapped());
            assert!(rows.first_child().is_none());
            assert!(!view.current(epoch));
            view.refresh.upgrade().unwrap().emit_clicked();
            assert!(!view.state.busy.get());
            window.set_content(Some(&card));
            wait_for(|| card.is_mapped());
            assert!(!view.current(epoch));
            assert!(rows.first_child().is_none());
            window.set_content(None::<&gtk4::Widget>);
            let weak = card.downgrade();
            drop(card);
            assert!(weak.upgrade().is_none());
            eprintln!("CUPS_PREVIEW_GTK_COMPLETED");
        }
        window.destroy();
    });
}

#[test]
fn safe_default_consent_impact_and_single_use_reviews() {
    crate::run_on_adw_test_thread(|| {
        let window = libadwaita::Window::builder()
            .default_width(650)
            .default_height(620)
            .build();
        let parent = gtk4::Button::new();
        window.set_content(Some(&parent));
        window.present();
        wait_for(|| parent.is_mapped());
        for loc in UiLocale::ALL {
            let prompt = confirm::Prompt::default();
            for action in ACTIONS {
                for apply in [false, true] {
                    let name = "<exact_queue>_&".repeat(8);
                    let details = confirm::Details {
                        action,
                        name: &name,
                        job: action.is_none().then_some((41, PrintJobState::Held)),
                        previous: (apply && action == Some(CupsAction::SetDefault))
                            .then_some("Old_Queue"),
                        restorable: apply,
                    };
                    let (dialog, guard) = details.dialog(loc, action.is_some() && apply);
                    assert!(!guard.ready());
                    let count = Rc::new(Cell::new(0));
                    let observed = count.clone();
                    prompt.bind(&dialog, move |response| {
                        if response == "confirm" && guard.ready() {
                            observed.set(observed.get() + 1);
                        }
                    });
                    dialog.present(Some(&parent));
                    wait_for(|| dialog.is_mapped() && window.visible_dialog().is_some());
                    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                    assert_eq!(dialog.close_response(), "cancel");
                    assert!(!dialog.is_heading_use_markup() && !dialog.is_body_use_markup());
                    assert!(!dialog.is_response_enabled("confirm"));
                    assert_eq!(
                        dialog.response_appearance("confirm")
                            == libadwaita::ResponseAppearance::Destructive,
                        action.is_none() || (action == Some(CupsAction::SetDefault) && !apply)
                    );
                    fits(&dialog);
                    let labels = find::<gtk4::Label>(&dialog);
                    assert!(labels.iter().any(|l| l.text() == name
                        && !l.uses_markup()
                        && l.has_css_class("nd-user-content")));
                    if let Some(previous) = details.previous {
                        assert!(labels.iter().any(|l|l.text()==previous && l.has_css_class("nd-user-content")));
                    }
                    if action.is_none() {
                        assert!(
                            dialog
                                .body()
                                .contains(tr(loc, "无法恢复", "cannot be undone"))
                        );
                        assert!(labels.iter().any(|l| l.text().contains("#41")));
                    } else if action == Some(CupsAction::SetDefault) && !apply {
                        assert!(labels.iter().any(|l| l.text().contains(tr(
                            loc,
                            "不可撤销",
                            "no undo"
                        ))));
                    }
                    let check = find::<gtk4::CheckButton>(&dialog).pop().unwrap();
                    for yes in [true, false, true] {
                        check.set_active(yes);
                        assert_eq!(dialog.is_response_enabled("confirm"), yes);
                    }
                    let text = if apply {
                        copy::title(loc, action)
                    } else {
                        confirm::safe(loc, action)
                    };
                    find::<gtk4::Button>(&dialog)
                        .into_iter()
                        .find(|button| button.label().as_deref() == Some(text))
                        .unwrap()
                        .emit_clicked();
                    wait_for(|| window.visible_dialog().is_none());
                    dialog.emit_by_name::<()>("response", &[&"confirm"]);
                    assert_eq!(count.get(), usize::from(apply));
                }
            }
            let stale = libadwaita::AlertDialog::builder().build();
            let new = libadwaita::AlertDialog::builder().build();
            prompt.bind(&stale, |_| panic!("stale"));
            prompt.bind(&new, |_| panic!("withdrawn"));
            stale.emit_by_name::<()>("response", &[&"confirm"]);
            prompt.withdraw();
            new.emit_by_name::<()>("response", &[&"confirm"]);
            eprintln!("CUPS_REVIEW_GTK_COMPLETED");
        }
        window.destroy();
    });
}
