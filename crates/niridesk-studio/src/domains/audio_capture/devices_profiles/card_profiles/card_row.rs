//! Per-card row builder for Domain 4 Card 2 (`"audio-card-profiles"`).
//!
//! - **Owns**: [`build_single_card_profile_row`], Bluetooth codec segmented bar, and compact
//!   ellipsizing card-profile `DropDown` wiring.
//! - **Does NOT own**: Card scanning / section card assembly (`mod.rs`) or pure label/sanitization
//!   logic (`labels_sanitize.rs`).
//! - **Safety & lifecycle**: Uses `glib::WeakRef` (`downgrade()`/`upgrade()`) for widgets captured
//!   inside async `set_card_profile` completions to prevent strong widget retention; passes raw
//!   Pulse/PipeWire card and profile names to `niridesk_sys::set_card_profile` while sanitizing all
//!   displayed strings and error toasts; uses a shared monotonic `action_gen` per card row so an
//!   older switch completion cannot trigger a redundant refresh after a newer switch finishes.

use std::cell::Cell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardInfo, AudioCardProfileInfo, BluetoothCodecKind, set_card_profile,
};

use super::super::super::{AudioDomainShared, build_compact_dropdown};
use super::super::echo_cancel::sanitize_canonical_text;
use super::super::routing_card::PROFILE_DROPDOWN_MAX_CHARS;
use super::labels_sanitize::{
    BT_ADDR_MAX_CHARS, CARD_DESC_MAX_CHARS, PROFILE_LABEL_MAX_CHARS, TOAST_ERROR_MAX_CHARS,
    advance_generation, format_card_subtitle, format_profile_dropdown_label,
    format_switch_error_toast, is_current_generation, localize_card_profile_label,
    sanitize_card_title,
};
use crate::domains::{DomainCoordinator, build_list_row, build_segmented, safe_icon};
use crate::runtime::StudioRuntime;

/// Clone an `AudioCardInfo` strictly for display formatting so the canonical 17-char
/// invisible/Bidi/BOM/ZWSP sanitizer runs before fallback/separator logic without mutating raw
/// backend identifiers passed to `set_card_profile`.
fn sanitize_card_for_display(card: &AudioCardInfo) -> AudioCardInfo {
    let mut clean = card.clone();
    clean.description = sanitize_canonical_text(&card.description, CARD_DESC_MAX_CHARS);
    clean.name = sanitize_canonical_text(&card.name, CARD_DESC_MAX_CHARS);
    clean.bluetooth_address = card
        .bluetooth_address
        .as_deref()
        .map(|s| sanitize_canonical_text(s, BT_ADDR_MAX_CHARS))
        .filter(|s| !s.is_empty());
    for p in &mut clean.profiles {
        p.description = sanitize_canonical_text(&p.description, PROFILE_LABEL_MAX_CHARS);
        if p.active && p.description.is_empty() {
            let clean_pname = sanitize_canonical_text(&p.name, PROFILE_LABEL_MAX_CHARS);
            if clean_pname.is_empty() {
                // Prevent a dangling separator in `format_card_subtitle` when active profile is blank.
                clean.active_profile = None;
            } else if clean_pname != p.name {
                p.description = clean_pname;
            }
        }
    }
    clean
}

/// Clone an `AudioCardProfileInfo` strictly for display formatting with canonical 17-char
/// invisible/Bidi/BOM/ZWSP stripping applied to `description` while preserving raw `name`.
fn sanitize_profile_for_display(profile: &AudioCardProfileInfo) -> AudioCardProfileInfo {
    let mut clean = profile.clone();
    clean.description = sanitize_canonical_text(&profile.description, PROFILE_LABEL_MAX_CHARS);
    clean
}

