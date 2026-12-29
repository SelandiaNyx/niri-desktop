//! Offline graph and write recorder. Test the exact native command count,
//! stale handles, privacy semantics and readback without opening any socket.

use super::AudioAction::*;
use super::*;
use crate::audio::pulse_ffi::{PA_VOLUME_INVALID, PA_VOLUME_NORM, percent_to_pa_volume};
use crate::audio::tests::{mk_cvolume, mk_sink, mk_source};
use std::{cell::RefCell, collections::VecDeque};

struct Recorder {
    graphs: RefCell<VecDeque<AudioSnapshot>>,
    writes: RefCell<Vec<String>>,
    denied: bool,
}
impl Recorder {
    fn with(graphs: impl IntoIterator<Item = AudioSnapshot>) -> Self {
        Self {
            graphs: RefCell::new(graphs.into_iter().collect()),
            writes: RefCell::default(),
            denied: false,
        }
    }
    fn assert_writes(&self, expected: &[&str]) {
        assert_eq!(self.writes.borrow().as_slice(), expected);
    }
}
impl Backend for Recorder {
    fn read(&self) -> Result<AudioSnapshot, AudioIssue> {
        self.graphs
            .borrow_mut()
            .pop_front()
            .ok_or(AudioIssue::Unavailable)
    }
    fn write(&self, write: Write<'_>) -> Result<(), AudioIssue> {
        let command = match write {
            Write::Output(name) => format!("output {name}"),
            Write::Input(name) => format!("input {name}"),
            Write::Move(index, name) => format!("move {index} {name}"),
            Write::OutputMute(name, mute) => format!("mute {name} {mute}"),
            Write::InputMute(name, mute) => format!("mute {name} {mute}"),
            Write::StreamMute(index, mute) => format!("mute {index} {mute}"),
            Write::OutputVolume(name, volume) => format!("output {name} {}", volume.channels),
            Write::InputVolume(name, volume) => format!("input {name} {}", volume.channels),
            Write::StreamVolume(index, volume) => format!("stream {index} {}", volume.channels),
        };
        self.writes.borrow_mut().push(command);
        if self.denied {
            Err(AudioIssue::Failed)
        } else {
            Ok(())
        }
    }
    fn settle(&self) {}
}

fn uniform(channels: u8, pct: u16) -> Levels {
    Levels::from(&mk_cvolume(
        channels,
        &vec![percent_to_pa_volume(pct); channels as usize],
    ))
}

fn graph() -> AudioSnapshot {
    let mono = mk_cvolume(1, &[PA_VOLUME_NORM]);
    let stereo = mk_cvolume(2, &[PA_VOLUME_NORM; 2]);
    let stream = SinkInputInfo {
        index: 4,
        sink_index: 1,
        app_name: "Music".into(),
        binary_name: Some("music".into()),
        media_name: None,
        icon_name: None,
        pid: Some(400),
        volume_percent: 100,
        muted: false,
        corked: false,
    };
    AudioSnapshot {
        routes: RouteCatalog::new(
            [(1, 2); 3],
            [(1, Levels::from(&stereo)), (2, Levels::from(&mono))].into(),
            [(3, Levels::from(&mono))].into(),
            [(4, Playback::new(0, 20, Some(200), true, Some(&stereo)))].into(),
        ),
        sinks: vec![mk_sink(1, "main", true), mk_sink(2, "phones", false)],
        sources: vec![
            mk_source(3, "mic", true, false),
            mk_source(5, "loop", false, true),
        ],
        sink_inputs: vec![stream],
        default_sink: Some("main".into()),
        default_source: Some("mic".into()),
        ..Default::default()
    }
}

#[test]
fn selecting_default_does_not_reroute_explicit_streams() {
    let before = graph();
    let mut after = before.clone();
    after.default_sink = Some("phones".into());
    after.sinks[0].is_default = false;
    after.sinks[1].is_default = true;
    let change = before.prepare_audio(SelectOutput("phones".into())).unwrap();
    let worker = Recorder::with([before.clone(), before, after]);
    let outcome = execute(&worker, &change);
    assert_eq!(outcome.result, Ok(()));
    assert_eq!(outcome.snapshot.sink_inputs[0].sink_index, 1);
    worker.assert_writes(&["output phones"]);
}

#[test]
fn can_select_a_real_microphone_without_inventing_a_default() {
    let mut before = graph();
    before.default_source = Some("loop".into());
    before.sources[0].is_default = false;
    before.sources[1].is_default = true;
    for action in [
        ToggleInput,
        InputVolume(1),
        InputMute(true),
        SelectInput("loop".into()),
    ] {
        assert_eq!(before.prepare_audio(action), Err(AudioIssue::NoInput));
    }
    let change = before.prepare_audio(SelectInput("mic".into())).unwrap();
    let worker = Recorder::with([before, graph()]);
    assert_eq!(execute(&worker, &change).result, Ok(()));
    worker.assert_writes(&["input mic"]);
}

