//! Export-only data model. Construct every field anew so a newly added
//! local diagnostic, error message, renamed file or arbitrary IPC value
//! can never enter an archive or its JSON receipt via a blanket serialize.
//! This module does no probing, file access, or string substitution.

use serde::Serialize;

use super::checks::{normalize_active_state, normalize_niri_status, synthesize_checks};
use super::collect::TRACKED_USER_UNITS;
use super::types::{CheckSeverity, DoctorCheck, DoctorReport};

/// A successful empty read may also mean there is no visible user journal.
/// Calling that a clean bill of health would conceal a missing data source.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Journal {
    Skipped,
    Unavailable,
    NoVisibleEntries,
    Counted {
        limit: usize,
        emergency: u16,
        alert: u16,
        critical: u16,
        error: u16,
        warning: u16,
    },
}

impl Journal {
    pub(super) fn parse(raw: &str, limit: usize) -> Self {
        if !(1..=500).contains(&limit) || raw.len() > limit * 2 {
            return Self::Unavailable;
        }
        if raw.is_empty() {
            return Self::NoVisibleEntries;
        }
        let mut counts = [0u16; 5];
        for pair in raw.as_bytes().chunks(2) {
            let [digit @ b'0'..=b'4', b'\n'] = pair else {
                return Self::Unavailable;
            };
            counts[usize::from(*digit - b'0')] += 1;
        }
        let [emergency, alert, critical, error, warning] = counts;
        Self::Counted {
            limit,
            emergency,
            alert,
            critical,
            error,
            warning,
        }
    }

    pub(super) fn total(self) -> Option<usize> {
        match self {
            Self::Counted {
                emergency,
                alert,
                critical,
                error,
                warning,
                ..
            } => Some(
                [emergency, alert, critical, error, warning]
                    .into_iter()
                    .map(usize::from)
                    .sum(),
            ),
            _ => None,
        }
    }
}

#[derive(Serialize)]
pub(super) struct Topology {
    pub kernel_series: Option<String>,
    pub total_memory_gib: Option<u64>,
    pub zram_active: bool,
    pub gpu_count: usize,
    pub suspended_gpus: usize,
    pub sampled_gpus: usize,
}

#[derive(Serialize)]
pub(super) struct Unit {
    pub id: &'static str,
    pub active_state: &'static str,
    pub restarts: u32,
}

#[derive(Serialize)]
pub(super) struct Probe {
    pub reachable: bool,
    pub ipc_rtt_us: Option<u64>,
}

#[derive(Serialize)]
pub(super) struct Stage {
    #[serde(flatten)]
    pub connection: Probe,
    pub main_device_matches: Option<bool>,
    pub swap_interval: Option<i32>,
    pub output_count: Option<usize>,
}

#[derive(Serialize)]
pub(super) struct Session {
    pub wayland_display_set: bool,
    pub niri_socket_set: bool,
}

#[derive(Serialize)]
pub(super) struct Summary {
    pub version: &'static str,
    pub topology: Topology,
    pub niri_validate: &'static str,
    pub units: Vec<Unit>,
    pub shell: Probe,
    pub stage: Stage,
    pub env_audit: Session,
    pub journal: Journal,
    pub checks: Vec<DoctorCheck>,
    pub redactions_applied: usize,
}

fn series(release: &str) -> Option<String> {
    let mut fields = release.split(['.', '-']);
    let major: u16 = fields.next()?.parse().ok()?;
    let minor: u16 = fields.next()?.parse().ok()?;
    Some(format!("{major}.{minor}"))
}

