//! A single live Pulse session owns preflight, one targeted command and
//! readback. Changing the default asks the session manager to apply its own
//! follow-default policy. It never dispatches one move per app.

use super::{AudioAction, AudioChange, AudioIssue, AudioSnapshot, Target};
use crate::audio::pulse_ffi::PaCVolume;

#[derive(Clone, Debug)]
pub struct AudioOutcome {
    pub snapshot: AudioSnapshot,
    pub result: Result<(), AudioIssue>,
}

#[derive(Clone, Copy)]
pub(in crate::audio) enum Write<'a> {
    Output(&'a str),
    Input(&'a str),
    OutputVolume(&'a str, PaCVolume),
    InputVolume(&'a str, PaCVolume),
    OutputMute(&'a str, bool),
    InputMute(&'a str, bool),
    StreamVolume(u32, PaCVolume),
    StreamMute(u32, bool),
    Move(u32, &'a str),
}

pub(in crate::audio) trait Backend {
    fn read(&self) -> Result<AudioSnapshot, AudioIssue>;
    fn write(&self, write: Write<'_>) -> Result<(), AudioIssue>;
    fn settle(&self);
}

struct Plan<'a> {
    write: Write<'a>,
    expected: AudioAction,
}

fn plan<'a>(change: &'a AudioChange, now: &AudioSnapshot) -> Result<Plan<'a>, AudioIssue> {
    use AudioAction::*;
    let limit = if now.overamp_enabled { 150 } else { 100 };
    if now.prepare_audio(change.action.clone()).as_ref() != Ok(change) {
        return Err(AudioIssue::Changed);
    }
    let (write, expected) = match (&change.target, &change.action) {
        (Target::Select(..), SelectOutput(name)) => (Write::Output(name), change.action.clone()),
        (Target::Select(..), SelectInput(name)) => (Write::Input(name), change.action.clone()),
        (Target::Output(index, name), action) => {
            let output = now.active_sink().ok_or(AudioIssue::NoOutput)?;
            match action {
                OutputVolume(_) | StepOutput(_) => {
                    let requested = match action {
                        OutputVolume(pct) => *pct,
                        StepOutput(delta) => (i32::from(output.volume_percent) + i32::from(*delta))
                            .clamp(0, i32::from(limit))
                            as u16,
                        _ => return Err(AudioIssue::Changed),
                    };
                    let (vol, pct) = now
                        .routes
                        .outputs
                        .get(index)
                        .ok_or(AudioIssue::ReadOnly)?
                        .scaled(requested, limit)?;
                    (Write::OutputVolume(name, vol), OutputVolume(pct))
                }
                OutputMute(want) => (Write::OutputMute(name, *want), OutputMute(*want)),
                _ => return Err(AudioIssue::Changed),
            }
        }
        (Target::Input(index, name), action) => match action {
            InputVolume(requested) => {
                let (vol, pct) = now
                    .routes
                    .inputs
                    .get(index)
                    .ok_or(AudioIssue::ReadOnly)?
                    .scaled(*requested, 120)?;
                (Write::InputVolume(name, vol), InputVolume(pct))
            }
            InputMute(want) => (Write::InputMute(name, *want), InputMute(*want)),
            _ => return Err(AudioIssue::Changed),
        },
        (Target::Playback { .. }, StreamVolume(index, level)) => {
            let (vol, pct) = now
                .routes
                .streams
                .get(index)
                .ok_or(AudioIssue::ReadOnly)?
                .levels
                .scaled(*level, limit)?;
            (Write::StreamVolume(*index, vol), StreamVolume(*index, pct))
        }
        (Target::Playback { .. }, StreamMute(index, want)) => {
            (Write::StreamMute(*index, *want), change.action.clone())
        }
        (Target::Playback { .. }, MoveStream(index, name)) => {
            (Write::Move(*index, name), change.action.clone())
        }
        _ => return Err(AudioIssue::Changed),
    };
    Ok(Plan { write, expected })
}

impl Plan<'_> {
    /// Pulse reports an integer per channel. Equal rounded averages can
    /// conceal a muted channel, swapped balance or a peak above the limit.
    /// Treat any quantization we cannot verify as an observed, unconfirmed
    /// change. Never chase a mixer by replaying a write.
    fn channels_match(&self, after: &AudioSnapshot) -> bool {
        let (returned, sent) = match self.write {
            Write::InputVolume(_, volume) => (
                after
                    .active_source()
                    .and_then(|s| after.routes.inputs.get(&s.index)),
                volume,
            ),
            Write::OutputVolume(_, volume) => (
                after
                    .active_sink()
                    .and_then(|s| after.routes.outputs.get(&s.index)),
                volume,
            ),
            Write::StreamVolume(index, volume) => (
                after
                    .routes
                    .streams
                    .get(&index)
                    .map(|stream| &stream.levels),
                volume,
            ),
            _ => return true,
        };
        returned.is_some_and(|channels| channels == &super::Levels::from(&sent))
    }
}

/// Only the aspect the operation intended to change can differ when
/// confirming identity. A move allows its source to become the destination.
fn reached(change: &AudioChange, expected: &AudioAction, after: &AudioSnapshot) -> bool {
    use AudioAction::*;
    let Ok(mut rebound) = after.prepare_audio(change.action.clone()) else {
        return false;
    };
    match (&change.target, &mut rebound.target) {
        (Target::Select(_, old, prior), Target::Select(_, new, current)) => {
            new.clone_from(old);
            *current = *prior;
        }
        (Target::Playback { source: old, .. }, Target::Playback { source: new, .. }) => {
            new.clone_from(old)
        }
        _ => {}
    }
    if &rebound != change {
        return false;
    }
    match expected {
        SelectOutput(name) => after.active_sink().is_some_and(|s| &s.name == name),
        SelectInput(name) => after.active_source().is_some_and(|s| &s.name == name),
        OutputVolume(level) => after
            .active_sink()
            .is_some_and(|s| s.volume_percent == *level),
        InputVolume(level) => after
            .active_source()
            .is_some_and(|s| s.volume_percent == *level),
        OutputMute(muted) => after.active_sink().is_some_and(|s| s.muted == *muted),
        InputMute(muted) => after.active_source().is_some_and(|s| s.muted == *muted),
        StreamVolume(index, level) => after
            .stream(*index)
            .is_some_and(|s| s.volume_percent == *level),
        StreamMute(index, muted) => after.stream(*index).is_some_and(|s| s.muted == *muted),
        MoveStream(index, name) => after
            .stream(*index)
            .is_some_and(|s| Some(s.sink_index) == after.output_id(name)),
        StepOutput(_) | ToggleOutput | ToggleInput => false,
    }
}

/// A server may have changed even after reporting success. Never replay a
/// write on a replacement object. Update controls from the last *observed*
/// state, or clear them when the endpoint can no longer be reached.
pub(in crate::audio) fn execute(backend: &impl Backend, change: &AudioChange) -> AudioOutcome {
    let mut snapshot = AudioSnapshot::default();
    let result = (|| {
        snapshot = backend.read()?;
        let request = plan(change, &snapshot)?;
        // Even an identical average may conceal an over-limit channel.
        // Recompute and enforce the actual channel map on volume gestures.
        if !matches!(
            request.expected,
            AudioAction::InputVolume(_)
                | AudioAction::OutputVolume(_)
                | AudioAction::StreamVolume(..)
        ) && reached(change, &request.expected, &snapshot)
        {
            return Ok(());
        }
        let accepted = backend.write(request.write).is_ok();
        for attempt in 0..=2 {
            if attempt > 0 {
                backend.settle();
            }
            snapshot = match backend.read() {
                Ok(after) => after,
                Err(_) => {
                    snapshot = AudioSnapshot::default();
                    return Err(AudioIssue::Unverified);
                }
            };
            if !accepted {
                return Err(AudioIssue::Failed);
            }
            if reached(change, &request.expected, &snapshot) && request.channels_match(&snapshot) {
                return Ok(());
            }
            if !matches!(
                request.expected,
                AudioAction::SelectInput(_)
                    | AudioAction::SelectOutput(_)
                    | AudioAction::MoveStream(..)
            ) {
                break;
            }
        }
        Err(AudioIssue::Unverified)
    })();
    AudioOutcome { snapshot, result }
}
