//! Per-configuration editor inside storage-snapper. List access and policy
//! access are independent. A selection epoch discards stale reads, and the
//! parent card's gate serializes review, creation, refresh and authorization.
//! No Snapper, filesystem or service-manager work runs on the GTK thread.

mod form;
pub(super) mod text;

use super::{SnapperConfig, View, caption, clear_box_children};
use gtk4::glib::WeakRef;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::snapper_policy::{self, Document, Field, Issue, Plan};
use std::cell::RefCell;
use std::rc::Rc;

impl View {
    pub(super) fn clear_policy(&self) {
        self.policy_epoch
            .set(self.policy_epoch.get().wrapping_add(1));
        if let Some(slot) = self.policy_slot.upgrade() {
            clear_box_children(&slot);
            slot.set_visible(false);
        }
    }

    pub(super) fn load_policy(self: &Rc<Self>, cfg: SnapperConfig) {
        let Some(slot) = self.policy_slot.upgrade() else {
            return;
        };
        // Snapshot creation can render the same volume again. Leave an
        // unfinished policy draft intact unless the user explicitly reloads.
        if slot.first_child().is_some() {
            return;
        }
        slot.append(&caption(tr(
            self.loc,
            "正在读取快照策略…",
            "Loading snapshot policy…",
        )));
        slot.set_visible(true);
        let epoch = self.policy_epoch.get();
        let expected = cfg.clone();
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move { snapper_policy::load(&cfg).await },
            move |result| {
                let Some(view) = weak
                    .upgrade()
                    .filter(|v| v.current_policy(epoch, &expected))
                else {
                    return;
                };
                match result {
                    Ok(doc) => view.show_policy(doc, None),
                    Err(e) => view.policy_error(e),
                }
            },
        );
    }

    fn current_policy(&self, epoch: u64, config: &SnapperConfig) -> bool {
        self.policy_epoch.get() == epoch && self.choice().as_ref() == Some(config)
    }

    fn policy_error(&self, error: Issue) {
        self.clear_policy();
        if let Some(slot) = self.policy_slot.upgrade() {
            let status = caption(&text::issue(self.loc, error));
            status.add_css_class("error");
            slot.append(&status);
            slot.set_visible(true);
        }
    }

    fn show_policy(self: &Rc<Self>, doc: Document, success: Option<&str>) {
        let Some(slot) = self.policy_slot.upgrade() else {
            return;
        };
        if self.choice().as_ref() != Some(doc.config()) {
            return;
        }
        self.clear_policy();
        let loc = self.loc;
        let writable = !self.runtime.read_only_mode && doc.backup_available();
        let form = form::build(
            loc,
            |f| doc.get(f),
            doc.timers(),
            writable,
            doc.can_undo(),
            success.is_some(),
        );
        if !doc.backup_available() {
            form.status.set_text(&text::issue(loc, Issue::Backup));
        } else if !writable {
            form.status.set_text(tr(
                loc,
                "只读模式，无法更改设置。",
                "Read-only mode. Changes are unavailable.",
            ));
        } else if let Some(message) = success {
            form.status.set_text(message);
        } else {
            form.status.set_text(tr(
                loc,
                "保存和撤销均需确认并授权。每个卷可撤销最近一次已核实的更改。",
                "Confirm and authorize each save or undo. Each volume keeps its last verified change.",
            ));
        }
        let context = Rc::new(Editor {
            epoch: self.policy_epoch.get(),
            doc,
            fields: form.fields,
            status: form.status.downgrade(),
        });
        for (button, undo) in [(&form.save, false), (&form.undo, true)] {
            let editor = Rc::clone(&context);
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |anchor| {
                if let Some(view) = weak.upgrade() {
                    editor.review(&view, anchor, undo);
                }
            });
        }
        slot.append(&form.widget);
        slot.set_visible(true);
    }

    fn submit_policy(self: &Rc<Self>, id: u64, editor: Rc<Editor>, plan: Plan) {
        let loc = self.loc;
        let undo = plan.is_undo();
        editor.message(
            tr(
                loc,
                "正在授权并核实设置…",
                "Authorizing and verifying settings…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async move { snapper_policy::apply(plan).await },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.gate.finish(id)) else {
                    return;
                };
                view.busy(false);
                if !view.current_policy(editor.epoch, editor.doc.config()) {
                    return;
                }
                match result {
                    Ok(doc) => {
                        let message = if undo {
                            tr(
                                loc,
                                "已核实并恢复上次设置。",
                                "Previous settings restored and verified.",
                            )
                        } else {
                            tr(
                                loc,
                                "快照策略已保存并核实。",
                                "Snapshot policy saved and verified.",
                            )
                        };
                        view.show_policy(doc, Some(message));
                        view.coord.toast(message);
                    }
                    Err(error @ (Issue::Denied | Issue::Cancelled | Issue::Missing)) => {
                        editor.message(&text::issue(loc, error), error != Issue::Cancelled);
                    }
                    // Keep the rest of the card available even when this policy
                    // may have been published without a reliable receipt.
                    Err(error) => view.policy_error(error),
                }
            },
        );
    }
}