/// Build one hairline-separated `.nd-row` unit representing a single audio card:
/// headline (`icon | sanitized name + bus/profile caption | compact profile DropDown`) plus,
/// for Bluetooth cards with codec profiles, an indented codec segmented switcher.
pub(super) fn build_single_card_profile_row(
    card_info: &AudioCardInfo,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let box_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    box_card.add_css_class("nd-row");

    let display_card = sanitize_card_for_display(card_info);
    let (subtitle, sub_is_user) = format_card_subtitle(&display_card, loc);
    let safe_title = sanitize_card_title(&display_card);

    let head = build_list_row(None, &safe_title, Some(&subtitle), false);
    // The outer unit owns `.nd-row` padding + hairline; the inner headline line must not double it.
    head.root.remove_css_class("nd-row");
    head.title.add_css_class("nd-user-content");
    if sub_is_user && let Some(ref sub_lbl) = head.subtitle {
        sub_lbl.add_css_class("nd-user-content");
    }
    if let Some(inner) = head.root.downcast_ref::<gtk4::Box>() {
        let icon = safe_icon(card_info.icon_name.as_deref(), card_info.bus.icon_name());
        icon.set_pixel_size(16);
        icon.add_css_class("nd-nav-icon");
        icon.set_valign(gtk4::Align::Center);
        inner.prepend(&icon);
    }
    box_card.append(&head.root);

    // Shared monotonic generation + busy flag prevent interleaved or concurrent switches
    // between the Bluetooth codec segmented bar and the full profile dropdown on the same row.
    let action_gen = Rc::new(Cell::new(0_u64));
    let busy = Rc::new(Cell::new(false));
    let codec_weak_slot: Rc<std::cell::RefCell<Option<glib::WeakRef<gtk4::Box>>>> =
        Rc::new(std::cell::RefCell::new(None));
    let dd_weak_slot: Rc<std::cell::RefCell<Option<glib::WeakRef<gtk4::DropDown>>>> =
        Rc::new(std::cell::RefCell::new(None));

    if let Some(codec_line) = build_bluetooth_codec_bar(
        card_info,
        rt,
        coord,
        shared,
        &action_gen,
        &busy,
        &dd_weak_slot,
        loc,
    ) {
        *codec_weak_slot.borrow_mut() = Some(codec_line.downgrade());
        box_card.append(&codec_line);
    }

    if let Some(dd) = build_profile_dropdown(
        card_info,
        rt,
        coord,
        shared,
        &action_gen,
        &busy,
        &codec_weak_slot,
        loc,
    ) {
        *dd_weak_slot.borrow_mut() = Some(dd.downgrade());
        head.trailing.append(&dd);
    }

    box_card
}

