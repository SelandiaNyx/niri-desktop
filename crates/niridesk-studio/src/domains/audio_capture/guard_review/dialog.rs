//! One shared review for the original two audio cards and the Home
//! remediation. Plain selectable labels isolate device names and file paths.
//! The dialog owns one immutable proposal, never mutable widget values.

use crate::domains::{DomainCoordinator, config_write_error_text, sanitize::sanitize_single_line};
use crate::runtime::StudioRuntime;
use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    EchoCancelOptions, SystemOpsError,
    audio_guard::{AudioReview, AudioSetting, AudioTarget, UsbRule},
};

pub(super) fn message(loc: UiLocale, error: &SystemOpsError) -> &'static str {
    match error {
        SystemOpsError::Validation(code) | SystemOpsError::CommandFailed(code) => {
            match code.as_str() {
                "audio-no-module" => tr(
                    loc,
                    "缺少回声消除或降噪模块，未保存。",
                    "Echo cancellation or noise suppression is unavailable. Nothing was saved.",
                ),
                "audio-no-device" => tr(
                    loc,
                    "未检测到固定高采样率且缓冲不足的 USB 输出。原有设置已保留。",
                    "No fixed high-rate USB output with insufficient headroom was found. Existing settings were kept.",
                ),
                "audio-no-change" => tr(
                    loc,
                    "没有可保存的更改。可以重新读取当前设置。",
                    "No changes to save. You can reload the current settings.",
                ),
                "audio-inventory" | "audio-unavailable" => tr(
                    loc,
                    "无法核实正在运行的音频服务或设备，未更改配置。",
                    "Could not verify the running audio service or devices. No settings changed.",
                ),
                _ => config_write_error_text(loc, error),
            }
        }
        SystemOpsError::PermissionDenied(code) if code == "audio-custom" => tr(
            loc,
            "检测到自定义音频配置，已保留原文件。",
            "A custom audio configuration was found and kept intact.",
        ),
        SystemOpsError::Io(err) if err.kind() == std::io::ErrorKind::AlreadyExists => tr(
            loc,
            "音频设备或配置已变化。请重新读取并核对。",
            "The audio devices or configuration changed. Reload and review them again.",
        ),
        _ => config_write_error_text(loc, error),
    }
}

pub(super) fn saved(loc: UiLocale) -> &'static str {
    tr(
        loc,
        "配置已保存并核对。音频服务下次启动时读取，当前播放不受影响。",
        "Saved and verified. The audio service will read the file next time it starts. Playback continues.",
    )
}

pub(super) fn describe_echo(opts: EchoCancelOptions, loc: UiLocale) -> String {
    [
        (tr(loc, "降噪", "Noise suppression"), opts.noise_suppression),
        (tr(loc, "自动增益", "Automatic gain"), opts.gain_control),
        (
            tr(loc, "高通滤波", "High-pass filter"),
            opts.high_pass_filter,
        ),
        (tr(loc, "人声检测", "Voice detection"), opts.voice_detection),
        (tr(loc, "监听模式", "Monitor mode"), opts.monitor_mode),
    ]
    .into_iter()
    .map(|(name, on)| {
        format!(
            "{name} {}",
            if on {
                tr(loc, "开", "on")
            } else {
                tr(loc, "关", "off")
            }
        )
    })
    .collect::<Vec<_>>()
    .join(" · ")
}

