//! A single background read per explicit refresh or finished transaction.
//! Missing loader rules, failed blacklist reads and unavailable runtime data
//! stay distinct. Never turn a failed probe into an editable empty policy.

use super::{Editor, POLICIES, copy};
use niridesk_design::tr;
use niridesk_sys::probe_kernel_modules;
use std::rc::Rc;
use std::sync::Arc;

impl Editor {
    pub(super) fn refresh(self: &Rc<Self>, note: Option<(&'static str, bool)>) {
        if self.busy.get() || self.runtime.read_only_mode {
            return;
        }
        let epoch = self.begin();
        self.message(
            tr(
                self.loc,
                "正在核对模块和启动规则…",
                "Checking modules and boot rules…",
            ),
            false,
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.runtime,
            async { tokio::task::spawn_blocking(probe_kernel_modules).await },
            move |result| {
                let Some(state) = weak.upgrade().filter(|s| s.epoch.get() == epoch) else {return};
                let loc = state.loc;
                let snapshot = result.ok().map(Arc::new);
                *state.snapshot.borrow_mut() = snapshot.clone();
                for policy in POLICIES {
                    state.render_policy(policy);
                }
                state.render_list();
                state.finish();
                let Some(snapshot) = snapshot else {
                    let error = copy::format_probe_error_msg(tr(loc, "请刷新重试。", "Refresh and try again."),loc);
                    state.ui.loaded_badge.set_text(tr(loc,"不可用","Unavailable"));
                    state.empty_list(&error);
                    state.message(&error,true);
                    return;
                };
                if let Some((note, error)) = note {
                    state.message(note,error);
                } else if POLICIES.iter().any(|&policy| snapshot.entries(policy).is_err()) {
                    state.message(tr(loc,
                        "部分规则无法安全读取。展开启动设置查看原因，已读到的规则仍可移除。",
                        "Some rules could not be read safely. Expand boot settings for details. Readable rules can still be removed."),true);
                } else if !snapshot.can_check_usage() {
                    state.message(tr(loc,"无法核对运行状态，已暂停新增黑名单项。","Cannot verify running modules. Blacklist additions are paused."),true);
                } else {
                    state.message(copy::protected_module_hint_msg(loc),false);
                }
            }
        );
    }
}
