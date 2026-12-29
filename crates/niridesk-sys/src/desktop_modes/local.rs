//! Domain observations and local edits only. The scene cannot parse or
//! overwrite a whole settings file, apply a power profile, or rebroadcast
//! preferences. A corrupt optional document removes just that operation.

use super::{SceneLive, changed, journal::Entry};
use crate::{AppearanceDocument, NightLightDocument, dbus_services::PerformanceDocument};
use niridesk_ipc::{SceneNight, ScenePart, ScenePower, SceneSettings};
use serde_json::Value;
use std::{io, path::Path};

pub(super) struct Local {
    appearance: Option<AppearanceDocument>,
    night: Option<NightLightDocument>,
    power: Option<PerformanceDocument>,
}

impl Local {
    pub fn read(root: &Path) -> Self {
        Self {
            appearance: AppearanceDocument::open_in(root).ok(),
            night: NightLightDocument::open_in(root).ok(),
            power: PerformanceDocument::open_in(root).ok(),
        }
    }

    pub fn observe(&self, live: Option<SceneLive>) -> SceneSettings {
        let telemetry = self
            .appearance
            .as_ref()
            .map(|d| d.values().rail_show_telemetry);
        let night = self.night.as_ref().map(|d| {
            let s = d.values();
            SceneNight {
                enabled: s.enabled,
                kelvin: s.kelvin,
            }
        });
        let power = self.power.as_ref().and_then(|doc| {
            let saved = doc.saved();
            let profile = if let Some(live) = live {
                let perf = live.performance?;
                let status = perf.power?;
                if perf.saved != saved || perf.temporary_game || status.held_elsewhere {
                    return None;
                }
                Some(status.active)
            } else {
                None
            };
            Some(ScenePower { saved, profile })
        });
        SceneSettings {
            quiet: live.map(|l| l.quiet),
            rail: live.map(|l| l.rail),
            telemetry: telemetry.filter(|&v| live.is_none_or(|l| l.telemetry == v)),
            night: night.filter(|&n| live.is_none_or(|l| l.night == n)),
            awake: live.and_then(|l| l.awake),
            power,
        }
    }

    pub fn check(&self, part: ScenePart) -> io::Result<()> {
        match part {
            ScenePart::Telemetry => self
                .appearance
                .as_ref()
                .ok_or_else(changed)?
                .check_current(),
            ScenePart::Night => self.night.as_ref().ok_or_else(changed)?.check_current(),
            ScenePart::Performance => self.power.as_ref().ok_or_else(changed)?.check_current(),
            _ => Ok(()),
        }
    }

    pub fn receipt(&self, part: ScenePart) -> Option<[u8; 32]> {
        match part {
            ScenePart::Telemetry => self.appearance.as_ref().map(AppearanceDocument::revision),
            ScenePart::Night => self.night.as_ref().map(NightLightDocument::revision),
            ScenePart::Performance => self.power.as_ref().map(PerformanceDocument::revision),
            _ => None,
        }
    }

    pub fn reversible(&self, part: ScenePart, entry: Entry, live: Option<SceneLive>) -> bool {
        let stamp = entry.receipt[part as usize];
        let same_session = live.is_some_and(|l| Some(l.session) == entry.session);
        match part {
            ScenePart::Quiet => {
                same_session && live.is_some_and(|s| s.quiet_generation == entry.quiet_generation)
            }
            ScenePart::Rail => {
                same_session && live.is_some_and(|s| s.rail_generation == entry.rail_generation)
            }
            ScenePart::Awake => same_session,
            ScenePart::Telemetry => {
                self.receipt(part) == stamp
                    && self
                        .appearance
                        .as_ref()
                        .and_then(AppearanceDocument::telemetry_undo)
                        == entry.before.telemetry
            }
            ScenePart::Night => {
                self.receipt(part) == stamp
                    && self
                        .night
                        .as_ref()
                        .and_then(NightLightDocument::undo_preview)
                        .map(|n| SceneNight {
                            enabled: n.enabled,
                            kelvin: n.kelvin,
                        })
                        == entry.before.night
            }
            ScenePart::Performance => {
                let Some(prior) = entry.before.power else {
                    return false;
                };
                if entry.session.is_none() {
                    // An offline save has no claim on any power service. Once
                    // Shell is running its own Undo may restore the document
                    // only if no live profile reversal is attached.
                    return self.receipt(part) == stamp
                        && self
                            .power
                            .as_ref()
                            .and_then(PerformanceDocument::undo_saved)
                            == Some(prior.saved)
                        && live.is_none_or(|l| {
                            l.performance.and_then(|p| p.undo).is_some_and(|u| {
                                u.saved == prior.saved && u.restore_power.is_none()
                            })
                        });
                }
                let Some(view) = live.and_then(|l| l.performance) else {
                    return false;
                };
                let Some(undo) = view.undo else { return false };
                same_session
                    && Some(view.revision) == stamp
                    && undo.saved == prior.saved
                    && undo.restore_power.or_else(|| view.power.map(|p| p.active)) == prior.profile
            }
        }
    }

    pub fn write(
        &mut self,
        part: ScenePart,
        target: SceneSettings,
        undo: bool,
    ) -> io::Result<[u8; 32]> {
        self.check(part)?;
        match part {
            ScenePart::Telemetry => {
                let doc = self.appearance.as_ref().ok_or_else(changed)?;
                let next = if undo {
                    doc.undo()?
                } else {
                    doc.compare_fields(&[(
                        "rail_show_telemetry",
                        &Value::Bool(doc.values().rail_show_telemetry),
                        &Value::Bool(target.telemetry.ok_or_else(changed)?),
                    )])?
                };
                self.appearance = Some(next);
            }
            ScenePart::Night => {
                let doc = self.night.as_ref().ok_or_else(changed)?;
                let n = target.night.ok_or_else(changed)?;
                self.night = Some(if undo {
                    doc.undo()?
                } else {
                    doc.set(Some(n.enabled), Some(n.kelvin))?
                });
            }
            ScenePart::Performance => {
                let doc = self.power.as_ref().ok_or_else(changed)?;
                let p = target
                    .power
                    .filter(|p| p.profile.is_none())
                    .ok_or_else(changed)?
                    .saved;
                self.power = Some(if undo {
                    doc.undo()?
                } else {
                    doc.set(Some(p.mode), Some(p.auto_enabled))?
                });
            }
            _ => return Err(changed()),
        }
        if !self.observe(None).agrees(target, part) {
            return Err(changed());
        }
        self.receipt(part).ok_or_else(changed)
    }
}
