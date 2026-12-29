//! Audio gestures, simulated preview and live confirmations. Native device
//! state is published only after a readback. Live OSDs never announce an
//! unconfirmed microphone mute, including on backend or permission failure.

use crate::daemon::{ShellCoordinator, surfaces_lifecycle::schedule_coalesced_ui_flush};
use crate::state::BackendCommand;
use niridesk_design::tr;
use niridesk_ipc::{OsdPayload, UiLocale};
use niridesk_sys::{
    AudioSnapshot,
    audio::{AudioAction, AudioChange, AudioIssue},
};
use std::{cell::RefCell, rc::Rc};

type Main = Rc<RefCell<ShellCoordinator>>;

pub(in crate::daemon) fn request(main: &Main, action: AudioAction) -> Result<(), AudioIssue> {
    if main.borrow().model.ephemeral {
        preview(main, action);
        return Ok(());
    }
    let change = main.borrow().model.audio.prepare_audio(action)?;
    enqueue(main, Ok(change))
}

pub(super) fn enqueue(
    main: &Main,
    prepared: Result<AudioChange, AudioIssue>,
) -> Result<(), AudioIssue> {
    let change = prepared?;
    let guard = main.borrow();
    if guard.model.ephemeral {
        return Err(AudioIssue::Unavailable);
    }
    // The GTK event itself can be queued behind a hotplug. Revalidate
    // against the model now and the live server again on the worker.
    if guard
        .model
        .audio
        .prepare_audio(change.action().clone())
        .as_ref()
        != Ok(&change)
    {
        return Err(AudioIssue::Changed);
    }
    guard
        .backend
        .cmd_tx
        .send(BackendCommand::ApplyAudio(change))
        .map_err(|_| AudioIssue::Unavailable)
}

pub(in crate::daemon) fn error_code(issue: AudioIssue) -> &'static str {
    match issue {
        AudioIssue::NoOutput => "audio_no_output",
        AudioIssue::NoInput => "audio_no_input",
        AudioIssue::ReadOnly => "audio_read_only",
        AudioIssue::Changed => "audio_target_changed",
        _ => "audio_unavailable",
    }
}

fn message(loc: UiLocale, issue: AudioIssue) -> &'static str {
    match issue {
        AudioIssue::NoOutput => tr(loc, "没有默认音频输出", "No default audio output"),
        AudioIssue::NoInput => tr(loc, "没有默认麦克风", "No default microphone"),
        AudioIssue::ReadOnly => tr(loc, "无法调整此音量", "Volume control unavailable"),
        AudioIssue::Changed => tr(loc, "设备或播放应用已改变", "Device or app changed"),
        AudioIssue::Failed => tr(
            loc,
            "音频操作失败，请检查权限",
            "Audio change failed. Check permissions.",
        ),
        AudioIssue::Unavailable => tr(loc, "音频服务不可用", "Audio service unavailable"),
        AudioIssue::Unverified => tr(loc, "无法确认音频改动", "Audio change not confirmed"),
    }
}

pub(super) fn failed(main: &Main, issue: AudioIssue) {
    let guard = main.borrow();
    guard.quick_deck.sync_sliders_only(&guard.model);
    guard.present_osd(&OsdPayload::Custom {
        icon: "dialog-warning-symbolic".into(),
        label: message(guard.model.locale(), issue).into(),
        progress: None,
    });
}

fn feedback(guard: &ShellCoordinator, action: &AudioAction) {
    match action {
        AudioAction::InputMute(_) | AudioAction::ToggleInput => {
            guard.present_osd(&OsdPayload::MicMute {
                muted: guard.model.snapshot.mic_muted,
            });
        }
        AudioAction::StepOutput(_) | AudioAction::OutputMute(_) | AudioAction::ToggleOutput => {
            guard.present_osd(&OsdPayload::Volume {
                percent: guard.model.snapshot.audio_volume_percent,
                muted: guard.model.snapshot.audio_muted,
                device_label: None,
            });
        }
        _ => {}
    }
}

pub(super) fn receive(
    main: &Main,
    snap: AudioSnapshot,
    confirmation: Option<(AudioAction, Result<(), AudioIssue>)>,
) {
    let mut guard = main.borrow_mut();
    if guard.model.ephemeral {
        return;
    }
    if !snap.older_than(&guard.model.audio) {
        let output = snap.active_sink();
        // The stable IPC snapshot has scalar fields. Controls use only
        // the authoritative graph to distinguish unavailable from muted.
        guard.model.snapshot.audio_volume_percent = output.map_or(0, |sink| sink.volume_percent);
        guard.model.snapshot.audio_muted = output.is_some_and(|sink| sink.muted);
        guard.model.snapshot.mic_muted = snap.active_source().is_some_and(|src| src.muted);
        guard.model.audio = snap;
        guard.rail.sync_from_model(&guard.model);
        guard.stage_rail_dirty = true;
        if guard.is_quick_deck_open() {
            guard.quick_deck.sync_from_model(&guard.model);
        } else {
            guard.quick_deck_dirty = true;
        }
        if let Some((action, Ok(()))) = &confirmation {
            feedback(&guard, action);
        }
    }
    drop(guard);
    if let Some((_, Err(issue))) = confirmation {
        failed(main, issue);
    }
    schedule_coalesced_ui_flush(main);
}

/// Preview changes are deliberately local. No native credentials are
/// fabricated for a synthetic graph and no backend command is sent.
pub(super) fn preview(main: &Main, action: AudioAction) {
    use AudioAction::*;
    let mut guard = main.borrow_mut();
    if !guard.model.ephemeral {
        return;
    }
    let model = &mut guard.model;
    let max = if model.audio.overamp_enabled {
        150
    } else {
        100
    };
    match &action {
        StepOutput(delta) => {
            model.snapshot.audio_volume_percent = (i32::from(model.snapshot.audio_volume_percent)
                + i32::from(*delta))
            .clamp(0, i32::from(max)) as u16
        }
        OutputVolume(level) => model.snapshot.audio_volume_percent = (*level).min(max),
        ToggleOutput => model.snapshot.audio_muted = !model.snapshot.audio_muted,
        ToggleInput => model.snapshot.mic_muted = !model.snapshot.mic_muted,
        SelectOutput(name) => {
            if model.audio.sinks.iter().any(|sink| &sink.name == name) {
                model.audio.default_sink = Some(name.clone());
                for sink in &mut model.audio.sinks {
                    sink.is_default = &sink.name == name;
                    if sink.is_default {
                        model.snapshot.audio_volume_percent = sink.volume_percent;
                        model.snapshot.audio_muted = sink.muted;
                    }
                }
            }
        }
        StreamVolume(index, _) | StreamMute(index, _) | MoveStream(index, _) => {
            if let Some(stream) = model
                .audio
                .sink_inputs
                .iter_mut()
                .find(|s| s.index == *index)
            {
                match &action {
                    StreamVolume(_, level) => stream.volume_percent = (*level).min(max),
                    StreamMute(_, muted) => stream.muted = *muted,
                    MoveStream(_, name) => {
                        if let Some(sink) = model.audio.sinks.iter().find(|s| &s.name == name) {
                            stream.sink_index = sink.index;
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => return,
    }
    guard.rail.sync_from_model(&guard.model);
    guard.sync_stage_rail_if_changed();
    guard.quick_deck.sync_sliders_only(&guard.model);
    feedback(&guard, &action);
}
