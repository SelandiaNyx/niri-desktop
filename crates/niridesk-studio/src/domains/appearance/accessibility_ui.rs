//! Accessibility suggestions are local drafts, never a hidden global write.
//! The two original rows for motion and contrast now have explicit scopes.
//! Every action goes through object_review. Nothing reads or restores the
//! stale legacy baseline, restarts an application, or changes opacity.

use super::{
    AppearanceSyncHooks,
    object_review::{Draft, Reviewer},
};
use crate::{
    desktop_settings::{Key, Value},
    domains::{
        DomainCoordinator, build_list, build_list_row, build_section_card, build_segmented,
        make_pill_button, set_pointer,
    },
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::AccessibilityPreset;
use std::{cell::Cell, rc::Rc};

type ReviewAction = Rc<dyn Fn(&gtk4::Button, Draft)>;

fn action(
    trailing: &gtk4::Box,
    lane: &ReviewAction,
    loc: UiLocale,
    key: Key,
    value: impl Fn() -> Option<Value> + 'static,
) {
    let button = make_pill_button(tr(loc, "预览", "Review"), false);
    let lane = lane.clone();
    button.connect_clicked(move |button| {
        lane(
            button,
            Draft {
                key,
                value: value(),
            },
        )
    });
    trailing.append(&button);
}

fn flag(
    list: &gtk4::Box,
    lane: &ReviewAction,
    loc: UiLocale,
    key: Key,
    title: &str,
    hint: &str,
) -> gtk4::Switch {
    let row = build_list_row(None, title, Some(hint), false);
    let switch = gtk4::Switch::builder()
        .valign(gtk4::Align::Center)
        .active(key == Key::Animations)
        .build();
    set_pointer(&switch);
    switch.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[row
        .title
        .upcast_ref()])]);
    row.trailing.append(&switch);
    let weak = switch.downgrade();
    action(&row.trailing, lane, loc, key, move || {
        let active = weak.upgrade()?.is_active();
        Some(if key == Key::Reduced {
            Value::Name(if active { "reduce" } else { "no-preference" }.to_owned())
        } else {
            Value::Flag(active)
        })
    });
    list.append(&row.root);
    switch
}

pub(super) fn build_accessibility_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    _hooks: &AppearanceSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, _, body) = build_section_card(
        tr(loc, "无障碍与视觉舒适度", "Accessibility & Visual Comfort"),
        Some(tr(
            loc,
            "以下均为草稿。选择方案只会填入建议值，预览单项时可查看目标当前值并撤销。",
            "These are drafts. Presets fill in suggestions. Review an individual destination to see its current value or undo a change.",
        )),
    );
    let status = gtk4::Label::new(Some(tr(
        loc,
        "每次只更改选中的一项。其他设置保持不变。",
        "Only the selected setting will change.",
    )));
    status.add_css_class("nd-caption");
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    let lane = Reviewer::new(runtime, coord, &status, loc);

    let review = Rc::new(move |button: &gtk4::Button, draft| lane.show(button, draft));
    let list = controls(&status, review, loc, runtime.read_only_mode);
    body.append(&list);
    body.append(&status);
    card
}

fn controls(status: &gtk4::Label, lane: ReviewAction, loc: UiLocale, read_only: bool) -> gtk4::Box {
    let list = build_list();
    list.set_sensitive(!read_only);
    let presets = build_list_row(None, tr(loc, "填入方案", "Fill draft"), None, false);
    list.append(&presets.root);

    let contrast = flag(
        &list,
        &lane,
        loc,
        Key::Contrast,
        tr(loc, "高对比度", "High contrast"),
        tr(
            loc,
            "供支持高对比度偏好的应用使用。",
            "For apps that honor the contrast preference.",
        ),
    );
    let reduced = flag(
        &list,
        &lane,
        loc,
        Key::Reduced,
        tr(loc, "减弱动效", "Reduced motion"),
        tr(
            loc,
            "本桌面或支持此偏好的会话应用。",
            "For NiriDesk or apps supporting this preference.",
        ),
    );
    let animations = flag(
        &list,
        &lane,
        loc,
        Key::Animations,
        tr(loc, "启用动画", "Enable animations"),
        tr(
            loc,
            "分别检查合成器、工具包或会话应用。",
            "Review Niri, GTK or the session setting separately.",
        ),
    );

    let cursor = Rc::new(Cell::new(24u32));
    let sizes = build_segmented(
        &[(24u32, "24", None), (32, "32", None), (48, "48", None)],
        24,
        {
            let cursor = cursor.clone();
            move |n| cursor.set(n)
        },
    );
    let row = build_list_row(
        None,
        tr(loc, "指针大小", "Cursor size"),
        Some(tr(
            loc,
            "单位为像素，保留当前指针主题。",
            "In pixels. Keeps the current theme.",
        )),
        false,
    );
    row.trailing.append(&sizes.container);
    action(&row.trailing, &lane, loc, Key::Size, {
        let cursor = cursor.clone();
        move || Some(Value::Size(cursor.get() as i32))
    });
    list.append(&row.root);

    let scale = Rc::new(Cell::new(100u16));
    let scales = build_segmented(
        &[
            (100u16, "100%", None),
            (115, "115%", None),
            (125, "125%", None),
            (135, "135%", None),
        ],
        100,
        {
            let scale = scale.clone();
            move |pct| scale.set(pct)
        },
    );
    let row = build_list_row(None, tr(loc, "文字缩放", "Text scale"), None, false);
    row.trailing.append(&scales.container);
    action(&row.trailing, &lane, loc, Key::TextScale, {
        let scale = scale.clone();
        move || Some(Value::Scale((f64::from(scale.get()) / 100.0).to_bits()))
    });
    list.append(&row.root);
    for (p, text) in [
        (AccessibilityPreset::Standard, tr(loc, "标准", "Standard")),
        (
            AccessibilityPreset::VisionComfort,
            tr(loc, "舒适", "Comfort"),
        ),
        (
            AccessibilityPreset::HighContrastLarge,
            tr(loc, "高对比", "Contrast"),
        ),
        (AccessibilityPreset::MotionSafe, tr(loc, "减动效", "Motion")),
    ] {
        let button = make_pill_button(text, false);
        let size = sizes.downgrade();
        let ratio = scales.downgrade();
        let (cursor, scale) = (cursor.clone(), scale.clone());
        let (high, reduce, animate) = (
            contrast.downgrade(),
            reduced.downgrade(),
            animations.downgrade(),
        );
        let message = status.downgrade();
        button.connect_clicked(move |_| {
            let draft = p.to_state();
            cursor.set(draft.cursor_size);
            scale.set(draft.text_scale_percent);
            size.set_active(draft.cursor_size);
            ratio.set_active(draft.text_scale_percent);
            for (weak, on) in [
                (&high, draft.high_contrast),
                (&reduce, draft.reduced_motion),
                (&animate, !draft.reduced_motion),
            ] {
                if let Some(switch) = weak.upgrade() {
                    switch.set_active(on);
                }
            }
            if let Some(status) = message.upgrade() {
                status.set_text(tr(
                    loc,
                    "已填入建议值，尚未保存。",
                    "Draft updated. Nothing saved.",
                ));
            }
        });
        presets.trailing.append(&button);
    }

    list
}

#[cfg(test)]
mod tests;
