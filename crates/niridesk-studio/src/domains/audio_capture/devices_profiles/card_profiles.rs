//! Domain 4 Card 2 (`"audio-card-profiles"`): Dynamic audio card profile switcher and
//! Bluetooth codec segmented bar (`LDAC`, `aptX HD`, `aptX`, `AAC`, `SBC-XQ`, `SBC`, `HFP`).
//!
//! - **Owns**: `format_card_count_badge`, `localize_card_profile_label`,
//!   `build_card_profiles_card`, and `build_single_card_profile_row`.
//! - **Does NOT own**: Output/Input volume routing (`routing_card`) or PipeWire WebRTC
//!   echo cancellation (`echo_cancel`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioCardInfo, AudioCardProfileInfo, AudioCardsProbe, AudioSnapshot, BluetoothCodecKind,
    probe_audio_cards_status, set_card_profile,
};

use super::super::{AudioDomainShared, build_compact_dropdown, build_icon_pill, build_list_note_row};
use super::routing_card::PROFILE_DROPDOWN_MAX_CHARS;
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_list_row, build_section_card, build_segmented,
    clear_box_children, safe_icon, set_badge_state,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::audio_capture) fn format_card_count_badge(
    probe: &AudioCardsProbe,
    loc: UiLocale,
) -> (BadgeKind, String) {
    if !probe.pactl_available {
        (
            BadgeKind::Warn,
            tr(loc, "音频控制工具缺失", "pactl Unavailable").to_string(),
        )
    } else if !probe.pipewire_online {
        (
            BadgeKind::Warn,
            tr(loc, "PipeWire 离线", "PipeWire Offline").to_string(),
        )
    } else {
        let bt_count = probe.cards.iter().filter(|c| c.is_bluetooth()).count();
        let txt = match (loc, bt_count) {
            (UiLocale::ZhCn, 0) => format!("{} 张声卡", probe.cards.len()),
            (UiLocale::ZhCn, b) => format!("{} 张声卡 · {b} 蓝牙", probe.cards.len()),
            (UiLocale::EnUs, 0) => format!("{} Cards", probe.cards.len()),
            (UiLocale::EnUs, b) => format!("{} Cards · {b} BT", probe.cards.len()),
        };
        (BadgeKind::Accent, txt)
    }
}

