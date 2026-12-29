//! Domain 4 Card 3 (`"audio-echo-cancel"`): PipeWire built-in WebRTC echo cancellation /
//! noise suppression drop-in manager and read-only `EasyEffects` compatibility detection.
//!
//! - **Owns**: `format_echo_cancel_badge`, `format_easyeffects_badge`, `sanitize_canonical_text`,
//!   and `build_echo_cancel_card`.
//! - **Does NOT own**: Device routing (`routing_card`) or card profile/codec switching
//!   (`card_profiles`).
//! - **Safety & lifecycle**: Every signal/async closure captures `glib::WeakRef` handles so no
//!   strong widget reference cycle retains the card; displayed paths and error toasts pass through
//!   [`sanitize_canonical_text`] (delegating to [`crate::domains::sanitize::sanitize_single_line`])
//!   while the raw path is kept exclusively for clipboard copy.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    EasyEffectsStatus, EchoCancelOptions, EchoCancelStatus,
    audio_guard::{AudioDocument, AudioSetting, AudioTarget},
    probe_echo_cancel_status,
};

use super::super::{
    AudioDomainShared, build_icon_pill,
    guard_review::{Controls, Extras},
};
use crate::domains::{
    BadgeKind, DomainCoordinator, build_disclosure, build_list, build_list_row, build_section_card,
    make_pill_button, sanitize::sanitize_single_line, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

const PATH_DISPLAY_MAX_CHARS: usize = 512;

/// Sanitize untrusted display text via the shared canonical single-line sanitizer
/// (collapses all Unicode whitespace incl. VT/FF/NEL before `is_control()`, strips C0/C1/DEL and
/// the 17 invisible/Bidi/BOM/ZWSP chars, and caps length on scalar boundaries with `'…'`).
pub(super) fn sanitize_canonical_text(raw: &str, max_chars: usize) -> String {
    sanitize_single_line(raw, max_chars)
}

pub(in crate::domains::audio_capture) fn format_echo_cancel_badge(
    st: &EchoCancelStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if !st.is_supported() {
        (BadgeKind::Warn, tr(loc, "模块缺失", "Module Missing"))
    } else if st.runtime_node_active {
        (
            BadgeKind::Ok,
            tr(loc, "检测到虚拟麦克风", "Source detected"),
        )
    } else if st.conf_installed {
        (
            BadgeKind::Accent,
            tr(
                loc,
                "已配置，未检测到麦克风",
                "Configured, source not detected",
            ),
        )
    } else {
        (
            BadgeKind::Neutral,
            tr(loc, "未检测到虚拟麦克风", "Source not detected"),
        )
    }
}

pub(in crate::domains::audio_capture) fn format_easyeffects_badge(
    ee: &EasyEffectsStatus,
    loc: UiLocale,
) -> (BadgeKind, &'static str) {
    if ee.running {
        (
            BadgeKind::Ok,
            tr(loc, "EasyEffects 运行中", "EasyEffects Running"),
        )
    } else if ee.installed {
        (
            BadgeKind::Neutral,
            tr(loc, "EasyEffects 已安装", "EasyEffects Installed"),
        )
    } else {
        (
            BadgeKind::Neutral,
            tr(loc, "未安装 EasyEffects", "EasyEffects Not Installed"),
        )
    }
}

pub(in crate::domains::audio_capture) fn build_echo_cancel_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    _shared: &AudioDomainShared,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "PipeWire 原生降噪与回声消除",
            "PipeWire Built-in Echo Cancellation & Noise Suppression",
        ),
        Some(tr(
            loc,
            "设置虚拟麦克风的降噪与回声消除。保存前可预览，PipeWire 下次启动时生效。",
            "Review virtual microphone settings before saving. PipeWire will read them when it next starts.",
        )),
    );

    let controls = Controls::new(AudioTarget::Echo, loc);
    controls.append(&actions);

    // WebRTC DSP tuning toggles (progressive disclosure: collapsed by default)
    let opts_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    let apply_btn = make_pill_button(tr(loc, "预览并保存", "Review and save"), false);
    if runtime.read_only_mode {
        apply_btn.set_sensitive(false);
    }

    let make_opt_check = |label_zh: &'static str, label_en: &'static str, init: bool| {
        let chk = gtk4::CheckButton::with_label(tr(loc, label_zh, label_en));
        chk.set_active(init);
        set_pointer(&chk);
        chk
    };
    let chk_ns = make_opt_check(
        "背景噪声抑制 (消除风扇与键盘底噪)",
        "Background Noise Suppression",
        true,
    );
    let chk_monitor = make_opt_check(
        "监听主输出防回声 (不额外增加虚拟扬声器)",
        "Monitor Default Output (Avoid Duplicate Sink)",
        true,
    );
    let chk_agc = make_opt_check("自动麦克风增益均衡", "Automatic Gain Control", true);
    let chk_hpf = make_opt_check("高通滤波", "High-pass filter", true);
    let chk_vad = make_opt_check("人声活动检测", "Voice detection", true);

    let checks_grid = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .homogeneous(false)
        .min_children_per_line(1)
        .max_children_per_line(2)
        .column_spacing(14)
        .row_spacing(6)
        .hexpand(true)
        .build();
    for chk in [&chk_ns, &chk_monitor, &chk_agc, &chk_hpf, &chk_vad] {
        let fbc = gtk4::FlowBoxChild::new();
        fbc.set_focusable(false);
        fbc.set_child(Some(chk));
        checks_grid.insert(&fbc, -1);
    }
    opts_box.append(&checks_grid);

    let conf_path_text = Rc::new(RefCell::new(String::new()));
    let conf_path_lbl = gtk4::Label::new(None);
    conf_path_lbl.add_css_class("nd-caption");
    conf_path_lbl.add_css_class("nd-tabular");
    conf_path_lbl.add_css_class("nd-user-content");
    conf_path_lbl.set_halign(gtk4::Align::Fill);
    conf_path_lbl.set_hexpand(true);
    conf_path_lbl.set_xalign(0.0);
    conf_path_lbl.set_single_line_mode(true);
    conf_path_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
    conf_path_lbl.set_width_chars(1);

    let copy_path_btn = build_icon_pill(
        "edit-copy-symbolic",
        "edit-copy-symbolic",
        tr(loc, "复制配置文件路径", "Copy drop-in path"),
    );
    copy_path_btn.set_sensitive(false);
    {
        let path_ref = Rc::clone(&conf_path_text);
        let coord_c = coord.clone();
        copy_path_btn.connect_clicked(move |_| {
            if let Some(display) = gdk4::Display::default() {
                display.clipboard().set_text(&path_ref.borrow());
            }
            coord_c.toast(tr(loc, "已复制配置文件路径。", "Copied drop-in path."));
        });
    }

    let path_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    path_row.append(&conf_path_lbl);
    path_row.append(&copy_path_btn);
    path_row.append(&apply_btn);
    opts_box.append(&path_row);

    let opts_disclosure = build_disclosure(
        tr(loc, "WebRTC 声学处理参数", "WebRTC Processing Options"),
        None,
        false,
        &opts_box,
    );
    body.append(&opts_disclosure);

    // EasyEffects read-only compatibility row (single calm list row, no nested subcard)
    let ee_list = build_list();
    let ee_row = build_list_row(
        Some("audio-x-generic-symbolic"),
        tr(
            loc,
            "EasyEffects 兼容检测（只读）",
            "EasyEffects Detection (Read-Only)",
        ),
        Some(tr(
            loc,
            "检测系统中是否安装了第三方 EasyEffects，避免双重降噪导致人声失真。",
            "Detects whether third-party EasyEffects is installed or running to avoid double noise suppression.",
        )),
        false,
    );
    let ee_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Probing...")));
    ee_badge.add_css_class("nd-badge");
    ee_row.trailing.append(&ee_badge);
    ee_list.append(&ee_row.root);
    body.append(&ee_list);
    // The runtime badge is independent of the saved settings. Saving a
    // file does not mean the virtual source is already in use.
    let live_badge = gtk4::Label::new(Some(tr(loc, "检测中", "Checking")));
    live_badge.add_css_class("nd-badge");
    path_row.prepend(&live_badge);
    if runtime.read_only_mode {
        set_badge_state(&live_badge, BadgeKind::Neutral, tr(loc, "预览", "Preview"));
        set_badge_state(&ee_badge, BadgeKind::Neutral, tr(loc, "预览", "Preview"));
    }
    let fields = Fields::new([&chk_ns, &chk_agc, &chk_hpf, &chk_vad, &chk_monitor]);
    let options = Echo {
        fields,
        grid: checks_grid.downgrade(),
        path_label: conf_path_lbl.downgrade(),
        path_text: conf_path_text,
        copy: copy_path_btn.downgrade(),
        ee_badge: ee_badge.downgrade(),
        live_badge: live_badge.downgrade(),
        coord: coord.clone(),
        runtime: runtime.clone(),
        generation: Rc::new(Cell::new(0)),
        loc,
    };
    controls.bind(
        runtime,
        coord,
        loc,
        AudioTarget::Echo,
        options,
        Some(&apply_btn),
    );
    card
}

