//! End-to-end review against isolated XDG roots. Inject only a synthetic
//! device list: documents, journal, readback and undo are the real code.

use super::*;
use crate::audio_guard::{
    parse_render::verified_sinks,
    tests::{has_tmp_siblings, sample_sink, usb_node},
};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};

struct Fixture(crate::fs_safe::transaction::PrivateStage);
impl Fixture {
    fn new() -> Self {
        Self(crate::fs_safe::transaction::PrivateStage::in_runtime("audio-review").unwrap())
    }
    fn file(&self, target: AudioTarget) -> PathBuf {
        self.0.path().join(target.relative())
    }
    fn put(&self, target: AudioTarget, raw: &str) {
        let path = self.file(target);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, raw).unwrap();
    }
    fn manager(&self) -> ConfigFilesManager {
        ConfigFilesManager::isolated_audio_manager(self.0.path())
    }
    fn open(&self, target: AudioTarget) -> AudioDocument {
        AudioDocument::at(self.manager(), target, self.0.path()).unwrap()
    }
}

impl From<Vec<UsbAudioSinkGuardInfo>> for Observation {
    fn from(sinks: Vec<UsbAudioSinkGuardInfo>) -> Self {
        let mut observation = Self::default();
        observation.sinks = sinks;
        observation
    }
}

fn dac() -> UsbAudioSinkGuardInfo {
    sample_sink("alsa_output.usb-DAC.analog-stereo", 176_400, 512, 512)
}

#[tokio::test]
async fn three_files_each_have_an_independent_first_create_undo_and_readback() {
    use AudioTarget::*;
    let root = Fixture::new();
    let opts = EchoCancelOptions {
        high_pass_filter: false,
        voice_detection: true,
        ..Default::default()
    };
    for (target, edit, after, sinks) in [
        (Usb, AudioEdit::EnableUsb, AudioSetting::Usb(1), vec![dac()]),
        (Pulse, AudioEdit::EnablePulse, AudioSetting::Pulse, vec![]),
        (
            Echo,
            AudioEdit::Echo(opts),
            AudioSetting::Echo(opts),
            vec![],
        ),
    ] {
        let doc = root.open(target);
        let path = root.file(target);
        assert!(doc.editable() && !doc.can_undo());
        assert_eq!(doc.state(), AudioSetting::Absent);
        let preview = doc.prepare_with(edit, sinks.clone().into()).await.unwrap();
        assert!(!path.exists());
        assert_eq!(preview.after(), after);
        preview.commit_with(sinks.into()).await.unwrap();
        let raw = root.manager().open_document(target.id()).unwrap();
        assert_eq!(raw.undo_text(), Some(None));
        assert_eq!(raw.text(), fs::read_to_string(&path).unwrap());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let doc = root.open(target);
        assert!(doc.can_undo());
        assert_eq!(doc.state(), after);
        assert!(doc.clone().prepare(edit).await.is_err());
        assert!(!has_tmp_siblings(path.parent().unwrap()));
    }
    for target in [Echo, Usb, Pulse] {
        let review = root.open(target).prepare(AudioEdit::Undo).await.unwrap();
        assert!(review.undo());
        assert_eq!(review.after(), AudioSetting::Absent);
        review.apply().await.unwrap();
        assert!(!root.file(target).exists());
    }
}

#[tokio::test]
async fn old_installer_files_restore_the_original_match_keys_indentation_and_mode() {
    let old=render_wireplumber_usb_guard_conf(&[dac()])
        .replace("NiriDesk Studio","NiriDesk Bootstrap")
        .replace("        node.name = \"alsa_output.usb-DAC.analog-stereo\"",
                 "        media.class = \"Audio/Sink\"\n        device.bus = \"usb\"\n        alsa.long_card_name = \"My DAC\"");
    let pulse = render_pipewire_pulse_wine_guard_conf().replace("\npulse.min.", "\n  pulse.min.");
    for (target, raw) in [(AudioTarget::Usb, old), (AudioTarget::Pulse, pulse)] {
        let root = Fixture::new();
        let path = root.file(target);
        root.put(target, &raw);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let doc = root.open(target);
        assert!(doc.state().enabled());
        let review = doc.prepare(AudioEdit::Disable).await.unwrap();
        if target == AudioTarget::Usb {
            assert_eq!(
                review.usb_before(),
                [UsbRule {
                    by_card: true,
                    name: "My DAC".to_string(),
                    headroom: 2048,
                    period: 1024
                }]
            );
        }
        review.apply().await.unwrap();
        assert_eq!(root.open(target).state(), AudioSetting::Disabled);
        assert_eq!(fs::read_to_string(&path).unwrap(), target.inactive());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        let mgr = root.manager();
        let raw_view = mgr.open_document(target.id()).unwrap();
        assert_eq!(raw_view.undo_text(), Some(Some(raw.as_str())));
        mgr.undo_document(&raw_view).await.unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    }
}