#[test]
fn toggling_an_already_externally_muted_microphone_cannot_unmute_it() {
    let before = graph();
    let change = before.prepare_audio(ToggleInput).unwrap();
    assert_eq!(change.action(), &InputMute(true));
    let mut after = before.clone();
    after.sources[0].muted = true;
    let worker = Recorder::with([after]);
    assert_eq!(execute(&worker, &change).result, Ok(()));
    worker.assert_writes(&[]);
}

#[test]
fn snapshot_transport_identity_stays_local() {
    let graph = graph();
    let encoded = serde_json::to_string(&graph).unwrap();
    let other: AudioSnapshot = serde_json::from_str(&encoded).unwrap();
    assert_eq!(graph.active_sink(), other.active_sink());
    assert_eq!(
        other.prepare_audio(ToggleOutput),
        Err(AudioIssue::Unavailable)
    );
    assert!(other.stream_identity(4).is_none());
    assert!(!encoded.contains("routes"));
}

#[test]
fn stream_moves_once_and_an_external_reroute_invalidates_the_gesture() {
    let before = graph();
    let change = before
        .prepare_audio(MoveStream(4, "phones".into()))
        .unwrap();
    let mut after = before.clone();
    after.sink_inputs[0].sink_index = 2;
    let worker = Recorder::with([before, after.clone(), after]);
    assert_eq!(execute(&worker, &change).result, Ok(()));
    assert_eq!(execute(&worker, &change).result, Err(AudioIssue::Changed));
    worker.assert_writes(&["move 4 phones"]);
}

#[test]
fn identity_and_device_changes_cancel_stale_commands() {
    let before = graph();
    let stream = before.prepare_audio(StreamMute(4, true)).unwrap();
    let mut changed = before.clone();
    changed.routes.server = Some([(2, 2); 3]);
    let mut reused = before.clone();
    Arc::make_mut(&mut reused.routes.streams)
        .get_mut(&4)
        .unwrap()
        .serial = Some(201);
    let mut renamed = before.clone();
    renamed.sink_inputs[0].binary_name = Some("other".into());
    let mut duplicate = before.clone();
    duplicate.sink_inputs.push(duplicate.sink_inputs[0].clone());
    let mut unplugged = before.clone();
    unplugged.sinks.remove(0);
    let mut replaced = before.clone();
    replaced.sources[0].index = 12;
    let worker = Recorder::with([changed, reused, renamed, duplicate, unplugged, replaced]);
    for change in [
        &stream,
        &stream,
        &stream,
        &stream,
        &before.prepare_audio(StepOutput(1)).unwrap(),
        &before.prepare_audio(InputMute(true)).unwrap(),
    ] {
        assert_eq!(execute(&worker, change).result, Err(AudioIssue::Changed));
    }
    worker.assert_writes(&[]);
}

#[test]
fn read_only_streams_accept_no_fabricated_software_volume() {
    let mut snap = graph();
    Arc::make_mut(&mut snap.routes.streams).insert(4, Playback::new(0, 1, None, false, None));
    assert_eq!(snap.stream_level(4), None);
    assert_eq!(
        snap.prepare_audio(StreamVolume(4, 40)),
        Err(AudioIssue::ReadOnly)
    );
    Arc::make_mut(&mut snap.routes.streams)
        .insert(4, Playback::new(0, PA_INVALID_INDEX, None, true, None));
    assert_eq!(
        snap.prepare_audio(StreamMute(4, true)),
        Err(AudioIssue::ReadOnly)
    );
}

#[test]
fn permission_denial_and_missing_confirmation_are_visible() {
    let before = graph();
    let change = before.prepare_audio(ToggleInput).unwrap();
    let mut worker = Recorder::with([before.clone(), before.clone()]);
    worker.denied = true;
    let outcome = execute(&worker, &change);
    assert_eq!(outcome.result, Err(AudioIssue::Failed));
    assert!(!outcome.snapshot.active_source().unwrap().muted);
    worker.assert_writes(&["mute mic true"]);
    let worker = Recorder::with([before.clone(), before.clone(), before]);
    assert_eq!(
        execute(&worker, &change).result,
        Err(AudioIssue::Unverified)
    );
    let unverified = execute(&worker, &change);
    assert_eq!(unverified.result, Err(AudioIssue::Unverified));
    assert!(unverified.snapshot.active_source().is_none());
    worker.assert_writes(&["mute mic true", "mute mic true"]);
}

