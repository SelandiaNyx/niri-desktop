//! Confirm a single operation using the exact immutable review. A second
//! refresh, navigation or locale rebuild invalidates the dialog. Manager
//! errors lead to observation only, never another write or a reconnect.

use gtk4::prelude::*;
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    DnsPreset,
    dbus_services::nm_settings::dns::{DnsChange, DnsScope},
};
use std::rc::Rc;

use super::{Phase, View, copy, layout};

impl View {
    pub(super) fn review(self: &Rc<Self>, preset: Option<DnsPreset>) {
        let Some(anchor) = self.controls.container.upgrade().filter(|a| a.is_mapped()) else {
            return;
        };
        if self.rt.read_only_mode || self.phase.get() != Phase::Ready {
            return;
        }
        // A segmented click is a proposal. Immediately return to the actual
        // policy, even when the selected option is not applicable.
        self.render();
        let Some(current) = self.current.borrow().clone() else {
            return;
        };
        let change = match preset {
            Some(value) => match current.plan(self.scope.get(), value) {
                Ok(change) => change,
                Err(error) => {
                    self.controls.say(copy::issue(error, self.loc));
                    return;
                }
            },
            None => {
                let Some(inverse) = self.inverse.borrow().clone().filter(|v| current.accepts(v))
                else {
                    return;
                };
                inverse
            }
        };
        let loc = self.loc;
        let scope = change.scope();
        let content = layout::caption(&copy::review(&change, preset, loc));
        content.add_css_class("nd-user-content");
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vscrollbar_policy(gtk4::PolicyType::Automatic)
            .propagate_natural_height(true)
            .max_content_height(330)
            .child(&content)
            .build();
        let dialog = libadwaita::AlertDialog::builder()
            .heading(copy::title(scope, preset.is_none(), loc))
            .extra_child(&scroller)
            .build();
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response(
            "apply",
            match (scope, preset) {
                (_, None) => tr(loc, "撤销", "Undo"),
                (DnsScope::Live, _) => tr(loc, "仅本次应用", "Apply for this session"),
                (DnsScope::Saved, _) => tr(loc, "保存配置", "Save profile"),
            },
        );
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        dialog.set_response_appearance("apply", libadwaita::ResponseAppearance::Suggested);
        let id = self.begin(Phase::Prompt);
        self.render();
        let weak = Rc::downgrade(self);
        let generation = self.coord.generation();
        dialog.connect_response(None, move |_, response| {
            let Some(view) = weak.upgrade().filter(|v| v.valid(id, Phase::Prompt)) else {
                return;
            };
            let authorized = response == "apply"
                && !view.rt.read_only_mode
                && view.controls.mapped()
                && view.coord.generation() == generation
                && view
                    .current
                    .borrow()
                    .as_ref()
                    .is_some_and(|v| v.accepts(&change));
            if authorized {
                view.submit(change.clone(), preset.is_none());
            } else {
                view.begin(Phase::Ready);
                view.render();
            }
        });
        dialog.present(Some(&anchor));
    }

    fn submit(self: &Rc<Self>, change: DnsChange, undo: bool) {
        let id = self.begin(Phase::Applying);
        self.render();
        self.controls.say(tr(
            self.loc,
            "正在复核连接和配置版本…",
            "Rechecking connection and profile revisions…",
        ));
        let weak = Rc::downgrade(self);
        let field = change.scope();
        self.coord.spawn_scoped(&self.rt,change.apply(),move |result| {
            let Some(view)=weak.upgrade().filter(|v|v.valid(id,Phase::Applying)) else {return;};
            let loc=view.loc;
            view.begin(Phase::Ready);
            let (feedback,reload)=match result {
                Ok(done)=>{
                    let mut summary=copy::success(field,done.effective_matches,loc);
                    if !undo && done.undo.is_none() {
                        summary=tr(loc,"已读回新配置，但访问条件已变化，暂时无法撤销。",
                            "Settings verified. Access conditions changed, so undo is unavailable.");
                    }
                    view.inverse.replace(if undo {None} else {done.undo});
                    view.current.replace(Some(done.observed));
                    (summary,false)
                }
                Err(error)=>{
                    view.current.replace(None);
                    (copy::issue(error,loc),true)
                }
            };
            view.coord.toast(feedback);
            if !view.controls.mapped() {return;}
            if reload || view.pending_refresh.get() {
                view.refresh(Some(feedback));
            } else {
                view.interfaces();
                view.render();
                view.controls.say(feedback);
            }
        });
    }
}
