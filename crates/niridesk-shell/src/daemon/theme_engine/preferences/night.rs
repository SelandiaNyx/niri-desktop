//! Dedicated night-light requests. Studio only asks for a reload. Standalone
//! Shell actions save the selected fields on the existing storage worker.
//! No GTK file I/O, no theme or locale reload, and no assertion that sending
//! a gamma request proves a visible effect on any physical output.

use std::{
    io::{self, ErrorKind},
    path::Path,
};

use niridesk_design::tr;
use niridesk_ipc::{DaemonRequest, DaemonResponse, ErrorCode, OsdPayload};
use niridesk_sys::{NightLightDocument, apps_and_store::MigratedNightLightState as State};

use super::{Queue, Reply, document::LIMIT};
use crate::{daemon::ShellCoordinator, state::BackendCommand};

#[derive(Clone, Copy)]
pub(in crate::daemon) enum NightTask {
    Reload,
    Toggle,
    Set { enabled: bool, kelvin: Option<u32> },
}

impl NightTask {
    pub(in crate::daemon) fn from_request(request: &DaemonRequest) -> Option<Self> {
        match *request {
            DaemonRequest::ReloadNightLight => Some(Self::Reload),
            DaemonRequest::SetNightLight { enabled, kelvin } => Some(Self::Set { enabled, kelvin }),
            DaemonRequest::NightLightToggle => Some(Self::Toggle),
            _ => None,
        }
    }

    fn resolve(self, mut before: State) -> State {
        match self {
            Self::Reload => (),
            Self::Toggle => before.enabled = !before.enabled,
            Self::Set { enabled, kelvin } => {
                before.enabled = enabled;
                if let Some(k) = kelvin {
                    before.kelvin = k.clamp(2500, 6500) as u16;
                }
            }
        }
        before
    }

    fn execute(self, root: &Path, expected: State) -> io::Result<State> {
        let source = NightLightDocument::open_in(root)?;
        let now = source.values();
        let committed = match self {
            Self::Reload => source,
            // The worker is FIFO. A second toggle must see the first write
            // even if its GTK completion has not run yet.
            Self::Toggle => source.set(Some(!now.enabled), None)?,
            Self::Set { enabled, kelvin } => {
                let next = self.resolve(expected);
                if (now.enabled != expected.enabled && now.enabled != enabled)
                    || (kelvin.is_some()
                        && now.kelvin != expected.kelvin
                        && now.kelvin != next.kelvin)
                {
                    return Err(ErrorKind::AlreadyExists.into());
                }
                source.set(Some(enabled), kelvin.map(|_| next.kelvin))?
            }
        };
        committed.check_current()?;
        Ok(committed.values())
    }
}

impl Queue {
    // Only a confirmed projection can supersede earlier results. A failed
    // successor must not hide a prior successful save from the UI.
    pub(super) fn accept_night(&mut self, ticket: u64) -> bool {
        if self.applied_night >= ticket {
            return false;
        }
        self.applied_night = ticket;
        true
    }
}

fn response(next: State) -> DaemonResponse {
    // Existing CLI and diagnostic clients consume this protocol-1 grammar.
    DaemonResponse::Ack {
        message: format!("night_light={} kelvin={}", next.enabled, next.kelvin),
    }
}

impl ShellCoordinator {
    fn night_state(&self) -> State {
        State {
            enabled: self.model.night_light_enabled,
            kelvin: self.model.night_light_kelvin.clamp(2500, 6500) as u16,
            ..self.model.user_state.night_light
        }
    }

    fn project_night(&mut self, state: State, notify: bool) {
        self.model.user_state.night_light = state;
        self.model.night_light_enabled = state.enabled;
        self.model.night_light_kelvin = u32::from(state.kelvin);
        if self.is_quick_deck_open() {
            self.quick_deck.sync_from_model(&self.model);
        } else {
            self.quick_deck_dirty = true;
        }
        if !self.model.ephemeral {
            self.backend.send(BackendCommand::SetNightLight {
                enabled: state.enabled,
                kelvin: u32::from(state.kelvin),
            });
        }
        if notify {
            let locale = self.model.locale();
            let label = if state.enabled {
                format!(
                    "{} {} K",
                    tr(locale, "夜灯设置", "Night Light setting"),
                    state.kelvin
                )
            } else {
                tr(locale, "夜灯设置已关闭", "Night Light setting off").to_owned()
            };
            self.present_osd(&OsdPayload::Custom {
                icon: "weather-clear-night-symbolic".into(),
                label,
                progress: None,
            });
        }
    }

    pub(in crate::daemon) fn queue_night(&mut self, task: NightTask, reply: Reply) {
        self.submit_night(task, reply, false);
    }

    /// The compound mode dispatcher uses the live projection synchronously.
    /// Keep only this explicitly requested preview path optimistic. It never
    /// sends a success reply on behalf of a storage worker.
    pub(in crate::daemon) fn preview_night_for_mode(&mut self, enabled: bool, kelvin: Option<u32>) {
        self.submit_night(NightTask::Set { enabled, kelvin }, Reply::default(), true);
    }