/// Format an `AudioCardProfileInfo` strictly in the active single language.
/// Returns `(localized_label, needs_user_content_class)` so exotic vendor profile names still
/// pass strict `validate_single_language_copy` without leaking untranslated English words.
pub(in crate::domains::audio_capture) fn localize_card_profile_label(
    profile: &AudioCardProfileInfo,
    loc: UiLocale,
) -> (String, bool) {
    let name_low = profile.name.trim().to_ascii_lowercase();
    if name_low == "off" {
        return (tr(loc, "已关闭", "Off").to_string(), false);
    }
    if name_low == "pro-audio" {
        return (
            tr(loc, "专业音频模式", "Pro Audio").to_string(),
            false,
        );
    }
    if let Some(codec) = profile.bluetooth_codec {
        let label = match (codec, loc) {
            (BluetoothCodecKind::Ldac, UiLocale::ZhCn) => "高解析音频 (A2DP · LDAC)",
            (BluetoothCodecKind::Ldac, UiLocale::EnUs) => "High Fidelity (A2DP · LDAC)",
            (BluetoothCodecKind::AptxHd, UiLocale::ZhCn) => "高清音频 (A2DP · aptX-HD)",
            (BluetoothCodecKind::AptxHd, UiLocale::EnUs) => "High Fidelity (A2DP · aptX-HD)",
            (BluetoothCodecKind::Aptx, UiLocale::ZhCn) => "低延迟音频 (A2DP · aptX)",
            (BluetoothCodecKind::Aptx, UiLocale::EnUs) => "High Fidelity (A2DP · aptX)",
            (BluetoothCodecKind::Aac, UiLocale::ZhCn) => "高品质音频 (A2DP · AAC)",
            (BluetoothCodecKind::Aac, UiLocale::EnUs) => "High Fidelity (A2DP · AAC)",
            (BluetoothCodecKind::SbcXq, UiLocale::ZhCn) => "增强带宽 (A2DP · SBC-XQ)",
            (BluetoothCodecKind::SbcXq, UiLocale::EnUs) => "High Fidelity (A2DP · SBC-XQ)",
            (BluetoothCodecKind::Sbc, UiLocale::ZhCn) => "标准兼容 (A2DP · SBC)",
            (BluetoothCodecKind::Sbc, UiLocale::EnUs) => "Standard Playback (A2DP · SBC)",
            (BluetoothCodecKind::HeadsetUnit, UiLocale::ZhCn) => "语音通话模式 (HFP/HSP)",
            (BluetoothCodecKind::HeadsetUnit, UiLocale::EnUs) => "Handsfree Headset (HFP/HSP)",
            (BluetoothCodecKind::Other, UiLocale::ZhCn) => "蓝牙立体声 (A2DP)",
            (BluetoothCodecKind::Other, UiLocale::EnUs) => "Bluetooth Stereo (A2DP)",
        };
        return (label.to_string(), false);
    }

    if name_low.contains("hdmi") {
        let has_in = name_low.contains("+input:");
        let txt = if name_low.contains("surround71") || name_low.contains("surround-71") {
            if has_in {
                tr(loc, "HDMI/DP 7.1 环绕输出 + 麦克风", "HDMI/DP Surround 7.1 + Input")
            } else {
                tr(loc, "HDMI/DP 7.1 环绕声输出", "HDMI/DP Surround 7.1")
            }
        } else if name_low.contains("surround") {
            if has_in {
                tr(loc, "HDMI/DP 5.1 环绕输出 + 麦克风", "HDMI/DP Surround 5.1 + Input")
            } else {
                tr(loc, "HDMI/DP 5.1 环绕声输出", "HDMI/DP Surround 5.1")
            }
        } else if has_in {
            tr(loc, "HDMI/DP 数字立体声 + 麦克风", "HDMI/DP Digital Stereo + Input")
        } else {
            tr(loc, "HDMI/DP 数字立体声输出", "HDMI/DP Digital Stereo")
        };
        let suffix = name_low
            .split("extra")
            .nth(1)
            .and_then(|s| s.split('+').next())
            .and_then(|n| n.parse::<u32>().ok())
            .map(|n| n + 1);
        return match suffix {
            Some(port_num) => (format!("{txt} #{port_num}"), false),
            None => (txt.to_string(), false),
        };
    }

    if name_low.contains("iec958") || name_low.contains("spdif") {
        let txt = if name_low.contains("ac3") {
            tr(loc, "数字光纤 5.1 环绕输出", "Digital Optical 5.1 (IEC958)")
        } else if name_low.contains("+input:") {
            tr(loc, "数字光纤立体声双工", "Digital Optical Duplex (IEC958)")
        } else {
            tr(loc, "数字光纤立体声输出", "Digital Optical Output (IEC958)")
        };
        return (txt.to_string(), false);
    }

    if name_low == "output:analog-stereo+input:analog-stereo" {
        return (
            tr(loc, "模拟立体声双工 (输出 + 麦克风)", "Analog Stereo Duplex").to_string(),
            false,
        );
    }
    if name_low == "output:analog-stereo" {
        return (
            tr(loc, "模拟立体声输出", "Analog Stereo Output").to_string(),
            false,
        );
    }
    if name_low == "input:analog-stereo" {
        return (
            tr(loc, "模拟立体声麦克风输入", "Analog Stereo Input").to_string(),
            false,
        );
    }
    if name_low.contains("analog-surround") {
        let ch = if name_low.contains("51") {
            "5.1"
        } else if name_low.contains("41") {
            "4.1"
        } else if name_low.contains("40") {
            "4.0"
        } else if name_low.contains("21") {
            "2.1"
        } else {
            "5.1"
        };
        let txt = match (loc, name_low.contains("+input:")) {
            (UiLocale::ZhCn, true) => format!("模拟 {ch} 环绕输出 + 麦克风"),
            (UiLocale::ZhCn, false) => format!("模拟 {ch} 环绕声输出"),
            (UiLocale::EnUs, true) => format!("Analog Surround {ch} + Input"),
            (UiLocale::EnUs, false) => format!("Analog Surround {ch}"),
        };
        return (txt, false);
    }

    (profile.description.clone(), true)
}

