//! Search an in-memory catalog. Filters cannot clear an unsaved buffer.
//! Use ids, never a stale dropdown position, across confirmations and reloads.
//! Hooks retain weak sessions to avoid circular references with the card.

use super::super::super::ConfigsAuditHooks;
use super::super::helpers::format_count_badge;
use super::super::session::{Editor, Phase};
use crate::domains::{score_search_match, set_pill_active};

#[derive(Debug, PartialEq, Eq)]
enum Navigation {
    Hold,
    KeepDraft,
    Open(String),
    Clear,
}

/// A dirty editor stays attached to its document even if that id disappears
/// from the filtered list, or the refreshed catalog no longer contains it.
fn navigate(active: Option<&str>, ids: &[String], dirty: bool, reload: bool) -> Navigation {
    let retained = active.filter(|id| ids.iter().any(|candidate| candidate == id));
    if dirty && (reload || retained.is_none()) {
        return Navigation::KeepDraft;
    }
    if let Some(id) = retained {
        return if reload {
            Navigation::Open(id.to_owned())
        } else {
            Navigation::Hold
        };
    }
    ids.first()
        .cloned()
        .map_or(Navigation::Clear, Navigation::Open)
}
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigCatalogEntry, ConfigCategory};
use std::rc::Rc;

fn matching<'a>(
    entries: &'a [ConfigCatalogEntry],
    cat: ConfigCategory,
    query: &str,
    loc: UiLocale,
) -> Vec<&'a ConfigCatalogEntry> {
    let query = query.trim();
    if query.is_empty() {
        return entries
            .iter()
            .filter(|entry| entry.category == cat)
            .collect();
    }
    let mut scored: Vec<_> = entries
        .iter()
        .filter_map(|entry| {
            score_search_match(
                query,
                &[
                    entry.title(loc.is_zh()),
                    entry.title(!loc.is_zh()),
                    &entry.id,
                    &entry.path.display().to_string(),
                ],
                &[
                    entry.description(loc.is_zh()),
                    entry.description(!loc.is_zh()),
                ],
            )
            .map(|score| (score, entry))
        })
        .collect();
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, e)| e).collect()
}

/// GtkDropDown may autoselect the first row when the list changes.
/// GTK_INVALID_LIST_POSITION does not reliably clear that selection.
/// Keep the actual open document selectable throughout a search, failed
/// load or cancelled confirmation. It never counts as a search match.
fn pin_active(
    ids: &mut Vec<String>,
    titles: &mut Vec<String>,
    active: Option<(&str, &str)>,
    loc: UiLocale,
) -> Option<usize> {
    let (id, title) = active?;
    if let Some(index) = ids.iter().position(|item| item == id) {
        return Some(index);
    }
    let prefix = tr(loc, "当前文件", "Open file");
    ids.insert(0, id.to_owned());
    titles.insert(0, format!("{prefix} · {title}"));
    Some(0)
}