#[tokio::test]
async fn protected_documents_stay_read_only_in_both_views() {
    for (target, template) in [
        (
            AudioTarget::Usb,
            render_wireplumber_usb_guard_conf(&[dac()]),
        ),
        (AudioTarget::Pulse, render_pipewire_pulse_wine_guard_conf()),
        (
            AudioTarget::Echo,
            render_echo_cancel_conf(&EchoCancelOptions::default()),
        ),
    ] {
        for raw in [
            String::new(),
            "# my profile\n".into(),
            format!("{template}# handwritten\n"),
            format!("{template}extra = true\n"),
            template
                .replace("# Managed", "# Local")
                .replace("NiriDesk", "Owner"),
            format!("{}{}", template, " ".repeat(256 * 1024)),
        ] {
            let root = Fixture::new();
            root.put(target, &raw);
            let doc = root.open(target);
            assert_eq!(doc.state(), AudioSetting::Custom);
            assert!(!doc.editable() && !doc.can_undo());
            assert!(doc.prepare(AudioEdit::Disable).await.is_err());
            let mgr = root.manager();
            let text = mgr.open_document(target.id()).unwrap();
            assert!(text.entry().read_only);
            assert!(mgr.save_document(&text, &template).await.is_err());
            assert_eq!(fs::read_to_string(root.file(target)).unwrap(), raw);
        }
    }
}

#[tokio::test]
async fn unsupported_targets_symlinks_and_unsafe_saved_rules_are_refused() {
    for target in [AudioTarget::Usb, AudioTarget::Pulse, AudioTarget::Echo] {
        let root = Fixture::new();
        let path = root.file(target);
        let outer = root.0.path().join("outer");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(&outer, &path).unwrap();
        assert!(root.manager().open_document(target.id()).is_err());
        fs::write(&outer, b"outside").unwrap();
        assert!(root.manager().open_document(target.id()).is_err());
        assert_eq!(fs::read(&outer).unwrap(), b"outside");
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(root.manager().open_document(target.id()).is_err());
        assert!(path.is_dir());
    }
    for name in ["~.*", "!someone", "alsa_output.*", "alsa_output.x\\\"x"] {
        let root = Fixture::new();
        let doc = root.manager().open_document(AudioTarget::Usb.id()).unwrap();
        let fake = render_wireplumber_usb_guard_conf(&[sample_sink(name, 192_000, 512, 512)]);
        assert!(root.manager().save_document(&doc, &fake).await.is_err());
        assert!(!root.file(AudioTarget::Usb).exists());
    }
}

#[tokio::test]
async fn changed_or_disconnected_device_cancels_without_touching_peer_files() {
    let root = Fixture::new();
    let pulse = "# Handmade\n";
    root.put(AudioTarget::Pulse, pulse);
    let doc = root.open(AudioTarget::Usb);
    assert!(
        doc.clone()
            .prepare_with(AudioEdit::EnableUsb, Observation::default())
            .await
            .is_err()
    );
    for now in [
        vec![],
        vec![sample_sink(&dac().node_name, 192_000, 512, 512)],
    ] {
        let preview = doc
            .clone()
            .prepare_with(AudioEdit::EnableUsb, vec![dac()].into())
            .await
            .unwrap();
        assert!(
            matches!(preview.commit_with(now.into()).await,Err(Error::Io(e)) if e.kind()==ErrorKind::AlreadyExists)
        );
        assert!(!root.file(AudioTarget::Usb).exists());
        assert_eq!(
            fs::read_to_string(root.file(AudioTarget::Pulse)).unwrap(),
            pulse
        );
    }
    let previous = render_wireplumber_usb_guard_conf(&[dac()]);
    root.put(AudioTarget::Usb, &previous);
    assert!(
        root.open(AudioTarget::Usb)
            .prepare(AudioEdit::EnableUsb)
            .await
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(root.file(AudioTarget::Usb)).unwrap(),
        previous
    );
}