struct Editor {
    epoch: u64,
    doc: Document,
    fields: form::Fields,
    status: WeakRef<gtk4::Label>,
}

impl Editor {
    fn message(&self, message: &str, error: bool) {
        if let Some(status) = self.status.upgrade() {
            status.set_text(message);
            if error {
                status.add_css_class("error");
            } else {
                status.remove_css_class("error");
            }
        }
    }

    fn review(self: &Rc<Self>, view: &Rc<View>, anchor: &gtk4::Button, undo: bool) {
        if !anchor.is_mapped()
            || !anchor.is_sensitive()
            || view.runtime.read_only_mode
            || !view.current_policy(self.epoch, self.doc.config())
        {
            return;
        }
        let loc = view.loc;
        let plan = if undo {
            self.doc.review_undo()
        } else {
            self.fields.draft().and_then(|draft| self.doc.review(draft))
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(e) => {
                self.message(&text::issue(loc, e), e != Issue::Unchanged);
                return;
            }
        };
        let Some(id) = view.gate.start() else {
            return;
        };
        view.busy(true);
        let dialog = confirmation(loc, &plan);
        let once = RefCell::new(Some(plan));
        let generation = view.coord.generation();
        let weak = Rc::downgrade(view);
        let editor = Rc::clone(self);
        let button = anchor.downgrade();
        dialog.connect_response(None, move |_, response| {
            let Some(view) = weak.upgrade().filter(|v| v.gate.current(id)) else {
                return;
            };
            let Some(plan) = once.take() else { return };
            if response == "confirm"
                && !view.runtime.read_only_mode
                && generation == view.coord.generation()
                && view.current_policy(editor.epoch, plan.config())
                && button.upgrade().is_some_and(|btn| btn.is_mapped())
            {
                view.submit_policy(id, Rc::clone(&editor), plan);
            } else if view.gate.finish(id) {
                view.busy(false);
            }
        });
        dialog.present(Some(anchor));
    }
}

fn confirmation(loc: UiLocale, plan: &Plan) -> libadwaita::AlertDialog {
    let mut impact = tr(
        loc,
        "只修改所选卷的规则。下一次清理可能永久删除旧快照。撤销只能恢复设置，不能找回已删除的快照。授权期间请勿同时编辑此配置。",
        "Only this volume’s rules will change. The next cleanup may permanently delete older snapshots. Undo restores settings only. Avoid concurrent edits during authorization.",
    ).to_owned();
    if plan.changes().any(|(field, _, value)| {
        field.kind() == snapper_policy::Kind::Count && (value == "0" || value.starts_with("0-"))
    }) {
        impact.push_str(tr(
            loc,
            "\n部分保留数或下限为零，这些规则可能不保留任何快照。",
            "\nSome counts or lower limits are zero. These rules may retain no copies.",
        ));
    }
    if plan.changes().any(|(f, _, _)| f == Field::Automatic) {
        impact.push_str(tr(
            loc,
            "\n快照服务可能根据各卷是否使用自动快照，启停共享定时器。",
            "\nSnapper may start or stop its shared timer depending on which volumes use automatic snapshots.",
        ));
    }
    let config = plan.config();
    let target = caption(&format!("{} · {}", config.name(), config.subvolume()));
    target.set_max_width_chars(40);
    target.add_css_class("nd-user-content");
    let preview = caption(&text::changes(loc, plan));
    preview.set_max_width_chars(40);
    let list = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    list.append(&target);
    list.append(&preview);
    let scroll = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(240)
        .child(&list)
        .build();
    let heading = if plan.is_undo() {
        tr(
            loc,
            "恢复上次的快照设置？",
            "Restore previous snapshot settings?",
        )
    } else {
        tr(loc, "更改快照策略？", "Change snapshot policy?")
    };
    let dialog = libadwaita::AlertDialog::builder()
        .heading(heading)
        .body(&impact)
        .extra_child(&scroll)
        .build();
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "confirm",
        if plan.is_undo() {
            tr(loc, "授权恢复", "Authorize restore")
        } else {
            tr(loc, "授权保存", "Authorize save")
        },
    );
    dialog.set_response_appearance("confirm", libadwaita::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}
