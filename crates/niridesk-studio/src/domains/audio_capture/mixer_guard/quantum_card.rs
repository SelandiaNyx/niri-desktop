//! Card 1 (`"audio-input-quantum"`): PipeWire low-latency clock quantum segmented control &
//! universal high-rate (`>= 96 kHz`) USB / Wine anti-crackle guard.
//!
//! ## Lifecycle & Safety Invariants
//! - Signal, snapshot, and async completion closures hold only `glib::WeakRef` and
//!   `WeakSegmentedControl` handles (breaking the `guard_switch` and `quantum_seg` self-cycles).
//! - Positive clock/rate values are resolved via [`resolve_clock_pair`]; backend errors and USB
//!   hardware summaries pass through `sanitize_audio_display_text` before display.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AudioGuardStatus, AudioSnapshot, apply_audio_xrun_guard, probe_audio_xrun_guard_status,
};

use super::super::{AudioDomainShared, append_row_caption, set_switch_pointer};
use super::formatters::{
    format_audio_guard_badge, format_audio_guard_hw_summary, format_quantum_caption,
    format_quantum_choice_label, format_quantum_short_label,
};
use crate::domains::{
    BadgeKind, DomainCoordinator, WeakSegmentedControl, build_list, build_list_row,
    build_section_card, build_segmented, set_badge_state,
};
use crate::runtime::{StudioInitialData, StudioRuntime};

/// Maximum displayed character count (including trailing `'…'`) for audio stream/sink labels.
pub(super) const AUDIO_DISPLAY_MAX_CHARS: usize = 128;

/// Maximum displayed character count (including trailing `'…'`) for backend error toasts.
const AUDIO_ERROR_MAX_CHARS: usize = 160;

/// Maximum displayed character count (including trailing `'…'`) for USB guard hardware summaries.
const AUDIO_HW_SUMMARY_MAX_CHARS: usize = 240;

/// Canonical 17-char Unicode Bidi override/isolate/mark, ZWSP/ZWNJ/ZWJ, WJ, and BOM set.
const fn is_bidi_or_invisible_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Collapse whitespace (`\r`, `\n`, `\t`, Unicode spaces) to single ASCII `' '` *before*
/// dropping C0/C1 control chars and the canonical 17 Bidi/BOM/ZWSP format chars, bounding length
/// to `max_chars` scalar values (ending in `'…'` on truncation).
pub(super) fn sanitize_audio_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len().min(max_chars.saturating_mul(4)));
    let mut out_len = 0_usize;
    let mut pending_space = false;
    let mut truncated = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if ch.is_control() || is_bidi_or_invisible_format(ch) {
            continue;
        }
        let need = usize::from(pending_space) + 1;
        if out_len.saturating_add(need) > max_chars {
            truncated = true;
            break;
        }
        if pending_space {
            out.push(' ');
            out_len += 1;
            pending_space = false;
        }
        out.push(ch);
        out_len += 1;
    }
    if truncated {
        while out_len >= max_chars && out.pop().is_some() {
            out_len -= 1;
        }
        while out.ends_with(' ') {
            out.pop();
        }
        out.push('…');
    }
    out
}

/// Resolve positive `(quantum_frames, sample_rate_hz)` with safe PipeWire defaults.
fn resolve_clock_pair(
    force_quantum: Option<u32>,
    quantum: Option<u32>,
    rate: Option<u32>,
) -> (u32, u32) {
    let q = force_quantum.or(quantum).filter(|&v| v > 0).unwrap_or(1024);
    let r = rate.filter(|&v| v > 0).unwrap_or(48_000);
    (q, r)
}

fn format_error_or_unknown(raw: &str, loc: UiLocale) -> String {
    let safe = sanitize_audio_display_text(raw, AUDIO_ERROR_MAX_CHARS);
    if safe.is_empty() {
        tr(loc, "未知错误", "unknown error").to_string()
    } else {
        safe
    }
}