/// Build the indented Bluetooth codec segmented switcher if the card is Bluetooth with >=1 codec.
// Single local call site (`build_single_card_profile_row`); wires 8 card/state/weak-slot handles into the codec bar.
#[allow(clippy::too_many_arguments)]
fn build_bluetooth_codec_bar(
    card_info: &AudioCardInfo,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    action_gen: &Rc<Cell<u64>>,
    busy: &Rc<Cell<bool>>,
    dd_weak_slot: &Rc<std::cell::RefCell<Option<glib::WeakRef<gtk4::DropDown>>>>,
    loc: UiLocale,
) -> Option<gtk4::Box> {
    let bt_codec_profiles: Vec<&AudioCardProfileInfo> = card_info
        .profiles
        .iter()
        .filter(|p| (p.available || p.active) && p.bluetooth_codec.is_some())
        .collect();
    if !card_info.is_bluetooth() || bt_codec_profiles.is_empty() {
        return None;
    }

    let codec_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    // Align under the card name (16px icon + 10px row spacing).
    codec_line.set_margin_start(26);
    let codec_lbl = gtk4::Label::new(Some(tr(loc, "蓝牙编码器", "Codec")));
    codec_lbl.add_css_class("nd-caption");
    codec_lbl.set_valign(gtk4::Align::Center);
    codec_line.append(&codec_lbl);

    // `(raw_profile_name, short_label)` owned for the async apply closure.
    let codec_specs: Rc<Vec<(String, String)>> = Rc::new(
        bt_codec_profiles
            .iter()
            .map(|p| {
                let short = match p.bluetooth_codec {
                    Some(BluetoothCodecKind::AptxHd) => "aptX-HD".to_string(),
                    Some(kind) => kind.short_label().to_string(),
                    None => "A2DP".to_string(),
                };
                (p.name.clone(), short)
            })
            .collect(),
    );
    // Tooltips use the localized profile label (never raw vendor descriptions) so the strict
    // single-language audit stays clean.
    let codec_tips: Vec<Option<String>> = bt_codec_profiles
        .iter()
        .map(|p| {
            let (txt, is_user) = localize_card_profile_label(p, loc);
            (!is_user).then_some(txt)
        })
        .collect();
    let opts: Vec<(usize, &str, Option<&str>)> = codec_specs
        .iter()
        .zip(codec_tips.iter())
        .enumerate()
        .map(|(i, ((_, short), tip))| (i, short.as_str(), tip.as_deref()))
        .collect();
    let active_idx = bt_codec_profiles
        .iter()
        .position(|p| p.active)
        .unwrap_or(usize::MAX);

    let line_weak = codec_line.downgrade();
    let rt_c = rt.clone();
    let coord_c = coord.clone();
    let shared_c = shared.clone();
    let c_name = card_info.name.clone();
    let specs_c = Rc::clone(&codec_specs);
    let gen_c = Rc::clone(action_gen);
    let busy_c = Rc::clone(busy);
    let dd_slot_c = Rc::clone(dd_weak_slot);
    let seg = build_segmented(&opts, active_idx, move |idx| {
        if rt_c.read_only_mode || busy_c.get() {
            return;
        }
        let Some((p_name, short)) = specs_c.get(idx).cloned() else {
            return;
        };
        busy_c.set(true);
        let my_gen = advance_generation(&gen_c);
        if let Some(line) = line_weak.upgrade() {
            line.set_sensitive(false);
        }
        if let Some(dd) = dd_slot_c.borrow().as_ref().and_then(|w| w.upgrade()) {
            dd.set_sensitive(false);
        }
        let line_done = line_weak.clone();
        let dd_slot_done = Rc::clone(&dd_slot_c);
        let gen_done = Rc::clone(&gen_c);
        let busy_done = Rc::clone(&busy_c);
        let ro_done = rt_c.read_only_mode;
        let audio_c = rt_c.audio.clone();
        let sh = shared_c.clone();
        let cd = coord_c.clone();
        let cn = c_name.clone();
        coord_c.spawn_scoped(
            &rt_c,
            async move {
                // Pass raw Pulse/PipeWire card and profile names directly to the backend.
                let res = set_card_profile(&cn, &p_name).await.map_err(|e| e.to_string());
                let snap = audio_c.refresh_snapshot().await.ok();
                (res, snap)
            },
            move |(res, snap_opt)| {
                if !is_current_generation(&gen_done, my_gen) {
                    return;
                }
                busy_done.set(false);
                if let Some(line) = line_done.upgrade() {
                    line.set_sensitive(!ro_done);
                }
                if let Some(dd) = dd_slot_done.borrow().as_ref().and_then(|w| w.upgrade()) {
                    dd.set_sensitive(!ro_done);
                }
                match res {
                    Ok(()) => {
                        cd.toast(&match loc {
                            UiLocale::ZhCn => format!("已切换蓝牙编码器：{short}"),
                            UiLocale::EnUs => format!("Switched codec to {short}"),
                        });
                    }
                    Err(err) => {
                        let clean_err = sanitize_canonical_text(&err, TOAST_ERROR_MAX_CHARS);
                        cd.toast(&format_switch_error_toast(
                            "切换声卡配置失败：",
                            "Failed switching profile: ",
                            &clean_err,
                            loc,
                        ));
                    }
                }
                if let Some(ref s) = snap_opt {
                    sh.apply_snapshot(s);
                }
                sh.trigger_cards_refresh();
            },
        );
    });
    // Codec identifiers (LDAC / aptX / SBC-XQ) are technical tokens, not UI copy.
    seg.container.add_css_class("nd-user-content");
    if rt.read_only_mode {
        seg.set_sensitive(false);
    }
    codec_line.append(&seg.container);
    Some(codec_line)
}

