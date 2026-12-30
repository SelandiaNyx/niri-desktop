//! Single-instance interactive Studio startup. One GIO worker prepares services
//! and reads settings, then GTK attaches the UI and hydrates the current window.
//! Repeated activations coalesce while starting. No GTK object enters a worker,
//! and an old hydration can never rebuild a closed or replacement window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gio::prelude::*;
use gtk4::prelude::*;
use niridesk_ipc::StudioTab;

use crate::resolve_card_tab;
use crate::runtime::{StudioRuntime, StudioWorkers};
use crate::window::{StudioShell, build_studio_window};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Destination {
    pub tab: Option<StudioTab>,
    pub card: Option<String>,
    pub welcome: bool,
}

impl Destination {
    fn resolved_tab(&self) -> Option<StudioTab> {
        self.tab
            .or_else(|| self.card.as_deref().and_then(resolve_card_tab))
    }

    fn present(&self, shell: &StudioShell) {
        if let Some(card) = &self.card {
            let tab = self
                .resolved_tab()
                .unwrap_or_else(|| *shell.coord.active_tab.borrow());
            shell.navigate_to_card(tab, card);
        } else if let Some(tab) = self.tab {
            shell.switch_tab(tab);
        }
        if self.welcome {
            shell.open_oobe_wizard(0);
        }
        shell.window.present();
    }
}

#[derive(Default)]
pub(super) struct Session {
    workers: RefCell<Option<Arc<StudioWorkers>>>,
    active: RefCell<Option<StudioShell>>,
    pending: RefCell<Option<Destination>>,
    pub failed: Cell<bool>,
}

impl Session {
    pub(super) fn finish_recording(&self) -> bool {
        let workers = self.workers.borrow().clone();
        workers.is_none_or(|workers| workers.finish_recording())
    }

    /// Only the transition from no pending destination to one starts a worker.
    /// A plain second activation asks us to raise the window. It must not erase
    /// a deep link, whereas a new explicit destination supersedes the old one.
    fn queue(&self, destination: Destination) -> bool {
        let mut pending = self.pending.borrow_mut();
        let start = pending.is_none();
        if start || destination != Destination::default() {
            *pending = Some(destination);
        }
        start
    }

    pub(super) fn open(
        self: &Rc<Self>,
        app: &libadwaita::Application,
        destination: Destination,
        fallback: StudioTab,
    ) {
        let existing = self.active.borrow().clone();
        if let Some(shell) = existing {
            destination.present(&shell);
            return;
        }
        if !self.queue(destination) {
            return;
        }

        // GApplication quits when there is neither a window nor a hold. Acquire
        // synchronously so an activation can return before any disk I/O starts.
        let hold = app.hold();
        let app = app.downgrade();
        let session = Rc::clone(self);
        glib::MainContext::default().spawn_local(async move {
            let _hold = hold;
            let prior = session.workers.borrow().clone();
            let prepared = gio::spawn_blocking(move || -> std::io::Result<_> {
                let workers = match prior {
                    Some(workers) => workers,
                    None => StudioWorkers::start()?,
                };
                Ok((
                    StudioRuntime::prepare_in(false, workers.clone()),
                    niridesk_sys::should_auto_present_oobe(),
                    workers,
                ))
            })
            .await;
            let Some(app) = app.upgrade() else { return };
            let Some(latest) = session.pending.borrow_mut().take() else {
                return;
            };
            let Ok(Ok((prepared, first_launch, workers))) = prepared else {
                session.failed.set(true);
                app.quit();
                return;
            };
            *session.workers.borrow_mut() = Some(workers);
            let (runtime, initial) = prepared.attach();
            let tab = latest.resolved_tab().unwrap_or(fallback);
            let shell = build_studio_window(Some(&app), &runtime, &initial, tab);
            let weak_session = Rc::downgrade(&session);
            shell.window.connect_close_request(move |window| {
                if let Some(session) = weak_session.upgrade() {
                    // Release the RefCell borrow before dropping the shell. A
                    // teardown signal may immediately re-enter application code.
                    let retired = session
                        .active
                        .borrow_mut()
                        .take_if(|active| active.window == *window);
                    drop(retired);
                }
                glib::Propagation::Proceed
            });
            *session.active.borrow_mut() = Some(shell.clone());
            shell.window.present();
            if let Some(card) = latest.card {
                shell.navigate_to_initial_card(tab, &card);
            } else if latest.welcome || (latest.tab.is_none() && first_launch) {
                shell.open_oobe_wizard(0);
            }

            let weak_session = Rc::downgrade(&session);
            let weak_window = shell.window.downgrade();
            let generation = shell.coord.generation();
            let hydration = runtime.build_hydration_future(initial);
            runtime.spawn_on_main(hydration, move |data| {
                let (Some(session), Some(window)) = (weak_session.upgrade(), weak_window.upgrade())
                else {
                    return;
                };
                let active = session.active.borrow().clone();
                if let Some(active) = active
                    && active.window == window
                    && active.coord.generation() == generation
                {
                    active.apply_hydrated_data(data);
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_link_survives_plain_activations_and_latest_explicit_link_wins() {
        let session = Session::default();
        let first = Destination {
            tab: Some(StudioTab::Appearance),
            ..Destination::default()
        };
        assert!(session.queue(first));
        assert!(!session.queue(Destination::default()));
        assert_eq!(
            session.pending.borrow().as_ref().and_then(|d| d.tab),
            Some(StudioTab::Appearance)
        );
        assert!(!session.queue(Destination {
            card: Some("pkg-inventory".into()),
            ..Destination::default()
        }));
        let last = session.pending.borrow_mut().take().unwrap();
        assert_eq!(last.resolved_tab(), Some(StudioTab::PackagesSecurity));
        assert!(session.queue(Destination::default()));
    }

    #[test]
    fn preparation_is_thread_safe_before_attaching_the_ui() {
        fn assert_send<T: Send + 'static>(_: fn(bool) -> T) {}
        assert_send(StudioRuntime::prepare);
    }
}