    fn submit_night(&mut self, task: NightTask, reply: Reply, preview: bool) {
        let expected = self.night_state();
        let notify = matches!(task, NightTask::Toggle) && reply.0.is_none();
        if self.model.ephemeral {
            if matches!(task, NightTask::Reload) {
                reply.rejected();
            } else {
                let next = task.resolve(expected);
                self.project_night(next, notify);
                reply.finish(response(next));
            }
            return;
        }

        let ticket = self.preferences.night.advance();
        if preview {
            self.preferences.accept_night(ticket);
            self.project_night(task.resolve(expected), false);
        }
        let queued = self.model.store.port.submit(
            LIMIT * 2,
            move |_| task.execute(&niridesk_sys::state_root_dir(), expected),
            move |coord, result| {
                let mut guard = coord.borrow_mut();
                if guard.model.ephemeral {
                    reply.rejected();
                    return;
                }
                let next = match result {
                    Ok(next) => next,
                    Err(error) => {
                        let loc = guard.model.locale();
                        let message = match error.kind() {
                            ErrorKind::AlreadyExists => tr(
                                loc,
                                "夜灯设置已变化，请重新读取。",
                                "Night Light settings changed. Refresh them first.",
                            ),
                            _ => tr(
                                loc,
                                "无法核实夜灯设置。",
                                "Could not verify Night Light settings.",
                            ),
                        };
                        if reply.0.is_none() {
                            guard.storage_warning(
                                "未能核实夜灯设置，请重新读取。",
                                "Could not verify Night Light settings. Refresh them first.",
                            );
                        }
                        reply.finish(DaemonResponse::Error {
                            code: ErrorCode::SubsystemUnavailable,
                            message: message.into(),
                        });
                        return;
                    }
                };
                if preview {
                    if guard.preferences.night.current(ticket) && guard.night_state() != next {
                        guard.project_night(next, false);
                    }
                } else if guard.preferences.accept_night(ticket) {
                    guard.project_night(next, notify);
                } else {
                    reply.rejected();
                    return;
                }
                reply.finish(response(next));
            },
        );
        if !queued {
            self.storage_warning(
                "存储繁忙，夜灯设置未保存。",
                "Storage is busy. Night Light settings were not saved.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_sys::fs_safe::sockets::SocketWorkspace;
    use std::fs;

    #[test]
    fn reload_is_read_only_when_missing_and_preserves_a_studio_receipt() {
        let dir = SocketWorkspace::new().unwrap();
        let empty = State::default();
        let load = || NightTask::Reload.execute(&dir, empty).unwrap();
        assert_eq!(load(), empty);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let original = r#"{"enabled":false,"extra":"keep","schedule":true,"start_hour":18}"#;
        fs::write(dir.join("night-light.json"), original).unwrap();
        let edit = NightLightDocument::open_in(&dir)
            .unwrap()
            .set(Some(true), Some(2900))
            .unwrap();
        let receipt = dir.join("preference-history/night-light.json/latest.json");
        let bytes = fs::read(&receipt).unwrap();
        assert_eq!(load(), edit.values());
        assert_eq!(fs::read(receipt).unwrap(), bytes);
        edit.undo().unwrap();
        assert_eq!(
            fs::read_to_string(dir.join("night-light.json")).unwrap(),
            original
        );
        assert!(!dir.join("appearance.json").exists());
    }

    #[test]
    fn fifo_toggle_reads_latest_and_stale_colour_change_cannot_overwrite_an_edit() {
        let dir = SocketWorkspace::new().unwrap();
        let path = dir.join("night-light.json");
        fs::write(&path, r#"{"schedule":true,"extra":"keep","kelvin":3400}"#).unwrap();
        let before = NightLightDocument::open_in(&dir).unwrap().values();
        let first = NightTask::Toggle.execute(&dir, before).unwrap();
        let last = NightTask::Toggle.execute(&dir, before).unwrap();
        assert!(first.enabled);
        assert_eq!(last, before);
        let change = |k| NightTask::Set {
            enabled: true,
            kelvin: Some(k),
        };
        let active = change(9999).execute(&dir, before).unwrap();
        assert_eq!(active.kelvin, 6500);
        assert_eq!(
            change(3800).execute(&dir, before).unwrap_err().kind(),
            ErrorKind::AlreadyExists
        );
        let latest = NightTask::Set {
            enabled: false,
            kelvin: None,
        }
        .execute(&dir, active)
        .unwrap();
        assert!(latest.schedule && !latest.enabled);
        assert_eq!(latest.kelvin, 6500);
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains(r#""extra":"keep""#)
        );
        assert!(
            matches!(response(latest),DaemonResponse::Ack{message} if message=="night_light=false kelvin=6500")
        );
        fs::write(&path, "[]").unwrap();
        assert!(NightTask::Toggle.execute(&dir, latest).is_err());
        assert!(NightTask::Reload.execute(&dir, latest).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "[]");
    }

    #[test]
    fn a_failed_successor_does_not_hide_a_successful_save_or_revive_earlier_work() {
        let mut state = Queue::default();
        let first = state.night.advance();
        let second = state.night.advance();
        assert!(state.accept_night(first));
        assert!(state.accept_night(second));
        assert!(!state.accept_night(first));
        assert!(!state.accept_night(second));
    }
}