pub(in super::super) fn build_quantum_guard_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (in_card, in_actions, in_body) = build_section_card(
        tr(
            loc,
            "PipeWire 采样缓冲帧与防爆音护盾",
            "PipeWire Clock Quantum & Anti-Crackle Guard",
        ),
        Some(tr(
            loc,
            "按游戏或影音场景切换采样缓冲帧，并自动保护高采样率 USB 声卡与 Wine 游戏防断流爆音。",
            "Set PipeWire low-latency clock buffer frames (including safe 512 gaming preset) and guard >= 96 kHz USB DACs and Wine games.",
        )),
    );

    let (init_q, init_rate) = resolve_clock_pair(
        initial.audio_snapshot.clock.force_quantum,
        initial.audio_snapshot.clock.quantum,
        initial.audio_snapshot.clock.rate,
    );
    let clock_badge = gtk4::Label::new(Some(&format!("{init_q} · {init_rate}Hz")));
    clock_badge.add_css_class("nd-badge");
    clock_badge.add_css_class("nd-tabular");
    in_actions.append(&clock_badge);

    // Row grammar: one `.nd-list` with two rows — quantum segmented + anti-crackle guard switch.
    let tune_list = build_list();

    let quantum_row = build_list_row(
        None,
        tr(loc, "PipeWire 采样缓冲帧", "Clock Quantum"),
        Some(&format_quantum_caption(init_q, init_rate, loc)),
        false,
    );
    let quantum_caption = quantum_row
        .subtitle
        .clone()
        .unwrap_or_else(|| gtk4::Label::new(None));

    let quantum_choices: [Option<u32>; 4] = [None, Some(256), Some(512), Some(1024)];
    let quantum_tips: Vec<String> = quantum_choices
        .iter()
        .map(|q| format_quantum_choice_label(*q, init_rate, loc))
        .collect();
    let quantum_opts: Vec<(Option<u32>, &str, Option<&str>)> = quantum_choices
        .iter()
        .zip(quantum_tips.iter())
        .map(|(q, tip)| (*q, format_quantum_short_label(*q, loc), Some(tip.as_str())))
        .collect();

    // The applied value is tracked separately so a rejected / read-only click can snap the
    // segmented control back to the real PipeWire state without re-firing `on_select`.
    let applied_q: Rc<Cell<Option<u32>>> =
        Rc::new(Cell::new(initial.audio_snapshot.clock.force_quantum));
    let seg_slot: Rc<RefCell<Option<WeakSegmentedControl<Option<u32>>>>> =
        Rc::new(RefCell::new(None));
    let quantum_seg = {
        let rt = runtime.clone();
        let c_badge_w = clock_badge.downgrade();
        let cap_lbl_w = quantum_caption.downgrade();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let applied = Rc::clone(&applied_q);
        let slot = Rc::clone(&seg_slot);
        build_segmented(
            &quantum_opts,
            initial.audio_snapshot.clock.force_quantum,
            move |target_q| {
                if rt.read_only_mode {
                    coord_c.toast(tr(
                        loc,
                        "只读预览模式：无法更改缓冲帧。",
                        "Read-only preview mode.",
                    ));
                    if let Ok(guard) = slot.try_borrow()
                        && let Some(seg) = guard.as_ref()
                    {
                        seg.set_active(applied.get());
                    }
                    return;
                }
                let audio_c = rt.audio.clone();
                let c_badge_done_w = c_badge_w.clone();
                let cap_done_w = cap_lbl_w.clone();
                let coord_done = coord_c.clone();
                let sh = shared_c.clone();
                let applied_done = Rc::clone(&applied);
                let slot_done = Rc::clone(&slot);
                coord_c.spawn_scoped(
                    &rt,
                    async move {
                        let set_res = audio_c
                            .set_pipewire_force_quantum(target_q)
                            .await
                            .map_err(|e| e.to_string());
                        let snap = audio_c.refresh_snapshot().await.ok();
                        (set_res, snap)
                    },
                    move |(set_res, snap_opt)| {
                        if let Err(err) = set_res {
                            let msg = format_error_or_unknown(&err, loc);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("切换 PipeWire 缓冲帧失败：{msg}"),
                                UiLocale::EnUs => format!("Failed setting PipeWire quantum: {msg}"),
                            });
                        }
                        if let Some(ref s) = snap_opt {
                            let (q, r) = resolve_clock_pair(
                                s.clock.force_quantum,
                                s.clock.quantum,
                                s.clock.rate,
                            );
                            if let Some(cb) = c_badge_done_w.upgrade() {
                                cb.set_text(&format!("{q} · {r}Hz"));
                            }
                            if let Some(cap) = cap_done_w.upgrade() {
                                cap.set_text(&format_quantum_caption(q, r, loc));
                            }
                            applied_done.set(s.clock.force_quantum);
                            sh.apply_snapshot(s);
                        }
                        if let Ok(guard) = slot_done.try_borrow()
                            && let Some(seg) = guard.as_ref()
                        {
                            seg.set_active(applied_done.get());
                        }
                    },
                );
            },
        )
    };
    quantum_seg.container.add_css_class("nd-tabular");
    quantum_row.trailing.append(&quantum_seg.container);
    if let Ok(mut guard) = seg_slot.try_borrow_mut() {
        *guard = Some(quantum_seg.downgrade());
    }
    {
        let slot_clear = Rc::clone(&seg_slot);
        quantum_seg.container.connect_destroy(move |_| {
            if let Ok(mut guard) = slot_clear.try_borrow_mut() {
                guard.take();
            }
        });
    }
    tune_list.append(&quantum_row.root);

    // Keep clock badge, caption & quantum segmented synced with incoming AudioSnapshot updates
    {
        let cb_w = clock_badge.downgrade();
        let cap_lbl_w = quantum_caption.downgrade();
        let seg_w = quantum_seg.downgrade();
        let applied = Rc::clone(&applied_q);
        shared.on_snapshot(Rc::new(move |snap: &AudioSnapshot| {
            let (q, r) = resolve_clock_pair(
                snap.clock.force_quantum,
                snap.clock.quantum,
                snap.clock.rate,
            );
            if let Some(cb) = cb_w.upgrade() {
                cb.set_text(&format!("{q} · {r}Hz"));
            }
            if let Some(cap_lbl) = cap_lbl_w.upgrade() {
                cap_lbl.set_text(&format_quantum_caption(q, r, loc));
            }
            applied.set(snap.clock.force_quantum);
            seg_w.set_active(snap.clock.force_quantum);
            for opt in quantum_choices {
                seg_w.set_option_tooltip(opt, Some(&format_quantum_choice_label(opt, r, loc)));
            }
        }));
    }

    // Universal High-Rate USB & Gaming Anti-Crackle Guard (Rule 1 + Rule 2)
    let guard_row = build_list_row(
        None,
        tr(
            loc,
            "高采样率 USB 与游戏防爆音保护",
            "High-Rate USB & Gaming Anti-Crackle Guard",
        ),
        Some(tr(
            loc,
            "自动按 USB 硬件采样率等比扩展 ALSA 缓冲余量，并为 Wine 游戏设置 10.7ms 安全底线。",
            "Proportionally scales ALSA headroom for >= 96 kHz USB sinks (~10.7 ms) and sets a 512/48000 floor for Wine/games.",
        )),
        false,
    );

    let guard_badge = gtk4::Label::new(Some(tr(loc, "检测中", "Probing")));
    guard_badge.add_css_class("nd-badge");
    guard_badge.add_css_class("nd-tabular");

    let guard_hw_lbl = gtk4::Label::new(None);
    guard_hw_lbl.add_css_class("nd-tabular");
    guard_hw_lbl.add_css_class("nd-user-content");
    guard_hw_lbl.set_visible(false);
    append_row_caption(&guard_row, &guard_hw_lbl);

    let guard_switch = gtk4::Switch::new();
    guard_switch.set_valign(gtk4::Align::Center);
    guard_switch.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "高采样率 USB 与游戏防爆音保护开关",
        "High-rate USB and gaming anti-crackle guard switch",
    ))]);
    set_switch_pointer(&guard_switch);
    if runtime.read_only_mode {
        guard_switch.set_sensitive(false);
        guard_switch.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }

    guard_row.trailing.append(&guard_badge);
    guard_row.trailing.append(&guard_switch);
    tune_list.append(&guard_row.root);
    in_body.append(&tune_list);

    let guard_suppress = Rc::new(Cell::new(false));
    let render_guard_status = {
        let badge_w = guard_badge.downgrade();
        let hw_w = guard_hw_lbl.downgrade();
        let sw_w = guard_switch.downgrade();
        let sup = Rc::clone(&guard_suppress);
        Rc::new(move |st: &AudioGuardStatus| {
            if let Some(sw) = sw_w.upgrade() {
                sup.set(true);
                sw.set_active(st.is_enabled());
                sup.set(false);
            }
            if let Some(badge) = badge_w.upgrade() {
                let (kind, badge_txt) = format_audio_guard_badge(st, loc);
                set_badge_state(&badge, kind, badge_txt);
            }
            if let Some(hw) = hw_w.upgrade() {
                if let Some(raw_summary) = format_audio_guard_hw_summary(st, loc) {
                    let safe_summary =
                        sanitize_audio_display_text(&raw_summary, AUDIO_HW_SUMMARY_MAX_CHARS);
                    if !safe_summary.is_empty() {
                        hw.set_text(&safe_summary);
                        hw.set_tooltip_text(Some(&safe_summary));
                        hw.set_visible(true);
                    } else {
                        hw.set_visible(false);
                    }
                } else {
                    hw.set_visible(false);
                }
            }
        })
    };

    if !runtime.read_only_mode {
        let rt_init = runtime.clone();
        let render_init = Rc::clone(&render_guard_status);
        coord.spawn_scoped(&rt_init, probe_audio_xrun_guard_status(), move |st| {
            render_init(&st);
        });
    } else {
        set_badge_state(&guard_badge, BadgeKind::Neutral, tr(loc, "预览模式", "Preview"));
    }

    {
        let rt = runtime.clone();
        let coord_c = coord.clone();
        let shared_c = shared.clone();
        let sup = Rc::clone(&guard_suppress);
        let render_fn = Rc::clone(&render_guard_status);
        guard_switch.connect_state_set(move |sw, active| {
            if sup.get() || rt.read_only_mode {
                return glib::Propagation::Proceed;
            }
            sw.set_sensitive(false);
            let sw_done_w = sw.downgrade();
            let render_done = Rc::clone(&render_fn);
            let coord_done = coord_c.clone();
            let audio_c = rt.audio.clone();
            let sh = shared_c.clone();
            coord_c.spawn_scoped(
                &rt,
                async move {
                    let res = apply_audio_xrun_guard(active)
                        .await
                        .map_err(|e| e.to_string());
                    let st = probe_audio_xrun_guard_status().await;
                    let snap = audio_c.refresh_snapshot().await.ok();
                    (res, st, snap)
                },
                move |(res, st, snap_opt)| {
                    if let Some(sw_done) = sw_done_w.upgrade() {
                        sw_done.set_sensitive(true);
                    }
                    render_done(&st);
                    if let Some(ref s) = snap_opt {
                        sh.apply_snapshot(s);
                    }
                    match res {
                        Ok(outcome) => {
                            let msg = if outcome.enabled {
                                tr(
                                    loc,
                                    "已开启防爆音保护并重载 PipeWire 音频服务。",
                                    "Enabled anti-crackle guard and reloaded PipeWire audio services.",
                                )
                            } else {
                                tr(
                                    loc,
                                    "已关闭防爆音保护并恢复默认音频配置。",
                                    "Disabled anti-crackle guard and restored default audio configuration.",
                                )
                            };
                            coord_done.toast(msg);
                        }
                        Err(err) => {
                            let msg = format_error_or_unknown(&err, loc);
                            coord_done.toast(&match loc {
                                UiLocale::ZhCn => format!("更新音频防爆音保护失败：{msg}"),
                                UiLocale::EnUs => format!("Failed updating audio guard: {msg}"),
                            });
                        }
                    }
                },
            );
            glib::Propagation::Proceed
        });
    }

    in_card
}