pub(in crate::domains::audio_capture) fn build_card_profiles_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "声卡配置与蓝牙编码器",
            "Audio Card Profiles & Bluetooth Codecs",
        ),
        Some(tr(
            loc,
            "切换每张声卡的输出输入工作模式，支持专业音频、HDMI/DP 环绕声及蓝牙 LDAC / aptX / AAC / SBC-XQ 编码。",
            "Switch active card profiles including Pro Audio, HDMI/DP surround, and Bluetooth LDAC / aptX / AAC / SBC-XQ codecs.",
        )),
    );

    let card_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    card_badge.add_css_class("nd-badge");
    card_badge.add_css_class("nd-tabular");

    let refresh_btn = build_icon_pill(
        "view-refresh-symbolic",
        "emblem-synchronizing-symbolic",
        tr(loc, "重新扫描声卡与蓝牙编码器", "Rescan audio cards and Bluetooth codecs"),
    );
    actions.append(&card_badge);
    actions.append(&refresh_btn);

    let list_box = build_list();
    body.append(&list_box);

    let last_sig: Rc<RefCell<Option<Vec<String>>>> = Rc::new(RefCell::new(None));
    let probed_once = Rc::new(Cell::new(false));
    let probe_seq = Rc::new(Cell::new(0_u64));

    let trigger_probe: Rc<dyn Fn()>;
    {
        let rt_c = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let badge_w = card_badge.clone();
        let list_w = list_box.clone();
        let probed_r = Rc::clone(&probed_once);
        let seq_r = Rc::clone(&probe_seq);

        let render_probe: Rc<dyn Fn(&AudioCardsProbe)> = {
            let rt_r = rt_c.clone();
            let coord_r = coord_c.clone();
            let shared_r = shared_c.clone();
            let bw = badge_w.clone();
            let lw = list_w.clone();

            Rc::new(move |probe: &AudioCardsProbe| {
                let (kind, b_txt) = format_card_count_badge(probe, loc);
                set_badge_state(&bw, kind, &b_txt);
                clear_box_children(&lw);

                if !probe.pactl_available {
                    lw.append(&build_list_note_row(tr(
                        loc,
                        "未检测到音频控制工具，无法读取声卡配置文件。",
                        "pactl was not found in PATH; card profile controls are unavailable.",
                    )));
                    return;
                }
                if !probe.pipewire_online {
                    lw.append(&build_list_note_row(tr(
                        loc,
                        "PipeWire 音频服务当前离线，请启动用户音频服务后刷新。",
                        "PipeWire daemon is currently offline; start PipeWire and refresh.",
                    )));
                    return;
                }
                if probe.cards.is_empty() {
                    lw.append(&build_list_note_row(tr(
                        loc,
                        "当前未发现可用的硬件或蓝牙声卡。",
                        "No hardware or Bluetooth audio cards were detected.",
                    )));
                    return;
                }

                for card_info in &probe.cards {
                    let row = build_single_card_profile_row(
                        card_info,
                        &rt_r,
                        &coord_r,
                        &shared_r,
                        loc,
                    );
                    lw.append(&row);
                }
            })
        };

        let render_for_probe = Rc::clone(&render_probe);
        trigger_probe = Rc::new(move || {
            if rt_c.read_only_mode {
                set_badge_state(&badge_w, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
                clear_box_children(&list_w);
                list_w.append(&build_list_note_row(tr(
                    loc,
                    "只读预览模式下不实时扫描音频声卡。",
                    "Audio card profile probing is paused in read-only preview mode.",
                )));
                return;
            }
            probed_r.set(true);
            let my_seq = seq_r.get().wrapping_add(1);
            seq_r.set(my_seq);
            let seq_check = Rc::clone(&seq_r);
            let render_done = Rc::clone(&render_for_probe);
            coord_c.spawn_scoped(&rt_c, probe_audio_cards_status(), move |probe| {
                if seq_check.get() == my_seq {
                    render_done(&probe);
                }
            });
        });
    }

    *shared.refresh_cards_hook.borrow_mut() = Some(Rc::clone(&trigger_probe));

    // Initial load
    trigger_probe();

    // Auto-refresh card profiles whenever sink/source list topology changes (e.g. Bluetooth plug/unplug)
    {
        let sig_ref = Rc::clone(&last_sig);
        let trig = Rc::clone(&trigger_probe);
        let probed_r = Rc::clone(&probed_once);
        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            let mut sig: Vec<String> = snap.sinks.iter().map(|s| s.name.clone()).collect();
            sig.extend(snap.sources.iter().filter(|s| !s.is_monitor).map(|s| s.name.clone()));
            let mut guard = sig_ref.borrow_mut();
            let changed = match &*guard {
                None => {
                    *guard = Some(sig);
                    false
                }
                Some(prev) => {
                    if *prev != sig {
                        *guard = Some(sig);
                        true
                    } else {
                        false
                    }
                }
            };
            if changed && probed_r.get() {
                trig();
            }
        }));
    }

    {
        let trig = Rc::clone(&trigger_probe);
        refresh_btn.connect_clicked(move |_| {
            trig();
        });
    }

    card
}