/// Each persisted bit has one corresponding check button. Combining the
/// last two filters with OR silently overwrote half of all saved presets.
struct Fields([glib::WeakRef<gtk4::CheckButton>; 5]);
impl Fields {
    fn new(buttons: [&gtk4::CheckButton; 5]) -> Self {
        Self(buttons.map(ObjectExt::downgrade))
    }
    fn set(&self, opts: EchoCancelOptions) {
        for (button, active) in self.0.iter().zip([
            opts.noise_suppression,
            opts.gain_control,
            opts.high_pass_filter,
            opts.voice_detection,
            opts.monitor_mode,
        ]) {
            if let Some(button) = button.upgrade() {
                button.set_active(active);
            }
        }
    }
    fn read(&self) -> Option<EchoCancelOptions> {
        let [noise, gain, high, voice, monitor] = &self.0;
        Some(EchoCancelOptions {
            noise_suppression: noise.upgrade()?.is_active(),
            gain_control: gain.upgrade()?.is_active(),
            high_pass_filter: high.upgrade()?.is_active(),
            voice_detection: voice.upgrade()?.is_active(),
            monitor_mode: monitor.upgrade()?.is_active(),
        })
    }
}

#[cfg(test)]
#[test]
fn ui_does_not_merge_high_pass_and_voice_detection() {
    crate::run_on_adw_test_thread(|| {
        let buttons: [gtk4::CheckButton; 5] = std::array::from_fn(|_| gtk4::CheckButton::new());
        let fields = Fields::new(buttons.each_ref());
        for bits in 0u8..32 {
            let opts = EchoCancelOptions {
                noise_suppression: bits & 1 != 0,
                gain_control: bits & 2 != 0,
                high_pass_filter: bits & 4 != 0,
                voice_detection: bits & 8 != 0,
                monitor_mode: bits & 16 != 0,
            };
            fields.set(opts);
            assert_eq!(fields.read(), Some(opts));
            buttons[2].set_active(!opts.high_pass_filter);
            assert_eq!(
                fields.read(),
                Some(EchoCancelOptions {
                    high_pass_filter: !opts.high_pass_filter,
                    ..opts
                })
            );
        }
        drop(buttons);
        assert!(fields.read().is_none());
        eprintln!("AUDIO_ECHO_GTK_COMPLETED");
    });
}

