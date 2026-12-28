//! Shared GPU pills and CPU selection normalization. These controls only edit
//! launch preferences. The separate instance controls own live scheduling.

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{GpuLaunchMode as Mode, app_preferences::AppPreference};

use super::Controls;
use crate::domains::{make_pill_button, set_pill_active};
use crate::i18n_helpers::gpu_launch_mode_label;

/// Canonicalize a user CPU selection against the host's online CPU IDs (order-independent and
/// deduplicated on both sides), collapsing empty or all-online selections to `None` ("Auto").
pub(crate) fn normalize_cpu_binding(
    new_cpus_opt: Option<Vec<u32>>,
    all_online_ids: &[u32],
) -> Option<Vec<u32>> {
    let mut online_sorted = all_online_ids.to_vec();
    online_sorted.sort_unstable();
    online_sorted.dedup();
    new_cpus_opt.and_then(|mut list| {
        list.sort_unstable();
        list.dedup();
        if list.is_empty() || (!online_sorted.is_empty() && list == online_sorted) {
            None
        } else {
            Some(list)
        }
    })
}

impl Controls {
    pub(crate) fn gpu_flow(self: &Rc<Self>, compact: bool) -> gtk4::FlowBox {
        let loc = self.loc;
        let flow = gtk4::FlowBox::builder()
            .selection_mode(gtk4::SelectionMode::None)
            .row_spacing(4)
            .column_spacing(6)
            .homogeneous(compact)
            .min_children_per_line(if compact { 3 } else { 1 })
            .max_children_per_line(3)
            .valign(gtk4::Align::Center)
            .build();
        for mode in [Mode::Auto, Mode::Dgpu, Mode::Igpu] {
            let label = if compact {
                match mode {
                    Mode::Auto => tr(loc, "自动", "Auto"),
                    Mode::Dgpu => tr(loc, "独显", "dGPU"),
                    Mode::Igpu => tr(loc, "核显", "iGPU"),
                }
            } else {
                gpu_launch_mode_label(mode, loc)
            };
            let button = make_pill_button(label, false);
            self.describe(
                &button,
                match mode {
                    Mode::Auto => tr(
                        loc,
                        "遵循应用和系统默认设置",
                        "Follow application and system defaults",
                    ),
                    Mode::Dgpu => tr(
                        loc,
                        "下次启动时优先使用独立显卡",
                        "Prefer a discrete GPU on the next launch",
                    ),
                    Mode::Igpu => tr(
                        loc,
                        "下次启动时优先使用集成显卡",
                        "Prefer an integrated GPU on the next launch",
                    ),
                },
            );
            let readonly = self.rt.read_only_mode;
            self.bind(&button, move |button, record| {
                set_pill_active(button, record.gpu() == mode);
                button.set_sensitive(!readonly && !record.busy());
            });
            let controls = self.clone();
            button.connect_clicked(move |_| controls.save(AppPreference::Gpu(mode)));
            flow.insert(&button, -1);
            if let Some(child) = flow.last_child() {
                child.set_focusable(false);
            }
        }
        flow
    }
}
