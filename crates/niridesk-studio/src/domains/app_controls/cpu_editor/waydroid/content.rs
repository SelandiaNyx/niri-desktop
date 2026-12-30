//! Live CPU sheet contents. Derive every chip, preset and selection from
//! CPUs available to this specific payload or package. Avoid applying a stale
//! hardware view if CPUs were hotplugged between the two worker probes.

use super::super::{
    editor::core_selector,
    sanitize::{CPU_MODEL_MAX_CHARS, sanitize_cpu_display_text},
};
use super::{Sheet, messages};
use crate::domains::{clear_box_children, configure_ellipsize, make_pill_button, set_pointer};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    CpuTopologyInfo,
    waydroid_cpu::{Error, Reason, Target, View},
};
use std::rc::Rc;

pub(super) fn caption(text: &str) -> gtk4::Label {
    let label = gtk4::Label::builder()
        .label(text)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .max_width_chars(46)
        .xalign(0.0)
        .build();
    label.add_css_class("nd-caption");
    label
}

fn limit_topology(topo: &mut CpuTopologyInfo, allowed: &[u32]) -> Result<(), Error> {
    let visible = |id: &u32| allowed.binary_search(id).is_ok();
    topo.cpus.retain(|c| c.online && visible(&c.cpu_id));
    topo.all_online_ids.retain(visible);
    topo.p_core_ids.retain(visible);
    topo.e_core_ids.retain(visible);
    topo.ht_thread_ids.retain(visible);
    topo.has_smt = !topo.ht_thread_ids.is_empty();
    let mut found: Vec<_> = topo.cpus.iter().map(|c| c.cpu_id).collect();
    found.sort_unstable();
    if allowed.is_empty() || found != allowed || topo.all_online_ids != allowed {
        return Err(Error::Control(Reason::Changed));
    }
    Ok(())
}

impl Sheet {
    pub(super) fn render(
        self: &Rc<Self>,
        body: &gtk4::Box,
        result: Result<(View, CpuTopologyInfo), Error>,
    ) {
        clear_box_children(body);
        let loc = self.loc;
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let name = match &self.target {
            Target::Container => tr(loc, "整个安卓容器", "Entire Android container"),
            Target::Package(pkg) => pkg.as_str(),
        };
        let title = gtk4::Label::new(Some(name));
        title.set_tooltip_text(Some(name));
        title.add_css_class("nd-nav-title");
        title.add_css_class("nd-user-content");
        title.set_halign(gtk4::Align::Start);
        title.set_hexpand(true);
        configure_ellipsize(&title, 30);
        row.append(&title);
        let refresh = make_pill_button(tr(loc, "刷新", "Refresh"), false);
        let sheet = self.clone();
        refresh.connect_clicked(move |_| {
            sheet.report("");
            sheet.refresh();
        });
        row.append(&refresh);
        body.append(&row);
        body.append(&caption(messages::scope(loc, &self.target)));
        let (view, mut topo) = match result {
            Ok(data) => data,
            Err(err) => {
                body.append(&caption(messages::issue(loc, err)));
                return;
            }
        };
        let current = &view.current;
        let live = caption(&messages::summary(loc, current));
        live.add_css_class("nd-tabular");
        live.set_selectable(true);
        body.append(&live);
        if let Some(reason) = view
            .blocked
            .or_else(|| limit_topology(&mut topo, current.allowed()).err())
        {
            body.append(&caption(messages::issue(loc, reason)));
            return;
        }
        let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let model = gtk4::Label::new(Some(&sanitize_cpu_display_text(
            &topo.model_name,
            CPU_MODEL_MAX_CHARS,
        )));
        model.add_css_class("nd-caption");
        model.add_css_class("nd-user-content");
        model.set_halign(gtk4::Align::Start);
        model.set_hexpand(true);
        configure_ellipsize(&model, 32);
        let count = gtk4::Label::new(None);
        count.add_css_class("nd-badge");
        count.add_css_class("nd-badge-accent");
        count.add_css_class("nd-tabular");
        row.append(&model);
        row.append(&count);
        body.append(&row);
        let state = core_selector(body, &topo, &current.selected(), &count, &model, loc);

        let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        let reset = make_pill_button(
            if current.thread_count() == 0 {
                tr(loc, "跟随上级", "Inherit")
            } else {
                tr(loc, "全部可用核心", "All allowed CPUs")
            },
            false,
        );
        if !current.can_reset() {
            // The payload already has an explicit list. Switching to a
            // different list remains reversible without clearing the mask.
            reset.set_sensitive(false);
            body.append(&caption(tr(
                loc,
                "当前系统无法确认能恢复上级设置。仍可更改指定的核心并撤销。",
                "Restoring inherited settings may fail. You can still change the selected CPUs and undo that change.",
            )));
        }
        let save = gtk4::Button::with_label(tr(loc, "应用", "Apply"));
        save.add_css_class("nd-action-primary");
        set_pointer(&save);
        footer.append(&reset);
        for (button, inherit) in [(&reset, true), (&save, false)] {
            let initial = current.clone();
            let sheet = self.clone();
            let state = state.clone();
            button.connect_clicked(move |_| {
                let selection = state.selected_ids_sorted();
                match initial.change((!inherit).then_some(selection.as_slice())) {
                    Ok(plan) => sheet.review(plan, false),
                    Err(err) => sheet.report(messages::issue(loc, err.into())),
                }
            });
        }
        if let Some(undo) = view.undo {
            let button = make_pill_button(tr(loc, "撤销", "Undo"), false);
            let sheet = self.clone();
            button.connect_clicked(move |_| sheet.review(undo.clone(), true));
            footer.append(&button);
        }
        let gap = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
        gap.set_hexpand(true);
        footer.append(&gap);
        footer.append(&save);
        body.append(&footer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::{CpuCoreClass, LogicalCpuInfo};

    #[test]
    fn masks_filter_grid_and_presets_without_renumbering_or_inventing_cpus() {
        let mut topo = CpuTopologyInfo {
            model_name: "Test host".into(),
            cpus: [
                (0, CpuCoreClass::Performance),
                (2, CpuCoreClass::Performance),
                (7, CpuCoreClass::Efficiency),
                (15, CpuCoreClass::HyperThread),
            ]
            .into_iter()
            .map(|(cpu_id, class)| LogicalCpuInfo {
                cpu_id,
                class,
                online: true,
                physical_core_id: cpu_id,
                sibling_primary_cpu: cpu_id,
                parent_is_efficiency: false,
                max_freq_khz: None,
            })
            .collect(),
            all_online_ids: vec![0, 2, 7, 15],
            p_core_ids: vec![0, 2],
            e_core_ids: vec![7],
            ht_thread_ids: vec![15],
            has_smt: true,
            is_hybrid: true,
        };
        limit_topology(&mut topo, &[2, 7]).unwrap();
        assert_eq!(topo.all_online_ids, [2, 7]);
        assert_eq!(topo.p_core_ids, [2]);
        assert_eq!(topo.e_core_ids, [7]);
        assert!(topo.ht_thread_ids.is_empty());
        assert!(!topo.has_smt);
        assert_eq!(
            limit_topology(&mut topo, &[2, 7, 9]),
            Err(Error::Control(Reason::Changed))
        );
        assert!(limit_topology(&mut topo, &[]).is_err());
    }
}
