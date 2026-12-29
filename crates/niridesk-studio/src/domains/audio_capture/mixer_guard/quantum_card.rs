//! Existing audio-input-quantum card. Live clock, USB headroom and Pulse
//! buffer floor have separate actions, error states and undo receipts.
//! The device scan runs only after a user request, never on mixer updates.

use std::cell::Cell;
use std::rc::Rc;

use super::super::{
    append_row_caption,
    guard_review::{Controls, Extras},
};
use super::formatters::{format_audio_guard_badge, format_audio_guard_hw_summary};
use crate::domains::{DomainCoordinator, build_list, build_list_row, build_section_card};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{audio_guard::AudioTarget, probe_audio_xrun_guard_status};

pub(super) const AUDIO_DISPLAY_MAX_CHARS: usize = 128;
const AUDIO_HW_SUMMARY_MAX_CHARS: usize = 240;
pub(super) use crate::domains::sanitize::sanitize_single_line as sanitize_audio_display_text;

pub(in super::super) fn build_quantum_guard_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (in_card, in_actions, in_body) = build_section_card(
        tr(
            loc,
            "PipeWire 缓冲与防爆音",
            "PipeWire buffer and crackle prevention",
        ),
        Some(tr(
            loc,
            "本次缓冲调整会立即影响所有应用。下方两项保护在相关服务下次启动时生效。",
            "Changing the session buffer affects all apps immediately. Saved rules apply when the relevant service next starts.",
        )),
    );
    let tune_list = build_list();
    super::clock_view::attach(runtime, coord, loc, &in_actions, &tune_list);

    // A Pulse rule is global to PulseAudio clients, while ALSA headroom
    // selects only verified USB nodes. Each is reviewed and undone alone.
    for (target, title, subtitle) in [
        (
            AudioTarget::Usb,
            tr(loc, "高采样率 USB 输出", "High-rate USB outputs"),
            tr(
                loc,
                "仅对固定高采样率且缓冲余量不足的输出添加保护。可先刷新查看设备。",
                "Add headroom only to fixed high-rate outputs that need it. Refresh to check devices.",
            ),
        ),
        (
            AudioTarget::Pulse,
            tr(loc, "PulseAudio 缓冲下限", "PulseAudio buffer floor"),
            tr(
                loc,
                "所有使用 PulseAudio 接口的应用至少缓冲约 10.67 毫秒，可能增加延迟。",
                "Set a 10.67 ms minimum buffer for all PulseAudio clients. This can increase latency.",
            ),
        ),
    ] {
        let row = build_list_row(None, title, Some(subtitle), false);
        let controls = Controls::new(target, loc);
        controls.append(&row.trailing);
        if target == AudioTarget::Usb {
            let caption = gtk4::Label::new(None);
            caption.add_css_class("nd-user-content");
            caption.set_visible(false);
            append_row_caption(&row, &caption);
            let extra = UsbDetails {
                label: caption.downgrade(),
                runtime: runtime.clone(),
                coord: coord.clone(),
                loc,
                generation: Rc::new(Cell::new(0)),
            };
            controls.bind(runtime, coord, loc, target, extra, None);
        } else {
            controls.bind(runtime, coord, loc, target, (), None);
        }
        tune_list.append(&row.root);
    }
    in_body.append(&tune_list);
    in_card
}

struct UsbDetails {
    label: glib::WeakRef<gtk4::Label>,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
    generation: Rc<Cell<u64>>,
}

impl Extras for UsbDetails {
    fn inspect(&self, manual: bool) {
        let ticket = self.generation.get().wrapping_add(1);
        self.generation.set(ticket);
        let Some(label) = self.label.upgrade() else {
            return;
        };
        label.set_visible(manual);
        if !manual {
            return;
        }
        let loc = self.loc;
        label.set_text(tr(loc, "正在检查设备…", "Checking devices…"));
        let weak = self.label.clone();
        let generation = Rc::clone(&self.generation);
        self.coord.spawn_scoped(
            &self.runtime,
            probe_audio_xrun_guard_status(),
            move |status| {
                if ticket != generation.get() {
                    return;
                }
                let Some(label) = weak.upgrade() else {
                    return;
                };
                let text = match format_audio_guard_hw_summary(&status, loc) {
                    Some(raw) => {
                        let (_, title) = format_audio_guard_badge(&status, loc);
                        format!(
                            "{title} · {}",
                            sanitize_audio_display_text(&raw, AUDIO_HW_SUMMARY_MAX_CHARS)
                        )
                    }
                    None => tr(
                        loc,
                        "未发现可核实的固定高采样率输出。",
                        "No verified fixed high-rate output was found.",
                    )
                    .to_owned(),
                };
                label.set_text(&text);
                label.set_tooltip_text(Some(&text));
            },
        );
    }
}
