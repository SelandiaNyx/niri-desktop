//! Capture a Quick Deck gesture against the graph on screen. Debouncing
//! happens after target selection, with no new routing decision on timeout.
//! Ephemeral decks issue only simulated UI events.

use super::audio_brightness::clamp_deck_volume_pct;
use crate::state::{ShellModel, UiEvent};
use gtk4::prelude::*;
use niridesk_sys::{
    AudioSnapshot,
    audio::{AudioAction, AudioIssue},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Clone)]
pub(super) struct Targets {
    graph: Rc<RefCell<AudioSnapshot>>,
    ephemeral: bool,
    tx: UnboundedSender<UiEvent>,
}

impl Targets {
    pub fn new(model: &ShellModel, tx: UnboundedSender<UiEvent>) -> Self {
        Self {
            graph: Rc::new(RefCell::new(model.audio.clone())),
            ephemeral: model.ephemeral,
            tx,
        }
    }
    pub fn update(&self, model: &ShellModel) {
        self.graph.replace(model.audio.clone());
    }
    pub fn enabled(&self, action: AudioAction) -> bool {
        self.ephemeral || self.graph.borrow().prepare_audio(action).is_ok()
    }
    fn event(&self, action: AudioAction) -> UiEvent {
        if self.ephemeral {
            return match action {
                AudioAction::ToggleOutput => UiEvent::ToggleMute,
                AudioAction::ToggleInput => UiEvent::ToggleMicMute,
                AudioAction::OutputVolume(v) => UiEvent::SetVolumePercent(v),
                other => UiEvent::PreviewAudio(other),
            };
        }
        UiEvent::ApplyAudio(self.graph.borrow().prepare_audio(action))
    }
    pub fn submit(&self, action: AudioAction) {
        let _ = self.tx.send(self.event(action));
    }

    /// Device rows are recreated when their identity changes. Bind the
    /// exact name and endpoint now in case a late GTK event outlives a row.
    pub fn bind_output(&self, button: &gtk4::Button, name: String) {
        let action = AudioAction::SelectOutput(name);
        button.set_sensitive(self.enabled(action.clone()));
        let event = self.event(action);
        let tx = self.tx.clone();
        button.connect_clicked(move |_| {
            let _ = tx.send(event.clone());
        });
    }

    pub fn wire_level(
        &self,
        scale: &gtk4::Scale,
        suppress: &Rc<Cell<bool>>,
        action: impl Fn(u16) -> AudioAction + 'static,
    ) {
        let timer = Rc::new(Pending::default());
        let targets = self.clone();
        let feedback = Rc::clone(suppress);
        let source = Rc::clone(&timer);
        let pinned = Rc::new(RefCell::new(None));
        let drag = Rc::clone(&pinned);
        scale.connect_value_changed(move |slider| {
            if feedback.get() {
                return;
            }
            source.cancel();
            let level = clamp_deck_volume_pct(slider.value());
            if targets.ephemeral {
                targets.submit(action(level));
                return;
            }
            let mut event = targets.event(action(level));
            if slider.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                let id = targets.graph.borrow().prepare_audio(action(0));
                if *drag.borrow_mut().get_or_insert_with(|| id.clone()) != id {
                    event = UiEvent::ApplyAudio(Err(AudioIssue::Changed));
                }
            }
            let pending = Rc::downgrade(&source);
            let tx = targets.tx.clone();
            let id = glib::timeout_add_local_once(Duration::from_millis(85), move || {
                if let Some(pending) = pending.upgrade() {
                    pending.0.borrow_mut().take();
                    let _ = tx.send(event);
                }
            });
            source.0.replace(Some(id));
        });
        scale.connect_state_flags_changed(move |slider, _| {
            if !slider.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                pinned.borrow_mut().take();
            }
        });
        let gone = Rc::clone(&timer);
        scale.connect_unmap(move |_| gone.cancel());
        scale.connect_destroy(move |_| timer.cancel());
    }
}

#[derive(Default)]
struct Pending(RefCell<Option<glib::SourceId>>);
impl Pending {
    fn cancel(&self) {
        if let Some(id) = self.0.take() {
            id.remove();
        }
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::super::audio_brightness::AudioBrightnessSection;
    use super::*;
    use niridesk_sys::{StateStore, UserDesktopState};

    fn model() -> ShellModel {
        ShellModel::new(
            true,
            StateStore::open_in_memory().unwrap(),
            UserDesktopState::default(),
        )
    }

    #[test]
    fn missing_hardware_never_grants_live_ui_capability() {
        let mut model = model();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let preview = Targets::new(&model, tx.clone());
        preview.submit(AudioAction::ToggleInput);
        assert!(matches!(rx.try_recv(), Ok(UiEvent::ToggleMicMute)));
        model.ephemeral = false;
        let live = Targets::new(&model, tx);
        assert!(!live.enabled(AudioAction::ToggleInput));
        live.submit(AudioAction::ToggleInput);
        assert!(matches!(
            rx.try_recv(),
            Ok(UiEvent::ApplyAudio(Err(AudioIssue::NoInput)))
        ));
        live.submit(AudioAction::OutputVolume(66));
        assert!(matches!(
            rx.try_recv(),
            Ok(UiEvent::ApplyAudio(Err(AudioIssue::NoOutput)))
        ));
    }

    #[test]
    fn quick_controls_disable_missing_devices_and_never_emit_volume_on_limit_change() {
        crate::run_on_gtk_test_thread(move || {
            if !crate::init_gtk_test_display() {
                return;
            }
            let mut model = model();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            model.snapshot.audio_volume_percent = 145;
            model.audio.overamp_enabled = true;
            let preview =
                AudioBrightnessSection::build(&model, 8, 4, "go-next-symbolic", tx.clone());
            preview.sync_from_model(&model);
            assert_eq!(preview.vol_scale.value(), 145.);
            preview.overamp_btn.emit_clicked();
            assert!(matches!(rx.try_recv(), Ok(UiEvent::SetOveramp(false))));
            assert!(rx.try_recv().is_err());
            assert_eq!(preview.vol_scale.adjustment().upper(), 100.);
            drop(preview);
            // The GUI receives a detached snapshot. There is no backend,
            // DBus session or audio service behind this isolated fixture.
            model.ephemeral = false;
            let live = AudioBrightnessSection::build(&model, 8, 4, "go-next-symbolic", tx);
            live.sync_from_model(&model);
            assert!(!live.mic_mute_btn.is_sensitive());
            assert!(!live.vol_mute_btn.is_sensitive());
            assert!(!live.vol_scale.is_sensitive());
            assert_eq!(live.vol_value_label.text().as_str(), "—");
            assert!(rx.try_recv().is_err());
            eprintln!("SHELL_AUDIO_GTK_COMPLETED");
        });
    }
}
