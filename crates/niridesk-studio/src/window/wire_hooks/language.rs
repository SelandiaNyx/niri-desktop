//! Wire every Studio UI locale picker and undo button through one serial
//! writer. Preview and screenshot calls only change the local projection.
//! A committed language never changes the login locale or host settings.

use std::{cell::Cell, rc::Rc};

use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use crate::domains::DomainCoordinator;
use crate::runtime::{LanguageEdit, StudioRuntime, language_error};

pub(super) fn wire(
    window: &libadwaita::ApplicationWindow,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    rebuild: &Rc<dyn Fn()>,
) -> Rc<dyn Fn(UiLocale)> {
    let generation = Rc::new(Cell::new(0u64));
    let live = Rc::new(Cell::new(true));
    let stop = live.clone();
    window.connect_destroy(move |_| stop.set(false));
    let project = {
        let rt = runtime.clone();
        let rebuild = rebuild.clone();
        Rc::new(move |locale: UiLocale| {
            {
                let mut theme = rt.theme_state.borrow_mut();
                if theme.locale != locale {
                    theme.locale = locale;
                    theme.recompute();
                }
            }
            rebuild();
        })
    };

    let start =
        {
            let rt = runtime.clone();
            let project = project.clone();
            let header = coord.toast_overlay.clone();
            // Only the weak controls of the current segmented picker need to
            // be reset after a failed save. Do not rebuild unrelated drafts.
            let picker = coord.language_selection_hook.clone();
            Rc::new(move |op: LanguageEdit| {
                if rt.read_only_mode || !live.get() {
                    return;
                }
                let ticket = generation.get().saturating_add(1);
                generation.set(ticket);
                let generation = generation.clone();
                let live = live.clone();
                let project = project.clone();
                let header = header.clone();
                let state = rt.theme_state.clone();
                let picker = picker.clone();
                let undo = matches!(op, LanguageEdit::Undo(_));
                rt.edit_language(op, move |result| {
                if !live.get() || generation.get() != ticket { return; }
                let message = match result {
                    Ok((document, online)) => {
                        let locale = UiLocale::from_code(&document.values().ui_language);
                        project(locale);
                        if !online {
                            tr(locale, "界面语言已保存。桌面未同步，下次启动时生效。",
                                "Language saved. The desktop will pick it up on its next start.")
                        } else if undo {
                            tr(locale, "已恢复界面语言。", "Interface language restored.")
                        } else {
                            tr(locale, "界面语言已更新。", "Interface language updated.")
                        }
                    }
                    Err(kind) => {
                        let locale = state.borrow().locale;
                        let callback = picker.borrow().clone();
                        if let Some(restore) = callback { restore(locale); }
                        language_error(locale, kind)
                    }
                };
                if let Some(overlay) = header.upgrade() {
                    overlay.add_toast(libadwaita::Toast::new(message));
                }
            });
            })
        };

    let undo = start.clone();
    *coord.language_undo_hook.borrow_mut() = Some(Rc::new(move |doc| {
        undo(LanguageEdit::Undo(Box::new(doc)));
    }));
    let rt = runtime.clone();
    Rc::new(move |target| {
        let expected = rt.theme_state.borrow().locale;
        if rt.read_only_mode {
            project(target);
        } else if target != expected {
            start(LanguageEdit::Locale { expected, target });
        }
    })
}
