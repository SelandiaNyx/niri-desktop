//! Mouse and touchpad fields of the input-devices form. Every setting
//! has an independent change signal. No cursor theme, gesture or device
//! option is included in the draft unless the user changed it here.

use super::helpers::{ACCEL_SPEED_DEFAULT, ACCEL_SPEED_MAX, ACCEL_SPEED_MIN, snap_accel_speed};
use crate::domains::{
    build_group_label, build_list,
    niri_settings::{
        Form, Key, ScaleSpec,
        Value::{Choice, Number, Unset},
    },
};
use gtk4::prelude::*;
use niridesk_design::tr;

fn speed() -> ScaleSpec {
    ScaleSpec {
        min: ACCEL_SPEED_MIN,
        max: ACCEL_SPEED_MAX,
        step: 0.05,
        suggested: ACCEL_SPEED_DEFAULT,
        snap: snap_accel_speed,
        clear: false,
    }
}

pub(super) fn mouse(host: &gtk4::Box, form: &Form) {
    let l = form.loc;
    host.append(&build_group_label(tr(l, "鼠标与指针", "Mouse and pointer")));
    let list = build_list();
    form.scale(&list, Key::MouseSpeed, speed());
    form.segments(
        &list,
        Key::MouseCurve,
        &[
            (Choice("flat".into()), tr(l, "恒定", "Flat")),
            (Choice("adaptive".into()), tr(l, "自适应", "Adaptive")),
        ],
    );
    form.toggle(&list, Key::MouseNatural, None);
    form.dropdown(
        &list,
        Key::HideDelay,
        vec![
            (Unset, tr(l, "未指定", "Unset").into()),
            (Number(3000.), tr(l, "3 秒后", "After 3 seconds").into()),
            (Number(5000.), tr(l, "5 秒后", "After 5 seconds").into()),
            (Number(10000.), tr(l, "10 秒后", "After 10 seconds").into()),
        ],
    );
    form.choices(
        &list,
        Key::Warp,
        vec![
            Unset,
            Choice(String::new()),
            Choice("center-xy".into()),
            Choice("center-xy-always".into()),
        ],
    );
    host.append(&list);
}

pub(super) fn touchpad(host: &gtk4::Box, form: &Form) {
    host.append(&build_group_label(tr(form.loc, "触控板", "Touchpad")));
    let list = build_list();
    form.scale(&list, Key::TouchSpeed, speed());
    form.toggle(&list, Key::Tap, None);
    form.toggle(&list, Key::DisableWhileTyping, None);
    form.toggle(&list, Key::TouchNatural, None);
    form.choices(
        &list,
        Key::TapMap,
        vec![
            Unset,
            Choice("left-right-middle".into()),
            Choice("left-middle-right".into()),
        ],
    );
    host.append(&list);
}