impl Summary {
    /// The public library also accepts caller-built DoctorReport instances.
    /// Recompute checks with fixed labels and bounded states. In particular,
    /// neither the caller's supplied checks nor their journal text is trusted.
    pub(super) fn project(report: &DoctorReport, journal: Journal) -> Self {
        let topo = &report.topology;
        let shell = &report.shell;
        let stage = &report.stage;
        let env = &report.env_audit;
        let validation = &report.niri_validate;
        let mut checks = synthesize_checks(
            topo,
            validation,
            &report.units,
            shell,
            stage,
            env,
            journal.total().unwrap_or(0),
        );
        let units: Vec<Unit> = TRACKED_USER_UNITS
            .iter()
            .filter_map(|&id| {
                let mut candidates = report.units.iter().filter(|item| item.id == id);
                let item = candidates.next()?;
                candidates.next().is_none().then(|| Unit {
                    id,
                    active_state: normalize_active_state(&item.active_state),
                    restarts: item.n_restarts,
                })
            })
            .collect();
        let session = Session {
            wayland_display_set: env
                .vars
                .get("WAYLAND_DISPLAY")
                .is_some_and(|v| !v.trim().is_empty()),
            niri_socket_set: env.niri_socket_set,
        };
        // The fuller local diagnostic has no 'skipped' severity. Omit that
        // check from the export and keep the explicit state in the manifest.
        if journal.total().is_none() {
            checks.retain(|item| item.id != "journal-warnings");
        }
        for check in &mut checks {
            let missing = match check.id.as_str() {
                "systemd-shell" => !units.iter().any(|unit| unit.id == "niridesk-shell.service"),
                "screencast-portal" => !units.iter().any(|unit| {
                    matches!(
                        unit.id,
                        "xdg-desktop-portal-gnome.service" | "xdg-desktop-portal-wlr.service"
                    )
                }),
                "wayland-session" => !session.wayland_display_set || !session.niri_socket_set,
                _ => false,
            };
            if missing {
                check.severity = CheckSeverity::Warn;
                check.detail = "unknown".into();
            }
        }
        // Keep the legacy receipt counter for consumers. An entire omitted
        // text field counts once, independent of its contents or line count.
        let omitted = [
            !validation.config_path.is_empty(),
            !validation.output.is_empty(),
            !report.journal_digest.is_empty(),
            shell.error.is_some(),
            stage.error.is_some(),
        ]
        .into_iter()
        .filter(|v| *v)
        .count();
        Self {
            version: env!("CARGO_PKG_VERSION"),
            topology: Topology {
                kernel_series: series(&topo.kernel_release),
                total_memory_gib: (topo.mem_total_mib > 0)
                    .then(|| topo.mem_total_mib.div_ceil(1024)),
                zram_active: topo.zram_active,
                gpu_count: topo.gpus.len(),
                suspended_gpus: topo
                    .gpus
                    .iter()
                    .filter(|gpu| gpu.runtime_status == "suspended")
                    .count(),
                sampled_gpus: topo
                    .gpus
                    .iter()
                    .filter(|gpu| gpu.connected_connectors.is_some())
                    .count(),
            },
            niri_validate: normalize_niri_status(&validation.status),
            units,
            shell: Probe {
                reachable: shell.reachable,
                ipc_rtt_us: shell.ipc_rtt_us,
            },
            stage: Stage {
                connection: Probe {
                    reachable: stage.reachable,
                    ipc_rtt_us: stage.ipc_rtt_us,
                },
                main_device_matches: stage.main_device_matches,
                swap_interval: stage.swap_interval,
                output_count: stage.reachable.then_some(stage.outputs.len()),
            },
            env_audit: session,
            journal,
            checks,
            redactions_applied: report.redactions_applied.saturating_add(omitted),
        }
    }

    pub(super) fn from_local(report: &DoctorReport) -> Self {
        // Local text can span multiple lines per event and can contain stderr.
        // It cannot be used to reconstruct event counts even after redaction.
        Self::project(
            report,
            if report.journal_included {
                Journal::Unavailable
            } else {
                Journal::Skipped
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_complete_priorities_and_keep_empty_distinct() {
        assert_eq!(Journal::parse("", 10), Journal::NoVisibleEntries);
        assert_eq!(
            Journal::parse("0\n1\n3\n4\n4\n", 5),
            Journal::Counted {
                limit: 5,
                emergency: 1,
                alert: 1,
                critical: 0,
                error: 1,
                warning: 2,
            }
        );
        assert_eq!(Journal::parse(&"4\n".repeat(500), 500).total(), Some(500));
        for (line, limit) in [
            ("5\n", 1),
            ("2", 2),
            ("4\n\n", 2),
            ("2\n3\n", 1),
            ("denied\n", 120),
            ("1\r\n", 2),
            ("2\n", 501),
            ("", 0),
        ] {
            assert_eq!(Journal::parse(line, limit), Journal::Unavailable);
        }
    }
}