impl Editor {
    /// A card jump can race the first catalog scan. Queue only the latest
    /// request while opening. Never discard a draft or interrupt a review.
    pub(in super::super) fn open_pending_entry(self: &Rc<Self>) -> bool {
        let Some(id) = self.pending_entry.take() else {
            return false;
        };
        if self.dirty() || !self.gate.idle() || self.runtime.read_only_mode {
            self.open_notice(
                tr(
                    self.loc,
                    "请先处理当前编辑，原文已保留。",
                    "Finish your current edit first. Your text was kept.",
                ),
                false,
            );
            return true;
        }
        let Some(category) = self
            .catalog
            .borrow()
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.category)
        else {
            self.open_notice(
                tr(
                    self.loc,
                    "当前配置列表中没有此文件。",
                    "This file is missing from the current catalog.",
                ),
                true,
            );
            return true;
        };
        // Keep a user's search query intact. after_install pins this exact
        // file to the dropdown even if the query excludes it.
        self.category.set(category);
        for (cat, button) in &self.ui.categories {
            if let Some(button) = button.upgrade() {
                set_pill_active(&button, *cat == category);
            }
        }
        self.filter_pending.set(false);
        self.request_open(id);
        true
    }

    pub(super) fn restore_selection(&self) {
        if let Some(dd) = self.ui.file.upgrade() {
            let id = self
                .document()
                .map(|d| d.entry().id.clone())
                .or_else(|| self.retry.borrow().clone());
            if let Some(index) =
                id.and_then(|id| self.visible.borrow().iter().position(|s| s == &id))
            {
                self.suppress.set(true);
                dd.set_selected(index as u32);
                self.suppress.set(false);
            }
        }
    }

    pub(super) fn open_notice(&self, message: &str, error: bool) {
        if let Some(label) = self.ui.open_notice.upgrade() {
            if error {
                label.add_css_class("error");
            } else {
                label.remove_css_class("error");
            }
            label.set_text(message);
            label.set_visible(!message.is_empty());
        }
    }

    /// Determine navigation from the real matches *before* adding the pinned
    /// row. After a verified open, rebuilding removes the previous pin without
    /// opening another file in response to the model's own selection signals.
    fn rebuild(&self, reload: bool) -> Option<Navigation> {
        let search = self.ui.search.upgrade()?;
        let model = self.ui.file_model.upgrade()?;
        let query = search.text();
        let current = self.document();
        let active = current.as_ref().map(|doc| {
            let entry = doc.entry();
            (entry.id.as_str(), entry.title(self.loc.is_zh()))
        });
        let (mut ids, mut titles) = {
            let catalog = self.catalog.borrow();
            let hits = matching(&catalog, self.category.get(), &query, self.loc);
            let ids: Vec<_> = hits.iter().map(|e| e.id.clone()).collect();
            let titles: Vec<_> = hits
                .iter()
                .map(|e| e.title(self.loc.is_zh()).to_owned())
                .collect();
            (ids, titles)
        };
        if let Some(count) = self.ui.count.upgrade() {
            count.set_text(&format_count_badge(ids.len(), self.loc));
        }
        let action = navigate(active.map(|(id, _)| id), &ids, self.dirty(), reload);
        let selected = if action == Navigation::Clear {
            None
        } else {
            pin_active(&mut ids, &mut titles, active, self.loc)
        };
        self.suppress.set(true);
        *self.visible.borrow_mut() = ids;
        let names: Vec<_> = titles.iter().map(String::as_str).collect();
        model.splice(0, model.n_items(), &names);
        if let Some(pos) = selected
            && let Some(dd) = self.ui.file.upgrade()
        {
            dd.set_selected(pos as u32);
        }
        self.suppress.set(false);
        Some(action)
    }

    pub(super) fn after_install(&self) {
        self.open_notice("", false);
        let _ = self.rebuild(false);
    }

    pub(in super::super) fn filter(self: &Rc<Self>, reload: bool) {
        self.filter_pending.set(false);
        let Some(action) = self.rebuild(reload) else {
            return;
        };
        self.open_notice("", false);
        self.controls();
        match action {
            Navigation::KeepDraft => self.open_notice(
                tr(
                    self.loc,
                    "未保存的草稿仍在下方。切换文件前会请求确认。",
                    "Your unsaved draft is still open. Switching files requires confirmation.",
                ),
                false,
            ),
            Navigation::Hold => {}
            Navigation::Open(id) => self.open(id),
            Navigation::Clear => self.clear(),
        }
    }

    pub(in super::super) fn wire_navigation(self: &Rc<Self>, hooks: &ConfigsAuditHooks) {
        let weak = Rc::downgrade(self);
        self.coord.open_config_hook.replace(Some(Rc::new(move |id| {
            let Some(editor) = weak.upgrade().filter(|e| e.gate.phase() != Phase::Closed) else {
                return;
            };
            editor.pending_entry.replace(Some(id.to_owned()));
            if editor.gate.phase() != Phase::Opening {
                editor.open_pending_entry();
            }
        })));
        if let Some(view) = self.ui.view.upgrade() {
            let weak = Rc::downgrade(self);
            view.buffer().connect_changed(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.typed();
                }
            });
        }
        if let Some(copy) = self.ui.copy_path.upgrade() {
            let weak = Rc::downgrade(self);
            copy.connect_clicked(move |button| {
                if let Some(editor) = weak.upgrade()
                    && let Some(doc) = editor.document()
                {
                    let Some(path) = doc.entry().path.to_str() else {
                        editor.coord.toast(tr(
                            editor.loc,
                            "路径含有无法复制为文本的字节。",
                            "The path contains bytes that cannot be copied as text.",
                        ));
                        return;
                    };
                    button.display().clipboard().set_text(path);
                    editor.coord.toast(tr(
                        editor.loc,
                        "已复制配置文件路径。",
                        "Configuration path copied.",
                    ));
                }
            });
        }
        if let Some(reload) = self.ui.reload.upgrade() {
            let weak = Rc::downgrade(self);
            reload.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade() {
                    editor.reload();
                }
            });
        }
        if let Some(search) = self.ui.search.upgrade() {
            let weak = Rc::downgrade(self);
            search.connect_search_changed(move |_| {
                if let Some(editor) = weak.upgrade().filter(|e| !e.suppress.get()) {
                    if editor.gate.idle() {
                        editor.filter(false);
                    } else {
                        editor.filter_pending.set(true);
                    }
                }
            });
        }
        if let Some(file) = self.ui.file.upgrade() {
            let weak = Rc::downgrade(self);
            file.connect_selected_notify(move |dd| {
                let Some(editor) = weak.upgrade().filter(|e| !e.suppress.get()) else {
                    return;
                };
                let id = editor.visible.borrow().get(dd.selected() as usize).cloned();
                if let Some(id) = id
                    && editor.document().is_none_or(|d| d.entry().id != id)
                {
                    editor.request_open(id);
                }
            });
        }
        for (category, button) in &self.ui.categories {
            let Some(button) = button.upgrade() else {
                continue;
            };
            let weak = Rc::downgrade(self);
            let category = *category;
            button.connect_clicked(move |_| {
                let Some(editor) = weak.upgrade().filter(|e| e.gate.idle()) else {
                    return;
                };
                editor.category.set(category);
                for (cat, button) in &editor.ui.categories {
                    if let Some(button) = button.upgrade() {
                        set_pill_active(&button, *cat == category);
                    }
                }
                if let Some(search) = editor.ui.search.upgrade() {
                    editor.suppress.set(true);
                    search.set_text("");
                    editor.suppress.set(false);
                }
                editor.filter(false);
            });
        }
        for hook in [&hooks.reload_active_editor, &hooks.refresh_editor_catalog] {
            let weak = Rc::downgrade(self);
            *hook.borrow_mut() = Some(Rc::new(move || {
                if let Some(editor) = weak.upgrade() {
                    editor.refresh_catalog();
                }
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_filter_catalog_or_category_change_may_drop_a_draft() {
        for ids in [
            vec![],
            vec!["other".into()],
            vec!["other".into(), "file".into()],
        ] {
            for reload in [false, true] {
                assert!(matches!(
                    navigate(Some("file"), &ids, true, reload),
                    Navigation::Hold | Navigation::KeepDraft
                ));
            }
        }
    }

    #[test]
    fn failed_category_switch_keeps_the_real_document_selected() {
        crate::run_on_adw_test_thread(|| {
            for locale in UiLocale::ALL {
                let model = gtk4::StringList::new(&["alpha"]);
                let dd = gtk4::DropDown::new(Some(model.clone()), gtk4::Expression::NONE);
                for mut ids in [
                    vec![],
                    vec!["beta".to_owned()],
                    vec!["beta".to_owned(), "alpha".to_owned()],
                ] {
                    let mut titles = ids.clone();
                    let selected =
                        pin_active(&mut ids, &mut titles, Some(("alpha", "alpha")), locale)
                            .expect("open document must be selectable");
                    let names = titles.iter().map(String::as_str).collect::<Vec<_>>();
                    model.splice(0, model.n_items(), &names);
                    dd.set_selected(selected as u32);
                    assert_eq!(ids[dd.selected() as usize], "alpha");
                    assert_eq!(ids.iter().filter(|s| *s == "alpha").count(), 1);
                    assert!(model.string(dd.selected()).unwrap().contains("alpha"));
                }
            }
            eprintln!("EDITOR_GTK_COMPLETED selection");
        });
    }

    #[test]
    fn reordered_catalog_uses_id_and_retries_only_the_selected_document() {
        let ids = vec!["other".to_owned(), "file".into()];
        assert_eq!(
            navigate(Some("file"), &ids, false, true),
            Navigation::Open("file".into())
        );
        assert_eq!(navigate(Some("file"), &ids, false, false), Navigation::Hold);
        assert_eq!(
            navigate(None, &ids, false, false),
            Navigation::Open("other".into())
        );
        assert_eq!(navigate(Some("file"), &[], false, true), Navigation::Clear);
    }
}