#[tokio::test]
async fn stale_snapshot_or_unavailable_backup_never_changes_the_target() {
    let root = Fixture::new();
    let target = AudioTarget::Pulse;
    let path = root.file(target);
    let raw = render_pipewire_pulse_wine_guard_conf();
    root.put(target, &raw);
    let preview = root.open(target).prepare(AudioEdit::Disable).await.unwrap();
    let replacement = root.0.path().join("same");
    fs::write(&replacement, &raw).unwrap();
    fs::rename(&replacement, &path).unwrap();
    assert!(preview.apply().await.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    let preview = root.open(target).prepare(AudioEdit::Disable).await.unwrap();
    let history = root.0.path().join("history");
    if history.exists() {
        fs::rename(&history, root.0.path().join("before-history")).unwrap();
    }
    fs::write(&history, b"blocked").unwrap();
    assert!(preview.apply().await.is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    assert!(!has_tmp_siblings(path.parent().unwrap()));
}

#[test]
fn persistence_requires_a_verified_unique_usb_sink_with_an_unambiguous_fixed_rate() {
    let node = usb_node(
        json!({
            "media.class":"Audio/Sink","device.api":"alsa","device.bus":"usb",
            "node.name":dac().node_name,"api.alsa.headroom":512,"api.alsa.period-size":"512",
        }),
        json!({"EnumFormat":[{"rate":176400}], "Format":[{"rate":176400}]}),
    );
    let probe = |input: &serde_json::Value| verified_sinks(&json!([input]).to_string()).unwrap();
    assert_eq!(probe(&node)[0].recommended_headroom, 2048);
    for rate in [
        json!(48000),
        json!({"min":44100,"max":176400}),
        json!({"default":176400}),
        json!(null),
    ] {
        let mut multi = node.clone();
        multi["info"]["params"]["EnumFormat"][0]["rate"] = rate;
        assert!(probe(&multi).is_empty());
    }
    for (key, value) in [
        ("device.bus", json!("pci")),
        ("node.name", json!("alsa_output.*")),
        ("api.alsa.headroom", json!(null)),
        ("api.alsa.period-size", json!(2048)),
    ] {
        let mut bad = node.clone();
        bad["info"]["props"][key] = value;
        assert!(probe(&bad).is_empty());
    }
    assert!(verified_sinks(&json!([node, node]).to_string()).is_none());
}

// Home and the raw editor share the same revision and undo record.
#[tokio::test]
async fn a_raw_edit_or_changed_receipt_invalidates_a_pending_undo() {
    let root = Fixture::new();
    let manager = root.manager();
    let target = AudioTarget::Echo;
    let open = || AudioDocument::at(manager.clone(), target, root.0.path()).unwrap();
    let options = EchoCancelOptions::default();
    let active = render_echo_cancel_conf(&options);
    let raw = manager.open_document(target.id()).unwrap();
    manager.save_document(&raw, &active).await.unwrap();
    let first = open().prepare(AudioEdit::Undo).await.unwrap();
    assert_eq!(first.after(), AudioSetting::Absent);
    let next = EchoCancelOptions {
        high_pass_filter: false,
        ..options
    };
    let raw = manager.open_document(target.id()).unwrap();
    manager
        .save_document(&raw, &render_echo_cancel_conf(&next))
        .await
        .unwrap();
    assert!(first.apply().await.is_err());
    assert_eq!(open().state(), AudioSetting::Echo(next));
    let previous = open().prepare(AudioEdit::Undo).await.unwrap();
    assert_eq!(previous.after(), AudioSetting::Echo(options));
    fs::rename(root.0.path().join("history"), root.0.path().join("moved")).unwrap();
    assert!(previous.apply().await.is_err());
    assert_eq!(
        fs::read_to_string(root.0.path().join(target.relative())).unwrap(),
        render_echo_cancel_conf(&next)
    );
}

#[tokio::test]
async fn two_confirmations_of_one_generation_commit_once() {
    let root = Fixture::new();
    let manager = root.manager();
    let target = AudioTarget::Pulse;
    let old = AudioDocument::at(manager.clone(), target, root.0.path()).unwrap();
    let first = old.clone().prepare(AudioEdit::EnablePulse).await.unwrap();
    let second = old.prepare(AudioEdit::EnablePulse).await.unwrap();
    let (a, b) = tokio::join!(first.apply(), second.apply());
    assert_ne!(a.is_ok(), b.is_ok());
    let saved = manager.open_document(target.id()).unwrap();
    assert_eq!(saved.text(), render_pipewire_pulse_wine_guard_conf());
    assert_eq!(saved.undo_text(), Some(None));
    manager.undo_document(&saved).await.unwrap();
    assert!(!root.0.path().join(target.relative()).exists());
}