fn describe(state: AudioSetting, rules: Vec<UsbRule>, loc: UiLocale) -> String {
    match state {
        AudioSetting::Absent => tr(loc, "无文件", "No file").into(),
        AudioSetting::Disabled => tr(loc, "已停用，仅保留注释", "Disabled, comment only").into(),
        AudioSetting::Custom => tr(loc, "自定义，只读", "Custom, read-only").into(),
        AudioSetting::Pulse => tr(
            loc,
            "所有 PulseAudio 客户端的缓冲下限约为 10.67 毫秒",
            "A 10.67 ms minimum buffer for all PulseAudio clients",
        )
        .into(),
        AudioSetting::Echo(opts) => describe_echo(opts, loc),
        AudioSetting::Usb(_) => rules
            .into_iter()
            .map(|rule| {
                let kind = if rule.by_card {
                    tr(loc, "声卡", "Card")
                } else {
                    tr(loc, "节点", "Node")
                };
                let UsbRule {
                    name,
                    headroom,
                    period,
                    ..
                } = rule;
                match loc {
                    UiLocale::ZhCn => {
                        format!("{kind} {name}\n余量 {headroom} 帧 · 周期 {period} 帧")
                    }
                    UiLocale::EnUs => format!(
                        "{kind} {name}\nHeadroom {headroom} frames · period {period} frames"
                    ),
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn effect(target: AudioTarget, after: AudioSetting, loc: UiLocale) -> &'static str {
    match target {
        AudioTarget::Pulse if !after.enabled() => tr(
            loc,
            "移除对 PulseAudio 客户端的缓冲下限，应用可再次请求更短的缓冲。",
            "Remove this buffer floor for PulseAudio clients. Apps can request shorter buffers again.",
        ),
        AudioTarget::Echo if !after.enabled() => tr(
            loc,
            "将停用此规则创建的虚拟麦克风和关联输出。使用它们的应用可能需要重新选择设备。",
            "This disables the virtual microphone and associated output from this rule. Apps using them may need a new device selection.",
        ),
        AudioTarget::Usb => tr(
            loc,
            "仅更改下列 USB 输出的 WirePlumber 缓冲规则。",
            "Only the listed USB outputs have their WirePlumber buffer rules changed.",
        ),
        AudioTarget::Pulse => tr(
            loc,
            "影响所有使用 PulseAudio 接口的应用，可能增加延迟。此规则只针对 PulseAudio 接口。",
            "This affects all apps using the PulseAudio interface and can increase latency. The rule targets the PulseAudio interface only.",
        ),
        AudioTarget::Echo => tr(
            loc,
            "更改虚拟麦克风的处理方式。监听模式使用当前输出作回声参考，关闭时创建独立的虚拟输出。",
            "Changes processing for the virtual microphone. Monitor mode uses the current output as a reference. Turning it off creates a separate virtual output.",
        ),
    }
}

fn detail(review: &AudioReview, loc: UiLocale) -> String {
    let file = review.document();
    let mut text = format!(
        "{}\n\n{}\n{}\n\n{}\n{}",
        // Debug escaping distinguishes repeated whitespace, control bytes
        // and invalid UTF-8 without interpreting the path as markup.
        format_args!("{:?}", file.path()),
        tr(loc, "原配置", "Before"),
        describe(file.state(), review.usb_before(), loc),
        tr(loc, "新配置", "After"),
        describe(review.after(), review.usb_after(), loc)
    );
    for sink in review.sinks() {
        let name = sanitize_single_line(&sink.display_name, 96);
        let (rate, old, period) = (
            sink.hardware_rate_hz,
            sink.current_headroom,
            sink.current_period_size,
        );
        let ms = sink.current_headroom_ms();
        let new_ms = f64::from(sink.recommended_headroom) * 1000.0 / f64::from(rate.max(1));
        let next = match loc {
            UiLocale::ZhCn => {
                format!("当前余量 {old} 帧 · 周期 {period} 帧\n余量 {ms:.2} → {new_ms:.2} 毫秒")
            }
            UiLocale::EnUs => format!(
                "Current headroom {old} frames · period {period} frames\nHeadroom {ms:.2} → {new_ms:.2} ms"
            ),
        };
        text.push_str(&format!(
            "\n\n{name} · {rate} Hz\n{}\n{next}",
            sink.node_name
        ));
    }
    text
}

pub(super) fn dialog(
    undo: bool,
    after: AudioSetting,
    target: AudioTarget,
    description: &str,
    loc: UiLocale,
) -> libadwaita::AlertDialog {
    let remove = after == AudioSetting::Absent;
    let title = match (undo, remove) {
        (true, true) => tr(
            loc,
            "撤销首次创建并删除此文件？",
            "Undo creation and remove this file?",
        ),
        (true, false) => tr(loc, "撤销上次音频设置？", "Undo the last audio change?"),
        _ => tr(loc, "保存音频设置？", "Save audio settings?"),
    };
    let body = format!(
        "{}\n{}",
        effect(target, after, loc),
        tr(
            loc,
            "不会重启音频服务。新配置在相关服务下次启动时生效。",
            "Audio services will keep running. Changes take effect when the relevant service next starts."
        )
    );
    let dialog = libadwaita::AlertDialog::builder()
        .heading(title)
        .body(&body)
        .build();
    let summary = gtk4::Label::builder()
        .label(description)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .width_chars(1)
        .xalign(0.0)
        .selectable(true)
        .build();
    summary.add_css_class("nd-user-content");
    let pane = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(120)
        .max_content_height(260)
        .propagate_natural_height(true)
        .child(&summary)
        .build();
    dialog.set_extra_child(Some(&pane));
    dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
    dialog.add_response(
        "save",
        if undo {
            tr(loc, "撤销", "Undo")
        } else {
            tr(loc, "保存", "Save")
        },
    );
    dialog.set_response_appearance(
        "save",
        if undo {
            libadwaita::ResponseAppearance::Destructive
        } else {
            libadwaita::ResponseAppearance::Suggested
        },
    );
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog
}

/// Cancellation completes the caller too, so controls cannot be stranded
/// in a loading state after Escape or closing the dialog.
pub(super) fn present(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    parent: &impl IsA<gtk4::Widget>,
    loc: UiLocale,
    review: AudioReview,
    finish: impl FnOnce(Option<Result<(), SystemOpsError>>) + 'static,
) {
    let Some(root) = parent
        .root()
        .and_then(|r| r.downcast::<gtk4::Window>().ok())
    else {
        return finish(None);
    };
    if runtime.read_only_mode {
        return finish(None);
    }
    let dialog = dialog(
        review.undo(),
        review.after(),
        review.document().target(),
        &detail(&review, loc),
        loc,
    );
    let generation = coord.generation();
    let parent = parent.as_ref().downgrade();
    let coord = coord.clone();
    let runtime = runtime.clone();
    dialog.choose(Some(&root), gtk4::gio::Cancellable::NONE, move |resp| {
        if resp != "save"
            || generation != coord.generation()
            || parent.upgrade().and_then(|w| w.root()).is_none()
        {
            finish(None);
            return;
        }
        coord.spawn_scoped(&runtime, review.apply(), move |result| finish(Some(result)));
    });
}