/// Build the compact ellipsizing full card profile `DropDown` for the headline trailing slot.
// Single local call site (`build_single_card_profile_row`); wires 8 card/state/weak-slot handles into the profile dropdown.
#[allow(clippy::too_many_arguments)]
fn build_profile_dropdown(
    card_info: &AudioCardInfo,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    action_gen: &Rc<Cell<u64>>,
    busy: &Rc<Cell<bool>>,
    codec_weak_slot: &Rc<std::cell::RefCell<Option<glib::WeakRef<gtk4::Box>>>>,
    loc: UiLocale,
) -> Option<gtk4::DropDown> {
    let selectable_profiles: Vec<&AudioCardProfileInfo> = card_info
        .profiles
        .iter()
        .filter(|p| p.available || p.active)
        .collect();
    if selectable_profiles.is_empty() {
        return None;
    }

    let mut labels: Vec<String> = Vec::with_capacity(selectable_profiles.len());
    let mut prof_names: Vec<String> = Vec::with_capacity(selectable_profiles.len());
    let mut active_idx = 0_u32;
    let mut any_unlocalized = false;
    for (i, p) in selectable_profiles.iter().enumerate() {
        let clean_p = sanitize_profile_for_display(p);
        let (raw_txt, is_user) = format_profile_dropdown_label(&clean_p, loc);
        let mut safe_txt = if is_user {
            sanitize_canonical_text(&raw_txt, PROFILE_LABEL_MAX_CHARS + 32)
        } else {
            raw_txt
        };
        if is_user && loc.is_zh() && safe_txt == "声卡模式 ()" {
            safe_txt = clean_p.description.clone();
            if safe_txt.is_empty() {
                safe_txt = tr(loc, "声卡模式", "Profile").to_string();
            }
        }
        if is_user {
            any_unlocalized = true;
        }
        labels.push(safe_txt);
        // Keep the raw Pulse/PipeWire profile identifier untouched for backend switching.
        prof_names.push(p.name.clone());
        if p.active {
            active_idx = i as u32;
        }
    }

    let dd = build_compact_dropdown(&labels, PROFILE_DROPDOWN_MAX_CHARS);
    if any_unlocalized {
        dd.add_css_class("nd-user-content");
    }
    dd.set_tooltip_text(Some(tr(loc, "切换声卡工作模式", "Switch card profile")));
    dd.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "声卡工作模式",
        "Audio Card Profile",
    ))]);
    if rt.read_only_mode {
        dd.set_sensitive(false);
    }

    let sup = Rc::new(Cell::new(true));
    dd.set_selected(active_idx);
    sup.set(false);

    let rt_c = rt.clone();
    let coord_c = coord.clone();
    let shared_c = shared.clone();
    let c_name = card_info.name.clone();
    let sup_c = Rc::clone(&sup);
    let gen_c = Rc::clone(action_gen);
    let busy_c = Rc::clone(busy);
    let codec_slot_c = Rc::clone(codec_weak_slot);
    dd.connect_selected_notify(move |combo| {
        if sup_c.get() || rt_c.read_only_mode || busy_c.get() {
            return;
        }
        let pos = combo.selected() as usize;
        let Some(target_profile) = prof_names.get(pos).cloned() else {
            return;
        };
        busy_c.set(true);
        let my_gen = advance_generation(&gen_c);
        combo.set_sensitive(false);
        if let Some(line) = codec_slot_c.borrow().as_ref().and_then(|w| w.upgrade()) {
            line.set_sensitive(false);
        }
        let combo_weak = combo.downgrade();
        let codec_slot_done = Rc::clone(&codec_slot_c);
        let gen_done = Rc::clone(&gen_c);
        let busy_done = Rc::clone(&busy_c);
        let ro_done = rt_c.read_only_mode;
        let audio_c = rt_c.audio.clone();
        let sh = shared_c.clone();
        let cd = coord_c.clone();
        let cn = c_name.clone();
        coord_c.spawn_scoped(
            &rt_c,
            async move {
                // Pass raw Pulse/PipeWire card and profile names directly to the backend.
                let res = set_card_profile(&cn, &target_profile)
                    .await
                    .map_err(|e| e.to_string());
                let snap = audio_c.refresh_snapshot().await.ok();
                (res, snap)
            },
            move |(res, snap_opt)| {
                if !is_current_generation(&gen_done, my_gen) {
                    return;
                }
                busy_done.set(false);
                if let Some(combo_done) = combo_weak.upgrade() {
                    combo_done.set_sensitive(!ro_done);
                }
                if let Some(line) = codec_slot_done.borrow().as_ref().and_then(|w| w.upgrade()) {
                    line.set_sensitive(!ro_done);
                }
                match res {
                    Ok(()) => {
                        cd.toast(tr(
                            loc,
                            "已应用新的声卡配置文件。",
                            "Applied audio card profile.",
                        ));
                    }
                    Err(err) => {
                        let clean_err = sanitize_canonical_text(&err, TOAST_ERROR_MAX_CHARS);
                        cd.toast(&format_switch_error_toast(
                            "切换声卡配置文件失败：",
                            "Failed setting card profile: ",
                            &clean_err,
                            loc,
                        ));
                    }
                }
                if let Some(ref s) = snap_opt {
                    sh.apply_snapshot(s);
                }
                sh.trigger_cards_refresh();
            },
        );
    });

    Some(dd)
}