#[test]
fn recycled_default_and_source_names_cannot_redirect_a_gesture() {
    let before = graph();
    let switch = before.prepare_audio(SelectOutput("phones".into())).unwrap();
    let route = before
        .prepare_audio(MoveStream(4, "phones".into()))
        .unwrap();
    let mut replaced_default = before.clone();
    replaced_default.sinks[0].index = 11;
    let mut replaced_source = before.clone();
    replaced_source.sinks[0].name = "other".into();
    let worker = Recorder::with([replaced_default, replaced_source]);
    assert_eq!(execute(&worker, &switch).result, Err(AudioIssue::Changed));
    assert_eq!(execute(&worker, &route).result, Err(AudioIssue::Changed));
    worker.assert_writes(&[]);
}

#[test]
fn microphone_gain_obeys_the_same_limit_as_the_studio_slider() {
    let before = graph();
    let request = before.prepare_audio(InputVolume(u16::MAX)).unwrap();
    let mut after = before.clone();
    after.sources[0].volume_percent = 120;
    Arc::make_mut(&mut after.routes.inputs).insert(3, uniform(1, 120));
    let worker = Recorder::with([before, after]);
    assert_eq!(execute(&worker, &request).result, Ok(()));
    worker.assert_writes(&["input mic 1"]);
}

#[test]
fn channel_counts_and_fresh_step_level_are_preserved() {
    let before = graph();
    let mut current = before.clone();
    current.sinks[0].volume_percent = 85;
    let mut after = current.clone();
    after.sinks[0].volume_percent = 90;
    after.sources[0].volume_percent = 50;
    after.sink_inputs[0].volume_percent = 70;
    Arc::make_mut(&mut after.routes.outputs).insert(1, uniform(2, 90));
    Arc::make_mut(&mut after.routes.inputs).insert(3, uniform(1, 50));
    Arc::make_mut(&mut after.routes.streams)
        .get_mut(&4)
        .unwrap()
        .levels = uniform(2, 70);
    let worker = Recorder::with([
        current.clone(),
        after.clone(),
        current.clone(),
        after.clone(),
        current,
        after,
    ]);
    for action in [StepOutput(5), InputVolume(50), StreamVolume(4, 70)] {
        let change = before.prepare_audio(action).unwrap();
        assert_eq!(execute(&worker, &change).result, Ok(()));
    }
    worker.assert_writes(&["output main 2", "input mic 1", "stream 4 2"]);
}

#[test]
fn scale_maintains_balance_zero_channels_and_peak_ceiling() {
    let raw = mk_cvolume(3, &[PA_VOLUME_NORM, PA_VOLUME_NORM / 2, 0]);
    let levels = Levels::from(&raw);
    let (normal, actual) = levels.scaled(25, 100).unwrap();
    assert_eq!(actual, 25);
    assert_eq!(
        &normal.values[..3],
        &[PA_VOLUME_NORM / 2, PA_VOLUME_NORM / 4, 0]
    );
    let (capped, actual) = levels.scaled(150, 100).unwrap();
    assert_eq!(actual, 50);
    assert_eq!(capped.values, raw.values);
    let invalid = Levels::from(&mk_cvolume(1, &[PA_VOLUME_INVALID]));
    assert!(matches!(invalid.scaled(50, 100), Err(AudioIssue::ReadOnly)));
}

#[test]
fn average_only_is_not_a_verified_channel_readback() {
    // 100% left and 0% right has the same average as two 50% channels.
    // A replaced channel map, asymmetric gain or silent side must be
    // surfaced as unconfirmed, including on a per-application stream.
    let before = graph();
    let mut after = before.clone();
    after.sinks[0].volume_percent = 50;
    after.sources[0].volume_percent = 50;
    after.sink_inputs[0].volume_percent = 50;
    let unbalanced = Levels::from(&mk_cvolume(2, &[PA_VOLUME_NORM, 0]));
    Arc::make_mut(&mut after.routes.outputs).insert(1, unbalanced.clone());
    Arc::make_mut(&mut after.routes.inputs).insert(3, unbalanced.clone());
    Arc::make_mut(&mut after.routes.streams)
        .get_mut(&4)
        .unwrap()
        .levels = unbalanced;
    for action in [OutputVolume(50), InputVolume(50), StreamVolume(4, 50)] {
        let worker = Recorder::with([before.clone(), after.clone()]);
        let command = before.prepare_audio(action).unwrap();
        assert_eq!(
            execute(&worker, &command).result,
            Err(AudioIssue::Unverified)
        );
        assert_eq!(worker.writes.borrow().len(), 1);
    }
}
