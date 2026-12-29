//! A review is bound to one ConfigDocument. Only the USB action asks
//! PipeWire for a current inventory. Revalidate both the device list and
//! the file/undo revision on confirm without restarting or forcing clocks.

use super::{
    AudioSetting, AudioTarget, UsbAudioSinkGuardInfo, UsbRule, observation::Observation,
    ops::observe_usb, ownership::usb_rules, render_pipewire_pulse_wine_guard_conf,
    render_wireplumber_usb_guard_conf,
};
use crate::{
    ConfigDocument, ConfigFilesManager,
    audio_profiles::{
        EchoCancelOptions, detect_pipewire_echo_cancel_modules, render_echo_cancel_conf,
    },
    system_ops::SystemOpsError as Error,
};
use std::{io::ErrorKind, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioEdit {
    EnableUsb,
    EnablePulse,
    Echo(EchoCancelOptions),
    Disable,
    Undo,
}

#[derive(Clone)]
pub struct AudioDocument {
    manager: ConfigFilesManager,
    document: ConfigDocument,
    target: AudioTarget,
    state: AudioSetting,
}

pub struct AudioReview {
    file: AudioDocument,
    edit: AudioEdit,
    proposed: Option<String>,
    after: AudioSetting,
    evidence: Observation,
}

fn invalid(code: &str) -> Error {
    Error::Validation(code.into())
}

async fn devices(edit: AudioEdit) -> Result<Observation, Error> {
    match edit {
        AudioEdit::EnableUsb => Ok(observe_usb().await?.underbuffered()),
        AudioEdit::Echo(_) => {
            let ready = tokio::task::spawn_blocking(detect_pipewire_echo_cancel_modules)
                .await
                .is_ok_and(|pair| pair == (true, true));
            if ready {
                Ok(Observation::default())
            } else {
                Err(invalid("audio-no-module"))
            }
        }
        _ => Ok(Observation::default()),
    }
}

#[cfg(test)]
mod tests;

impl AudioDocument {
    /// Reading the controls is passive even for a configured echo device.
    pub async fn open(target: AudioTarget) -> Result<Self, Error> {
        tokio::task::spawn_blocking(move || {
            let root = crate::fs_safe::resolve_xdg_dir_strict("XDG_CONFIG_HOME", ".config")?;
            Self::at(ConfigFilesManager::from_default_paths(), target, &root)
        })
        .await
        .map_err(|_| invalid("audio-unavailable"))?
    }

    fn at(manager: ConfigFilesManager, target: AudioTarget, root: &Path) -> Result<Self, Error> {
        let document = manager.open_document(target.id())?;
        if document.entry().path != root.join(target.relative()) || document.entry().requires_polkit
        {
            return Err(Error::PermissionDenied("audio-path".into()));
        }
        let state = target.classify(document.exists().then(|| document.text()));
        Ok(Self {
            manager,
            document,
            target,
            state,
        })
    }

    pub fn path(&self) -> &Path {
        &self.document.entry().path
    }
    pub fn target(&self) -> AudioTarget {
        self.target
    }
    pub fn state(&self) -> AudioSetting {
        self.state
    }
    pub fn editable(&self) -> bool {
        !self.document.entry().read_only && self.state != AudioSetting::Custom
    }
    pub fn can_undo(&self) -> bool {
        self.editable()
            && self
                .document
                .undo_text()
                .is_some_and(|text| self.target.classify(text) != AudioSetting::Custom)
    }

    fn check(&self, edit: AudioEdit) -> Result<(), Error> {
        if !self.editable() {
            return Err(Error::PermissionDenied("audio-custom".into()));
        }
        // Never replace an existing set of USB rules with just the devices
        // connected now. A disconnected headset still belongs to the user.
        let allowed = match edit {
            AudioEdit::Undo => self.can_undo(),
            AudioEdit::Disable => self.state.enabled(),
            AudioEdit::EnableUsb => self.target == AudioTarget::Usb && !self.state.enabled(),
            AudioEdit::EnablePulse => self.target == AudioTarget::Pulse && !self.state.enabled(),
            AudioEdit::Echo(opts) => {
                self.target == AudioTarget::Echo && self.state != AudioSetting::Echo(opts)
            }
        };
        if allowed {
            Ok(())
        } else {
            Err(invalid("audio-no-change"))
        }
    }

    pub async fn prepare(self, edit: AudioEdit) -> Result<AudioReview, Error> {
        self.check(edit)?;
        self.prepare_with(edit, devices(edit).await?).await
    }

    async fn prepare_with(
        self,
        edit: AudioEdit,
        evidence: Observation,
    ) -> Result<AudioReview, Error> {
        self.check(edit)?;
        let proposed = match edit {
            AudioEdit::EnableUsb => {
                if evidence.sinks.is_empty() {
                    return Err(invalid("audio-no-device"));
                }
                Some(render_wireplumber_usb_guard_conf(&evidence.sinks))
            }
            AudioEdit::EnablePulse => Some(render_pipewire_pulse_wine_guard_conf()),
            AudioEdit::Echo(opts) => Some(render_echo_cancel_conf(&opts)),
            AudioEdit::Disable => Some(self.target.inactive().to_owned()),
            AudioEdit::Undo => self
                .document
                .undo_text()
                .ok_or_else(|| invalid("audio-no-change"))?
                .map(str::to_owned),
        };
        let after = self.target.classify(proposed.as_deref());
        if after == AudioSetting::Custom {
            return Err(invalid("audio-unrecognized"));
        }
        if edit == AudioEdit::Undo {
            self.manager.validate_undo_document(&self.document).await?;
        } else {
            let raw = proposed
                .as_deref()
                .ok_or_else(|| invalid("audio-unrecognized"))?;
            self.manager.validate_document(&self.document, raw).await?;
        }
        Ok(AudioReview {
            file: self,
            edit,
            proposed,
            after,
            evidence,
        })
    }
}

impl AudioReview {
    pub fn document(&self) -> &AudioDocument {
        &self.file
    }
    pub fn after(&self) -> AudioSetting {
        self.after
    }
    pub fn undo(&self) -> bool {
        self.edit == AudioEdit::Undo
    }
    pub fn sinks(&self) -> &[UsbAudioSinkGuardInfo] {
        &self.evidence.sinks
    }
    pub fn usb_before(&self) -> Vec<UsbRule> {
        if self.file.target != AudioTarget::Usb {
            return Vec::new();
        }
        usb_rules(self.file.document.text()).unwrap_or_default()
    }
    pub fn usb_after(&self) -> Vec<UsbRule> {
        if self.file.target != AudioTarget::Usb {
            return Vec::new();
        }
        self.proposed
            .as_deref()
            .and_then(usb_rules)
            .unwrap_or_default()
    }

    pub async fn apply(self) -> Result<(), Error> {
        let now = devices(self.edit).await?;
        self.commit_with(now).await
    }

    async fn commit_with(self, now: Observation) -> Result<(), Error> {
        // Changes in XRUN counters cannot invalidate the review because
        // observe_usb does not run pw-top. A changed rate or period can.
        if now != self.evidence {
            return Err(std::io::Error::from(ErrorKind::AlreadyExists).into());
        }
        let doc = &self.file.document;
        let manager = &self.file.manager;
        let result = if self.undo() {
            manager.undo_document(doc).await?
        } else {
            let raw = self
                .proposed
                .as_deref()
                .ok_or_else(|| invalid("audio-unrecognized"))?;
            manager.save_document(doc, raw).await?
        };
        if result.exists().then(|| result.text()) != self.proposed.as_deref() {
            return Err(Error::CommandFailed("config-readback-failed".into()));
        }
        Ok(())
    }
}