struct Echo {
    fields: Fields,
    grid: glib::WeakRef<gtk4::FlowBox>,
    path_label: glib::WeakRef<gtk4::Label>,
    path_text: Rc<RefCell<String>>,
    copy: glib::WeakRef<gtk4::Button>,
    ee_badge: glib::WeakRef<gtk4::Label>,
    live_badge: glib::WeakRef<gtk4::Label>,
    coord: DomainCoordinator,
    runtime: StudioRuntime,
    generation: Rc<Cell<u64>>,
    loc: UiLocale,
}

impl Extras for Echo {
    fn options(&self) -> Option<EchoCancelOptions> {
        self.fields.read()
    }
    fn sensitive(&self, editable: bool) {
        if let Some(grid) = self.grid.upgrade() {
            grid.set_sensitive(editable);
        }
    }
    fn load(&self, file: Option<&AudioDocument>) {
        // Unknown settings must never be shown as the built-in defaults.
        if let Some(grid) = self.grid.upgrade() {
            grid.set_visible(file.is_some_and(AudioDocument::editable));
        }
        let raw = file.and_then(|f| f.path().to_str()).unwrap_or_default();
        self.path_text.replace(raw.to_owned());
        if let Some(copy) = self.copy.upgrade() {
            copy.set_sensitive(!raw.is_empty());
        }
        if let Some(label) = self.path_label.upgrade() {
            let text = sanitize_canonical_text(raw, PATH_DISPLAY_MAX_CHARS);
            label.set_text(&text);
            label.set_tooltip_text(Some(&text));
        }
        if let Some(file) = file {
            let options = match file.state() {
                AudioSetting::Echo(opts) => opts,
                AudioSetting::Custom => return,
                _ => EchoCancelOptions::default(),
            };
            self.fields.set(options);
        }
    }
    fn inspect(&self, _manual: bool) {
        let ticket = self.generation.get().wrapping_add(1);
        self.generation.set(ticket);
        let generation = Rc::clone(&self.generation);
        let (live, ee, loc) = (self.live_badge.clone(), self.ee_badge.clone(), self.loc);
        self.coord
            .spawn_scoped(&self.runtime, probe_echo_cancel_status(), move |status| {
                if generation.get() != ticket {
                    return;
                }
                if let Some(label) = live.upgrade() {
                    let (kind, text) = format_echo_cancel_badge(&status, loc);
                    set_badge_state(&label, kind, text);
                }
                if let Some(label) = ee.upgrade() {
                    let (kind, text) = format_easyeffects_badge(&status.easyeffects, loc);
                    set_badge_state(&label, kind, text);
                }
            });
    }
}
