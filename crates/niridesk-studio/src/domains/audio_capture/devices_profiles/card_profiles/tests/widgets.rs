//! Offline bilingual GTK checks. Synthetic profiles emit proposals into
//! memory only. No controller, audio backend or Bluetooth stack is started.

use super::super::{
    Flow, Phase,
    card_row::{self, Choice},
    confirmation,
    labels_sanitize::format_profile_dropdown_label,
};
use super::{assert_single_lang, make_card, make_profile};
use gtk4::prelude::*;
use libadwaita::prelude::AlertDialogExt;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardBus, AudioCardInfo, BluetoothCodecKind, audio_profiles::ProfileEffect,
};
use std::{cell::RefCell, rc::Rc};

fn sample(active: Option<&str>) -> AudioCardInfo {
    let names = [
        "a2dp-sink",
        "a2dp-sink-ldac",
        "headset-head-unit-msbc",
        "off",
        "bap-sink-lc3",
        "a2dp-sink-aptx_ll",
        "a2dp-sink-opus_05",
        "a2dp-sink-faststream",
        "a2dp-sink-vendor",
    ];
    let profiles = names
        .into_iter()
        .map(|name| {
            let mut p = make_profile(
                name,
                "Mixed \u{202e}vendor",
                BluetoothCodecKind::from_profile_name(name),
                Some(name) == active,
            );
            p.sinks = u32::from(name != "off");
            p.sources = u32::from(name.starts_with("headset"));
            p
        })
        .collect();
    make_card(
        "bluez_card.fixture",
        "Bluetooth \u{202e} headset",
        AudioCardBus::Bluetooth,
        active,
        None,
        profiles,
    )
}

fn children(widget: &gtk4::Widget, out: &mut Vec<gtk4::Widget>) {
    out.push(widget.clone());
    let mut child = widget.first_child();
    while let Some(item) = child {
        children(&item, out);
        child = item.next_sibling();
    }
}

