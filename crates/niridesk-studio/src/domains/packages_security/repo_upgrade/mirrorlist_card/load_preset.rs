//! Read-only initial load and explicit refresh. Presets can only prioritize
//! exact active HTTPS rows within each existing group. They never append,
//! enable, deduplicate or normalize a mirror address.

use super::super::mirrorlist_helpers::{
    format_mirror_preset_loaded_toast, mirror_region_preset_label,
};
use super::{
    View,
    helpers::{caption, explanation},
};
use crate::domains::{
    BadgeKind, clear_box_children, confirm_destructive, make_pill_button, set_badge_state,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{MirrorWorkspace, curated_mirror_region_presets};
use std::{rc::Rc, time::Duration};

impl View {
    pub(super) fn request_reload(self: &Rc<Self>, button: &gtk4::Button) {
        if !self.gate.idle() || self.panel.is_visible() {
            return;
        }
        if !self
            .draft
            .borrow()
            .as_ref()
            .is_some_and(MirrorWorkspace::dirty)
        {
            self.load();
            return;
        }
        let approval = self.gate.prompt();
        let weak = Rc::downgrade(self);
        let title = tr(self.loc, "放弃草稿并重新读取", "Discard draft and reload");
        confirm_destructive(
            Some(button),
            title,
            tr(
                self.loc,
                "未保存的镜像调整将被丢弃。",
                "Unsaved mirror adjustments will be discarded.",
            ),
            title,
            move || {
                if let Some(view) = weak.upgrade().filter(|v| v.gate.allowed(approval)) {
                    view.load()
                }
            },
        );
    }

    pub(super) fn load(self: &Rc<Self>) {
        let loc = self.loc;
        let Some(ticket) = self.begin(tr(
            loc,
            "正在读取镜像列表和仓库配置…",
            "Reading mirror and repository files…",
        )) else {
            return;
        };
        self.draft.replace(None);
        clear_box_children(&self.content);
        set_badge_state(
            &self.count,
            BadgeKind::Neutral,
            tr(loc, "读取中", "Loading"),
        );
        let weak = Rc::downgrade(self);
        self.coord.spawn_scoped(
            &self.rt,
            async {
                tokio::time::timeout(
                    Duration::from_secs(5),
                    tokio::task::spawn_blocking(MirrorWorkspace::open),
                )
                .await
                .ok()
                .and_then(Result::ok)
            },
            move |result| {
                let Some(view) = weak.upgrade().filter(|v| v.finish(ticket)) else {
                    return;
                };
                view.page.set(0);
                match result {
                    Some(Ok(draft)) => {
                        view.message.set_text("");
                        view.draft.replace(Some(draft));
                        view.render();
                    }
                    other => {
                        set_badge_state(&view.count, BadgeKind::Warn, tr(loc, "未知", "Unknown"));
                        view.message.set_text(match other {
                            Some(Err(issue)) => explanation(issue, loc),
                            _ => tr(
                                loc,
                                "读取超时或失败，未修改文件。",
                                "Reading failed or timed out. Files are unchanged.",
                            ),
                        })
                    }
                }
            },
        );
    }

    pub(super) fn presets(self: &Rc<Self>, ticket: u64) {
        let loc = self.loc;
        self.content.append(&caption(tr(loc,
            "地区优先只调整连续段内已经启用的匹配项。不会添加新地址或启用已关闭的镜像。",
            "Region preference moves active matches within each group. It never adds addresses or enables a disabled mirror.")));
        let buttons = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        for preset in curated_mirror_region_presets().iter().map(|p| p.preset) {
            let button = make_pill_button(mirror_region_preset_label(preset, loc), false);
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                let Some(view) = weak.upgrade().filter(|v| v.editable(ticket)) else {
                    return;
                };
                if view
                    .draft
                    .borrow_mut()
                    .as_mut()
                    .is_some_and(|ws| ws.prefer(preset))
                {
                    view.message
                        .set_text(&format_mirror_preset_loaded_toast(preset, loc));
                    view.page.set(0);
                    view.queue_redraw();
                } else {
                    view.message.set_text(tr(
                        loc,
                        "没有需要调整的已启用匹配项。",
                        "No active matches need to be moved.",
                    ));
                }
            });
            buttons.append(&button);
        }
        self.content.append(&buttons);
    }
}
