//! GTK-side binding for default devices and individual playback streams.
//! Capture an immutable audio target before debouncing, gate programmatic
//! updates, and redraw all cards from readback including failure cases.

use super::{AudioDomainShared, clamp_volume_percent, shared_state::SnapshotFeed};
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::audio::{AudioAction, AudioChange, AudioIssue};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

pub(super) fn audio_issue(loc: UiLocale, issue: AudioIssue) -> &'static str {
    match issue {
        AudioIssue::NoInput => tr(
            loc,
            "没有可用的默认麦克风，请先选择输入设备。",
            "No default microphone. Choose an input device first.",
        ),
        AudioIssue::NoOutput => tr(
            loc,
            "没有可用的默认输出，请先选择输出设备。",
            "No default output. Choose an output device first.",
        ),
        AudioIssue::Unavailable => tr(loc, "音频服务暂不可用。", "Audio service unavailable."),
        AudioIssue::Changed => tr(
            loc,
            "设备或播放应用已改变，本次操作已取消。",
            "The device or playing app changed. The action was cancelled.",
        ),
        AudioIssue::ReadOnly => tr(
            loc,
            "无法调整此设备或应用的音量。",
            "Volume control is unavailable for this device or app.",
        ),
        AudioIssue::Failed => tr(
            loc,
            "音频服务拒绝了操作或未响应，请检查权限。",
            "The audio service refused the change or did not respond. Check permissions.",
        ),
        AudioIssue::Unverified => tr(
            loc,
            "无法确认音频改动，请刷新后再试。",
            "The audio change could not be verified. Refresh before trying again.",
        ),
    }
}

#[derive(Clone)]
pub(super) struct AudioDispatch {
    feed: SnapshotFeed,
    runtime: StudioRuntime,
    coord: DomainCoordinator,
    loc: UiLocale,
}
impl AudioDispatch {
    pub fn new(
        shared: &AudioDomainShared,
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        loc: UiLocale,
    ) -> Self {
        Self {
            feed: shared.feed(),
            runtime: runtime.clone(),
            coord: coord.clone(),
            loc,
        }
    }
    pub fn writable(&self) -> bool {
        !self.runtime.read_only_mode
    }
    pub fn max_level(&self) -> u16 {
        self.runtime.audio.max_volume_percent()
    }
    pub fn blocked(&self) -> bool {
        !self.writable() || self.feed.suppress.get()
    }
    pub fn without_feedback(&self, update: impl FnOnce()) {
        self.feed.without_feedback(update);
    }
    pub fn prepare(&self, action: AudioAction) -> Result<AudioChange, AudioIssue> {
        self.feed.current.borrow().prepare_audio(action)
    }
    fn restore(&self, issue: AudioIssue) {
        let latest = self.feed.current.borrow().clone();
        self.feed.apply(&latest);
        self.coord.toast(audio_issue(self.loc, issue));
    }
    pub fn submit(&self, change: Result<AudioChange, AudioIssue>) {
        if self.blocked() {
            return;
        }
        let change = match change {
            Ok(c) => c,
            Err(issue) => return self.restore(issue),
        };
        if self.prepare(change.action().clone()).as_ref() != Ok(&change) {
            self.restore(AudioIssue::Changed);
            return;
        }
        let mic = matches!(change.action(), AudioAction::InputMute(_));
        let audio = self.runtime.audio.clone();
        let coord = self.coord.clone();
        let feed = self.feed.clone();
        let loc = self.loc;
        self.coord.spawn_scoped(
            &self.runtime,
            async move { audio.apply_audio(change).await },
            move |outcome| {
                // A fresher subscription event supersedes older confirmation.
                let stale = outcome.snapshot.older_than(&feed.current.borrow());
                feed.apply(&outcome.snapshot);
                if let Err(issue) = outcome.result {
                    coord.toast(audio_issue(loc, issue));
                } else if mic
                    && !stale
                    && let Some(src) = outcome.snapshot.active_source()
                {
                    coord.toast(if src.muted {
                        tr(loc, "默认麦克风已静音。", "Default microphone muted.")
                    } else {
                        tr(loc, "已取消默认麦克风静音。", "Default microphone unmuted.")
                    });
                }
            },
        );
    }

    /// Every slider keeps a private timer. A hotplug during a drag leaves
    /// its starting target pinned until release, so the same drag cannot
    /// start controlling a different microphone or output.
    pub fn wire_level(
        &self,
        scale: &gtk4::Scale,
        readout: &gtk4::Label,
        make: impl Fn(u16) -> AudioAction + 'static,
    ) {
        let timer = Rc::new(LevelTimer::default());
        let pinned = Rc::new(RefCell::new(None));
        let changed = Rc::new(Cell::new(false));
        let dispatch = self.clone();
        let source = Rc::clone(&timer);
        let value = readout.downgrade();
        let drag = Rc::clone(&pinned);
        let invalid = Rc::clone(&changed);
        scale.connect_value_changed(move |slider| {
            if dispatch.blocked() {
                return;
            }
            source.cancel();
            let level = clamp_volume_percent(slider.value());
            if slider.state_flags().contains(gtk4::StateFlags::ACTIVE) {
                let identity = dispatch.prepare(make(0));
                let mut old = drag.borrow_mut();
                if old.is_none() {
                    *old = Some(identity.clone());
                }
                if invalid.get() || old.as_ref() != Some(&identity) {
                    invalid.set(true);
                    return;
                }
            }
            let intent = dispatch.prepare(make(level));
            if let Some(label) = value.upgrade() {
                label.set_text(&format!("{level}%"));
            }
            let submit = dispatch.clone();
            let pending = Rc::downgrade(&source);
            let id = glib::timeout_add_local_once(Duration::from_millis(150), move || {
                if let Some(handle) = pending.upgrade() {
                    handle.0.borrow_mut().take();
                    submit.submit(intent);
                }
            });
            source.0.replace(Some(id));
        });
        let after = self.clone();
        scale.connect_state_flags_changed(move |slider, previous| {
            if previous.contains(gtk4::StateFlags::ACTIVE)
                && !slider.state_flags().contains(gtk4::StateFlags::ACTIVE)
            {
                pinned.borrow_mut().take();
                if changed.replace(false) {
                    after.restore(AudioIssue::Changed);
                }
            }
        });
        let unmap = Rc::clone(&timer);
        scale.connect_unmap(move |_| unmap.cancel());
        scale.connect_destroy(move |_| timer.cancel());
    }
}

#[derive(Default)]
struct LevelTimer(RefCell<Option<glib::SourceId>>);
impl LevelTimer {
    fn cancel(&self) {
        if let Some(id) = self.0.take() {
            id.remove();
        }
    }
}
impl Drop for LevelTimer {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_device_and_unconfirmed_changes_have_distinct_localized_messages() {
        use AudioIssue::*;
        for loc in UiLocale::ALL {
            let mut messages = std::collections::BTreeSet::new();
            for issue in [
                NoInput,
                NoOutput,
                Unavailable,
                ReadOnly,
                Changed,
                Failed,
                Unverified,
            ] {
                let message = audio_issue(loc, issue);
                assert_eq!(
                    niridesk_design::contains_cjk(message),
                    loc == UiLocale::ZhCn
                );
                assert!(messages.insert(message));
            }
        }
    }
}
