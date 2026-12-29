//! Status and undo inside the existing presets card. The window owns the
//! ordered editor. The card owns only a status subscription and button
//! callbacks, all released on destruction or a tab rebuild.

use crate::{
    domains::set_pointer,
    runtime::{AppearanceStatus, StudioRuntime},
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use std::rc::Rc;

pub(super) fn append_controls(
    body: &gtk4::Box,
    controls: &gtk4::Box,
    rt: &StudioRuntime,
    loc: UiLocale,
) {
    body.append(controls);
    let Controls {
        row,
        refresh,
        undo,
        view,
    } = build(loc, rt.read_only_mode);
    rt.appearance.on_status(&view);
    let on_refresh = rt.clone();
    refresh.connect_clicked(move |_| on_refresh.refresh_appearance());
    let on_undo = rt.clone();
    undo.connect_clicked(move |_| on_undo.undo_appearance());
    // The weak listener on the editor cannot retain this row via buttons.
    row.connect_destroy(move |_| {
        let _lease = &view;
    });
    body.append(&row);
}

type Render = dyn Fn(AppearanceStatus, bool);

struct Controls {
    row: gtk4::Box,
    refresh: gtk4::Button,
    undo: gtk4::Button,
    view: Rc<Render>,
}

fn build(loc: UiLocale, preview: bool) -> Controls {
    let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let status = gtk4::Label::builder()
        .xalign(0.)
        .hexpand(true)
        .wrap(true)
        .width_chars(1)
        .build();
    status.add_css_class("nd-caption");
    row.append(&status);
    let refresh = gtk4::Button::with_label(tr(loc, "刷新", "Refresh"));
    let undo = gtk4::Button::with_label(tr(loc, "撤销外观更改", "Undo Appearance"));
    for btn in [&refresh, &undo] {
        btn.add_css_class("nd-action-secondary");
        set_pointer(btn);
        row.append(btn);
    }
    let view: Rc<Render> = {
        let (status, refresh, undo) = (status.downgrade(), refresh.downgrade(), undo.downgrade());
        Rc::new(move |stage, available| {
            let Some(status) = status.upgrade() else {
                return;
            };
            let text = if preview {
                tr(
                    loc,
                    "预览模式，不会保存外观。",
                    "Preview mode. Appearance changes are not saved.",
                )
            } else {
                stage.message(loc)
            };
            status.set_text(text);
            if let Some(btn) = refresh.upgrade() {
                btn.set_sensitive(!stage.busy());
            }
            if let Some(btn) = undo.upgrade() {
                btn.set_sensitive(!stage.busy() && !preview && available);
                btn.set_tooltip_text(Some(if available {
                    tr(
                        loc,
                        "恢复上次更改前的主题、侧栏或渲染偏好。",
                        "Restore the previous theme, rail or renderer preference.",
                    )
                } else {
                    tr(
                        loc,
                        "没有与当前外观匹配的撤销记录。",
                        "No undo record matches the current appearance.",
                    )
                }));
            }
        })
    };
    Controls {
        row,
        refresh,
        undo,
        view,
    }
}

#[test]
fn synthetic_controls_handle_readonly_busy_and_receipt_loss() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            for readonly in [true, false] {
                let Controls {
                    row,
                    refresh,
                    undo,
                    view,
                } = build(loc, readonly);
                let weak = row.downgrade();
                for stage in [
                    AppearanceStatus::Ready,
                    AppearanceStatus::Reading,
                    AppearanceStatus::Saving,
                    AppearanceStatus::Applied {
                        session: false,
                        undo: true,
                    },
                    AppearanceStatus::Failed(std::io::ErrorKind::AlreadyExists),
                ] {
                    for avail in [true, false] {
                        view(stage, avail);
                        assert_eq!(undo.is_sensitive(), !readonly && !stage.busy() && avail);
                        assert_eq!(refresh.is_sensitive(), !stage.busy());
                        assert!(row.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
                    }
                }
                drop(row);
                assert!(weak.upgrade().is_none());
                view(AppearanceStatus::Ready, true);
            }
        }
    })
}
