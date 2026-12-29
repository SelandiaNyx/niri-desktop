//! Bind one user gesture to the local endpoint and objects shown when it
//! was made. Numeric stream indices are recycled. A detached or deserialized
//! UI snapshot has no transport identity and therefore no write capability.

mod change;
mod levels;
#[cfg(test)]
mod tests;

use super::{
    AudioSnapshot, SinkInputInfo,
    pulse_ffi::{PA_INVALID_INDEX, PaCVolume},
};
pub use change::AudioOutcome;
pub(super) use change::{Backend, Write, execute};
pub(super) use levels::Levels;
use std::{collections::BTreeMap, sync::Arc};

pub(super) type ServerKey = [(u64, u64); 3];

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AudioAction {
    SelectOutput(String),
    SelectInput(String),
    OutputVolume(u16),
    InputVolume(u16),
    OutputMute(bool),
    InputMute(bool),
    StepOutput(i16),
    ToggleOutput,
    ToggleInput,
    StreamVolume(u32, u16),
    StreamMute(u32, bool),
    MoveStream(u32, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioIssue {
    NoOutput,
    NoInput,
    Unavailable,
    Changed,
    ReadOnly,
    Failed,
    Unverified,
}

/// One immutable identity. Keep both a PipeWire serial when advertised and
/// the Pulse client ID. App labels and process IDs alone are not authority.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Playback {
    // Offset in the inventory collected by the very same callback. Avoid
    // re-scanning every other stream for each row in a large mixer.
    position: usize,
    pub client: u32,
    pub serial: Option<u64>,
    pub writable: bool,
    pub levels: Levels,
}

impl Playback {
    pub(super) fn new(
        position: usize,
        client: u32,
        serial: Option<u64>,
        writable: bool,
        volume: Option<&PaCVolume>,
    ) -> Self {
        Self {
            position,
            client,
            serial,
            writable,
            levels: volume.map(Levels::from).unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteCatalog {
    server: Option<ServerKey>,
    inputs: Arc<BTreeMap<u32, Levels>>,
    outputs: Arc<BTreeMap<u32, Levels>>,
    streams: Arc<BTreeMap<u32, Playback>>,
    pub(super) revision: u64,
}

impl RouteCatalog {
    pub(super) fn new(
        server: ServerKey,
        outputs: BTreeMap<u32, Levels>,
        inputs: BTreeMap<u32, Levels>,
        streams: BTreeMap<u32, Playback>,
    ) -> Self {
        Self {
            server: Some(server),
            outputs: Arc::new(outputs),
            inputs: Arc::new(inputs),
            streams: Arc::new(streams),
            revision: 0,
        }
    }
}

/// No names, PIDs or serials leave this process through the IPC protocol.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AudioChange {
    server: ServerKey,
    action: AudioAction,
    target: Target,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Target {
    Output(u32, String),
    Input(u32, String),
    Select(u32, Option<String>, Option<u32>),
    Playback {
        client: u32,
        serial: Option<u64>,
        pid: Option<u32>,
        binary: Option<String>,
        // A move also checks where playback is currently routed. A mute
        // gesture must not be redirected to a different app on a retry.
        source: Option<(u32, String)>,
        destination: Option<u32>,
    },
}

impl AudioChange {
    pub fn action(&self) -> &AudioAction {
        &self.action
    }
}

fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn valid_id(index: u32, name: &str) -> bool {
    index != PA_INVALID_INDEX
        && !name.is_empty()
        && name.len() <= 1024
        && !name.starts_with('@')
        && !name.contains(char::is_control)
        && !name.contains(char::REPLACEMENT_CHARACTER)
}

impl AudioSnapshot {
    /// A failed refresh publishes an empty snapshot without a server. It
    /// cannot establish that playback stopped, even when the stream list is empty.
    pub fn connected(&self) -> bool {
        self.routes.server.is_some()
    }

    /// Reject late watch-channel deliveries after a newer command result
    /// has already been shown. Identical events may be shown again on an
    /// explicit refresh to restore the control following a failed gesture.
    pub fn older_than(&self, other: &Self) -> bool {
        self.routes.revision < other.routes.revision
    }

    pub fn active_sink(&self) -> Option<&super::SinkInfo> {
        let name = self.default_sink.as_deref()?;
        let sink = unique(self.sinks.iter().filter(|s| s.name == name))?;
        (sink.is_default && valid_id(sink.index, name)).then_some(sink)
    }

    pub fn active_source(&self) -> Option<&super::SourceInfo> {
        let name = self.default_source.as_deref()?;
        let src = unique(self.sources.iter().filter(|s| s.name == name))?;
        (src.is_default && !src.is_monitor && valid_id(src.index, name)).then_some(src)
    }

    fn output_id(&self, name: &str) -> Option<u32> {
        let output = unique(self.sinks.iter().filter(|s| s.name == name))?;
        valid_id(output.index, name).then_some(output.index)
    }
    fn input_id(&self, name: &str) -> Option<u32> {
        let input = unique(self.sources.iter().filter(|s| s.name == name))?;
        (!input.is_monitor && valid_id(input.index, name)).then_some(input.index)
    }
    fn stream(&self, index: u32) -> Option<&SinkInputInfo> {
        if self.sink_inputs.len() != self.routes.streams.len() {
            return None;
        }
        let slot = self.routes.streams.get(&index)?.position;
        self.sink_inputs.get(slot).filter(|s| s.index == index)
    }

    /// Some applications have no level control. Never present the
    /// protocol's unspecified volume as a measured 100% on those rows.
    pub fn stream_level(&self, index: u32) -> Option<u16> {
        let stream = self.stream(index)?;
        self.routes
            .streams
            .get(&index)?
            .levels
            .available()
            .then_some(stream.volume_percent)
    }

    /// Build this synchronously while handling the GTK event, before any
    /// debounce timer or async channel can outlive a device or stream.
    pub fn prepare_audio(&self, action: AudioAction) -> Result<AudioChange, AudioIssue> {
        use AudioAction::*;
        // "Mute" must never become "unmute" if another client changes
        // the microphone while this gesture waits in the command queue.
        let action = match action {
            ToggleInput => InputMute(!self.active_source().ok_or(AudioIssue::NoInput)?.muted),
            ToggleOutput => OutputMute(!self.active_sink().ok_or(AudioIssue::NoOutput)?.muted),
            other => other,
        };
        let target = match &action {
            SelectOutput(name) => Target::Select(
                self.output_id(name).ok_or(AudioIssue::NoOutput)?,
                self.default_sink.clone(),
                self.active_sink().map(|s| s.index),
            ),
            SelectInput(name) => Target::Select(
                self.input_id(name).ok_or(AudioIssue::NoInput)?,
                self.default_source.clone(),
                self.active_source().map(|s| s.index),
            ),
            OutputMute(_) | OutputVolume(_) | StepOutput(_) | ToggleOutput => {
                let sink = self.active_sink().ok_or(AudioIssue::NoOutput)?;
                if matches!(action, OutputVolume(_) | StepOutput(_))
                    && !self
                        .routes
                        .outputs
                        .get(&sink.index)
                        .is_some_and(Levels::available)
                {
                    return Err(AudioIssue::ReadOnly);
                }
                Target::Output(sink.index, sink.name.clone())
            }
            InputVolume(_) | InputMute(_) | ToggleInput => {
                let input = self.active_source().ok_or(AudioIssue::NoInput)?;
                if matches!(action, InputVolume(_))
                    && !self
                        .routes
                        .inputs
                        .get(&input.index)
                        .is_some_and(Levels::available)
                {
                    return Err(AudioIssue::ReadOnly);
                }
                Target::Input(input.index, input.name.clone())
            }
            StreamVolume(idx, _) | StreamMute(idx, _) | MoveStream(idx, _) => {
                let s = self.stream(*idx).ok_or(AudioIssue::Changed)?;
                let id = self.routes.streams.get(idx).ok_or(AudioIssue::Changed)?;
                if *idx == PA_INVALID_INDEX
                    || (id.client == PA_INVALID_INDEX && id.serial.is_none())
                {
                    return Err(AudioIssue::ReadOnly);
                }
                if matches!(action, StreamVolume(..)) && (!id.writable || !id.levels.available()) {
                    return Err(AudioIssue::ReadOnly);
                }
                let (source, destination) = if let MoveStream(_, name) = &action {
                    let current =
                        unique(self.sinks.iter().filter(|sink| sink.index == s.sink_index))
                            .filter(|sink| valid_id(sink.index, &sink.name))
                            .ok_or(AudioIssue::Changed)?;
                    (
                        Some((s.sink_index, current.name.clone())),
                        Some(self.output_id(name).ok_or(AudioIssue::NoOutput)?),
                    )
                } else {
                    (None, None)
                };
                Target::Playback {
                    client: id.client,
                    serial: id.serial,
                    pid: s.pid,
                    binary: s.binary_name.clone(),
                    source,
                    destination,
                }
            }
        };
        Ok(AudioChange {
            server: self.routes.server.ok_or(AudioIssue::Unavailable)?,
            action,
            target,
        })
    }

    /// Rebuild widgets when the same stream index now belongs to a new
    /// client. Volume changes alone deliberately do not invalidate a row.
    pub fn stream_identity(&self, index: u32) -> Option<AudioChange> {
        self.prepare_audio(AudioAction::StreamMute(index, false))
            .ok()
    }
}