fn build_single_card_profile_row(
    card_info: &AudioCardInfo,
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    // One hairline-separated `.nd-row` unit per card: the headline line (icon | name + bus/profile
    // caption | compact profile DropDown) plus, for Bluetooth cards, an indented codec segmented line.
    let box_card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    box_card.add_css_class("nd-row");

    let mut sub_parts: Vec<String> = vec![card_info.bus.label(loc.is_zh()).to_string()];
    let mut sub_is_user = false;
    if let Some(active_prof) = card_info.active_profile_info() {
        let (prof_txt, is_user) = localize_card_profile_label(active_prof, loc);
        sub_parts.push(prof_txt);
        sub_is_user |= is_user;
    }
    if let Some(ref bt_addr) = card_info.bluetooth_address {
        sub_parts.push(bt_addr.clone());
        sub_is_user = true;
    }
    let subtitle = sub_parts.join(" · ");

    let head = build_list_row(None, &card_info.description, Some(&subtitle), false);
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

    // Quick Bluetooth Codec segmented switcher (only for Bluetooth cards with >=1 codec profile)
    let bt_codec_profiles: Vec<&AudioCardProfileInfo> = card_info
        .profiles
        .iter()
        .filter(|p| (p.available || p.active) && p.bluetooth_codec.is_some())
        .collect();
    if card_info.is_bluetooth() && !bt_codec_profiles.is_empty() {
        let codec_line = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
        // Align under the card name (16px icon + 10px row spacing).
        codec_line.set_margin_start(26);
        let codec_lbl = gtk4::Label::new(Some(tr(loc, "蓝牙编码器", "Codec")));
        codec_lbl.add_css_class("nd-caption");
        codec_lbl.set_valign(gtk4::Align::Center);
        codec_line.append(&codec_lbl);

        // `(profile_name, short_label)` owned for the async apply closure.
        let codec_specs: Rc<Vec<(String, String)>> = Rc::new(
            bt_codec_profiles
                .iter()
                .map(|p| {
                    let short = match p.bluetooth_codec {
                        Some(BluetoothCodecKind::AptxHd) => "aptX HD".to_string(),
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
        let seg = build_segmented(&opts, active_idx, move |idx| {
            if rt_c.read_only_mode {
                return;
            }
            let Some((p_name, short)) = specs_c.get(idx).cloned() else {
                return;
            };
            if let Some(line) = line_weak.upgrade() {
                line.set_sensitive(false);
            }
            let line_done = line_weak.clone();
            let audio_c = rt_c.audio.clone();
            let sh = shared_c.clone();
            let cd = coord_c.clone();
            let cn = c_name.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let res = set_card_profile(&cn, &p_name).await.map_err(|e| e.to_string());
                    let snap = audio_c.refresh_snapshot().await.ok();
                    (res, snap)
                },
                move |(res, snap_opt)| {
                    if let Some(line) = line_done.upgrade() {
                        line.set_sensitive(true);
                    }
                    match res {
                        Ok(()) => {
                            cd.toast(&match loc {
                                UiLocale::ZhCn => format!("已切换蓝牙编码器：{short}"),
                                UiLocale::EnUs => format!("Switched codec to {short}"),
                            });
                        }
                        Err(err) => {
                            cd.toast(&match loc {
                                UiLocale::ZhCn => format!("切换声卡配置失败：{err}"),
                                UiLocale::EnUs => format!("Failed switching profile: {err}"),
                            });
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
        box_card.append(&codec_line);
    }

    // Full Card Profile Selector (compact ellipsizing DropDown in the headline's trailing slot)
    let selectable_profiles: Vec<&AudioCardProfileInfo> = card_info
        .profiles
        .iter()
        .filter(|p| p.available || p.active)
        .collect();
    if !selectable_profiles.is_empty() {
        let mut labels: Vec<String> = Vec::with_capacity(selectable_profiles.len());
        let mut prof_names: Vec<String> = Vec::with_capacity(selectable_profiles.len());
        let mut active_idx = 0_u32;
        let mut any_unlocalized = false;
        for (i, p) in selectable_profiles.iter().enumerate() {
            let (lbl_txt, is_user) = localize_card_profile_label(p, loc);
            if is_user {
                any_unlocalized = true;
            }
            let safe_txt = if is_user && loc.is_zh() {
                format!("{} ({})", tr(loc, "声卡模式", "Profile"), p.name)
            } else {
                lbl_txt
            };
            labels.push(safe_txt);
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
        dd.connect_selected_notify(move |combo| {
            if sup_c.get() || rt_c.read_only_mode {
                return;
            }
            let pos = combo.selected() as usize;
            let Some(target_profile) = prof_names.get(pos).cloned() else {
                return;
            };
            combo.set_sensitive(false);
            let combo_done = combo.clone();
            let audio_c = rt_c.audio.clone();
            let sh = shared_c.clone();
            let cd = coord_c.clone();
            let cn = c_name.clone();
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    let res = set_card_profile(&cn, &target_profile)
                        .await
                        .map_err(|e| e.to_string());
                    let snap = audio_c.refresh_snapshot().await.ok();
                    (res, snap)
                },
                move |(res, snap_opt)| {
                    combo_done.set_sensitive(true);
                    match res {
                        Ok(()) => {
                            cd.toast(tr(
                                loc,
                                "已应用新的声卡配置文件。",
                                "Applied audio card profile.",
                            ));
                        }
                        Err(err) => {
                            cd.toast(&match loc {
                                UiLocale::ZhCn => format!("切换声卡配置文件失败：{err}"),
                                UiLocale::EnUs => format!("Failed setting card profile: {err}"),
                            });
                        }
                    }
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                    sh.trigger_cards_refresh();
                },
            );
        });

        head.trailing.append(&dd);
    }

    box_card
}
