//! Domain 4 Card 2 (`"audio-card-profiles"`): Dynamic audio card profile switcher and
//! Bluetooth codec segmented bar (`LDAC`, `aptX HD`, `aptX`, `AAC`, `SBC-XQ`, `SBC`, `HFP`).
//!
//! - **Owns**: Section card orchestration (`build_card_profiles_card`) and re-exports of
//!   `format_card_count_badge` and `localize_card_profile_label`, split across `labels_sanitize`
//!   and `card_row`.
//! - **Does NOT own**: Output/Input volume routing (`routing_card`) or PipeWire WebRTC
//!   echo cancellation (`echo_cancel`).
//! - **Safety & lifecycle**: Holds `glib::WeakRef` handles for `card_badge` and `list_box` inside
//!   refresh/snapshot closures to prevent strong GTK widget retention cycles; gates async probe
//!   rendering with a monotonic generation counter so stale results cannot overwrite newer state.

mod card_row;
mod labels_sanitize;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AudioCardsProbe, AudioSnapshot, probe_audio_cards_status};

use super::super::{AudioDomainShared, build_icon_pill, build_list_note_row};
use card_row::build_single_card_profile_row;
use labels_sanitize::{advance_generation, is_current_generation, topology_signature};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_list, build_section_card, clear_box_children,
    set_badge_state,
};
use crate::runtime::StudioRuntime;

pub(in crate::domains::audio_capture) use labels_sanitize::format_card_count_badge;
#[cfg(test)]
pub(in crate::domains::audio_capture) use labels_sanitize::localize_card_profile_label;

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
        tr(
            loc,
            "重新扫描声卡与蓝牙编码器",
            "Rescan audio cards and Bluetooth codecs",
        ),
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
        let badge_weak = card_badge.downgrade();
        let list_weak = list_box.downgrade();
        let probed_r = Rc::clone(&probed_once);
        let seq_r = Rc::clone(&probe_seq);

        let render_probe: Rc<dyn Fn(&AudioCardsProbe)> = {
            let rt_r = rt_c.clone();
            let coord_r = coord_c.clone();
            let shared_r = shared_c.clone();
            let bw = badge_weak.clone();
            let lw = list_weak.clone();

            Rc::new(move |probe: &AudioCardsProbe| {
                let (Some(badge), Some(list)) = (bw.upgrade(), lw.upgrade()) else {
                    return;
                };
                let (kind, b_txt) = format_card_count_badge(probe, loc);
                set_badge_state(&badge, kind, &b_txt);
                clear_box_children(&list);

                if !probe.pactl_available {
                    list.append(&build_list_note_row(tr(
                        loc,
                        "未检测到音频控制工具，无法读取声卡配置文件。",
                        "pactl was not found in PATH; card profile controls are unavailable.",
                    )));
                    return;
                }
                if !probe.pipewire_online {
                    list.append(&build_list_note_row(tr(
                        loc,
                        "PipeWire 音频服务当前离线，请启动用户音频服务后刷新。",
                        "PipeWire daemon is currently offline; start PipeWire and refresh.",
                    )));
                    return;
                }
                if probe.cards.is_empty() {
                    list.append(&build_list_note_row(tr(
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
                    list.append(&row);
                }
            })
        };

        let render_for_probe = Rc::clone(&render_probe);
        trigger_probe = Rc::new(move || {
            if rt_c.read_only_mode {
                let _ = advance_generation(&seq_r);
                if let Some(badge) = badge_weak.upgrade() {
                    set_badge_state(&badge, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
                }
                if let Some(list) = list_weak.upgrade() {
                    clear_box_children(&list);
                    list.append(&build_list_note_row(tr(
                        loc,
                        "只读预览模式下不实时扫描音频声卡。",
                        "Audio card profile probing is paused in read-only preview mode.",
                    )));
                }
                return;
            }
            probed_r.set(true);
            let my_seq = advance_generation(&seq_r);
            let seq_check = Rc::clone(&seq_r);
            let render_done = Rc::clone(&render_for_probe);
            coord_c.spawn_scoped(&rt_c, probe_audio_cards_status(), move |probe| {
                if is_current_generation(&seq_check, my_seq) {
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
            let sig = topology_signature(snap);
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
            drop(guard);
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