fn descendants(widget: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Widget> {
    let mut result = Vec::new();
    children(widget.as_ref(), &mut result);
    result
}

fn combo(row: &gtk4::Box) -> gtk4::DropDown {
    descendants(row)
        .into_iter()
        .find_map(|w| w.downcast().ok())
        .unwrap()
}

fn buttons(row: &gtk4::Box) -> Vec<gtk4::ToggleButton> {
    descendants(row)
        .into_iter()
        .filter(|w| w.has_css_class("nd-seg-btn"))
        .filter_map(|w| w.downcast().ok())
        .collect()
}

#[test]
fn off_unknown_codec_undo_and_cancel_remain_distinct_in_both_languages() {
    crate::run_on_adw_test_thread(|| {
        for loc in UiLocale::ALL {
            let data = sample(Some("off"));
            let calls = Rc::new(RefCell::new(Vec::new()));
            let record = calls.clone();
            let row = card_row::build(
                &data,
                true,
                true,
                loc,
                Rc::new(move |c| record.borrow_mut().push(c)),
            );
            let dd = combo(&row);
            assert!(dd.is_sensitive());
            assert_eq!(dd.selected(), 3);
            assert!(calls.borrow().is_empty());
            assert!(buttons(&row).iter().all(|b| !b.is_active()));
            dd.set_selected(2);
            assert_eq!(dd.selected(), 3);
            assert_eq!(
                calls.take(),
                vec![Choice::Switch("headset-head-unit-msbc".into())]
            );
            let codecs = buttons(&row);
            let ldac = codecs
                .iter()
                .find(|b| b.label().as_deref() == Some("LDAC"))
                .unwrap();
            ldac.set_active(true);
            assert_eq!(calls.take(), vec![Choice::Switch("a2dp-sink-ldac".into())]);
            assert!(codecs.iter().all(|b| !b.is_active()));
            let undo = descendants(&row)
                .into_iter()
                .filter_map(|w| w.downcast::<gtk4::Button>().ok())
                .find(|b| {
                    b.tooltip_text()
                        .as_deref()
                        .is_some_and(|s| s.contains("Undo") || s.contains("撤销"))
                })
                .unwrap();
            undo.emit_clicked();
            assert_eq!(calls.take(), vec![Choice::Undo]);
            let minimum = row.measure(gtk4::Orientation::Horizontal, -1).0;
            assert!((1..=600).contains(&minimum), "{loc:?} minimum={minimum}");
            assert!(descendants(&row).iter().any(|widget| {
                widget.has_css_class("nd-user-content")
                    && widget
                        .tooltip_text()
                        .is_some_and(|text| text.contains("Mixed vendor") && text.contains("off"))
            }));

            let unavailable = card_row::build(
                &sample(None),
                true,
                false,
                loc,
                Rc::new(|_| panic!("unknown")),
            );
            let unknown = combo(&unavailable);
            assert!(!unknown.is_sensitive() && unknown.selected() == 0);
            let caption = unknown
                .selected_item()
                .and_downcast::<gtk4::StringObject>()
                .unwrap()
                .string();
            assert!(caption.contains("未知") || caption.contains("Unknown"));
            unknown.set_selected(1);
            assert_eq!(unknown.selected(), 0);
            assert!(buttons(&unavailable).is_empty());

            for (from, to, restoring) in [(3, 2, false), (2, 3, true), (3, 8, false)] {
                let dialog = confirmation::dialog(
                    &data,
                    &data.profiles[from],
                    &data.profiles[to],
                    restoring,
                    loc,
                );
                assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
                assert_eq!(dialog.close_response(), "cancel");
                assert_single_lang(loc, dialog.body().as_str());
                let pane = dialog.extra_child().unwrap();
                let text = descendants(&pane)
                    .into_iter()
                    .filter_map(|w| w.downcast::<gtk4::Label>().ok())
                    .find(|l| l.has_css_class("nd-user-content"))
                    .unwrap()
                    .text();
                assert!(text.contains(&data.name) && text.contains(&data.profiles[from].name));
                assert!(text.contains(&data.profiles[to].name) && !text.contains('\u{202e}'));
                assert!(text.contains("Mixed vendor"));
            }
            let weak = row.downgrade();
            drop((undo, codecs, dd, row));
            assert!(weak.upgrade().is_none());
            eprintln!("CARD_PROFILE_GTK_COMPLETED {loc:?} minimum={minimum}");
        }
    });
}

#[test]
fn active_codec_reverts_before_confirmation_and_duplicate_badges_are_not_guessed() {
    crate::run_on_adw_test_thread(|| {
        let mut card = sample(Some("a2dp-sink-ldac"));
        let events = Rc::new(RefCell::new(Vec::new()));
        let record = events.clone();
        let row = card_row::build(
            &card,
            true,
            false,
            UiLocale::EnUs,
            Rc::new(move |c| record.borrow_mut().push(c)),
        );
        let controls = buttons(&row);
        assert!(controls[1].is_active());
        controls[0].set_active(true);
        assert!(controls[1].is_active() && !controls[0].is_active());
        assert_eq!(events.take(), vec![Choice::Switch("a2dp-sink".into())]);
        let mut alias = card.profiles[1].clone();
        alias.name = "a2dp_sink_ldac".into();
        alias.active = false;
        card.profiles.push(alias);
        let row = card_row::build(&card, true, false, UiLocale::EnUs, Rc::new(|_| {}));
        assert!(
            buttons(&row)
                .iter()
                .all(|b| b.label().as_deref() != Some("LDAC"))
        );
        assert_eq!(
            combo(&row).model().unwrap().n_items(),
            card.profiles.len() as u32
        );
        eprintln!("CARD_PROFILE_DUPLICATE_GTK_COMPLETED");
    });
}

#[test]
fn profile_names_do_not_promise_negotiated_codecs() {
    for loc in UiLocale::ALL {
        let data = sample(Some("off"));
        let (generic, _) = format_profile_dropdown_label(&data.profiles[0], loc);
        assert!(generic.contains("A2DP") && !generic.contains("SBC"));
        let (le, _) = format_profile_dropdown_label(&data.profiles[4], loc);
        assert!(le.contains("LC3") && !le.contains("A2DP"));
        for effect in [
            ProfileEffect::Switched,
            ProfileEffect::Restored,
            ProfileEffect::SwitchedWithoutUndo,
        ] {
            assert_single_lang(loc, confirmation::effect(effect, loc));
        }
    }
}

#[test]
fn late_reads_dialog_replies_and_writes_are_invalid_across_page_remaps() {
    let flow = Flow::default();
    let read = flow.enter(Phase::Reading, 3);
    assert!(flow.current(read, Phase::Reading));
    flow.dirty.set(true);
    assert!(flow.stale(3));
    let fresh = flow.enter(Phase::Reading, 4);
    assert!(!flow.current(read, Phase::Reading));
    assert!(!flow.stale(4));
    flow.phase.set(Some(Phase::Confirming));
    assert!(flow.current(fresh, Phase::Confirming));
    assert!(flow.stale(5));
    flow.hide();
    assert!(!flow.current(fresh, Phase::Confirming));
    let write = flow.enter(Phase::Writing, 5);
    flow.hide();
    let next = flow.enter(Phase::Reading, 5);
    assert!(!flow.current(write, Phase::Writing));
    assert!(flow.current(next, Phase::Reading));
}
