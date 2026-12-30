//! Keyboard portion of input-devices. Missing layouts are shown as unset,
//! never silently mapped to US. Custom layouts are preserved verbatim until
//! an explicit preset change. Fcitx5 has its own Studio editor.

use super::helpers::{
    REPEAT_DELAY_DEFAULT_MS, REPEAT_DELAY_MAX_MS, REPEAT_DELAY_MIN_MS, REPEAT_RATE_DEFAULT,
    REPEAT_RATE_MAX, REPEAT_RATE_MIN, build_xkb_options, clamp_repeat_delay, clamp_repeat_rate,
    parse_xkb_option,
};
use super::settings_sections::{mouse, touchpad};
use crate::{
    domains::{
        DomainCoordinator, build_group_label, build_list, build_section_card, make_pill_button,
        niri_settings::{Editors, Form, Group, Key, ScaleSpec, Value},
    },
    runtime::StudioRuntime,
};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};

pub(in super::super) fn build_input_settings_card(
    runtime: &StudioRuntime,
    editors: &Editors,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "键盘、鼠标、触控板与输入法",
            "Keyboard, Mouse, Touchpad & Input Method",
        ),
        Some(tr(
            loc,
            "调整按键连发、指针移动和触控板轻点。输入法可单独设置。",
            "Adjust key repeat, pointer movement and touchpad taps. Manage input methods separately.",
        )),
    );
    let fcitx = make_pill_button(tr(loc, "输入法设置", "Input method"), false);
    let nav = coord.clone();
    fcitx.connect_clicked(move |_| nav.navigate_to(StudioTab::DisplayInput, "input-fcitx5"));
    actions.append(&fcitx);
    body.append(&editors.build(runtime, coord, loc, Group::Input, controls));
    card
}

pub(in crate::domains) fn controls(host: &gtk4::Box, form: &Form) {
    host.append(&build_group_label(tr(form.loc, "键盘", "Keyboard")));
    let list = build_list();
    // Request only the bounded list of presets. The dropdown shows the
    // exact original pair separately when it is not among these choices.
    let (codes, labels, _) = build_xkb_options("", "", form.loc);
    let choices = codes
        .into_iter()
        .zip(labels)
        .map(|(code, label)| {
            let (layout, variant) = parse_xkb_option(&code);
            (Value::Keyboard { layout, variant }, label)
        })
        .collect();
    form.dropdown(&list, Key::Keyboard, choices);
    form.scale(
        &list,
        Key::Delay,
        ScaleSpec {
            min: REPEAT_DELAY_MIN_MS.into(),
            max: REPEAT_DELAY_MAX_MS.into(),
            suggested: REPEAT_DELAY_DEFAULT_MS.into(),
            step: 25.,
            snap: |n| clamp_repeat_delay(n).into(),
            clear: false,
        },
    );
    form.scale(
        &list,
        Key::Rate,
        ScaleSpec {
            min: REPEAT_RATE_MIN.into(),
            max: REPEAT_RATE_MAX.into(),
            suggested: REPEAT_RATE_DEFAULT.into(),
            step: 1.,
            snap: |n| clamp_repeat_rate(n).into(),
            clear: false,
        },
    );
    form.toggle(&list, Key::NumLock, None);
    host.append(&list);
    mouse(host, form);
    touchpad(host, form);
}
