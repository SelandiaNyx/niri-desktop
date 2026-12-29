//! Read-only discovery. No process name, PATH entry, tunnel IP or retained
//! command text can decide whether a service is installed or safe to edit.
//! A service can be active with a disabled startup policy and vice versa.

use niridesk_config::services::Snapshot;
use std::collections::BTreeMap;
use std::time::Duration;

use super::{
    RemoteChange, RemoteField, RemoteIssue, RemotePanel, RemoteServiceKind, RemoteStatus,
    RemoteValue::{self, *},
    Setting, safety,
};
use crate::systemd_ctrl::{
    ServiceError, observe_package_service, read_systemctl, review_remote_action, review_remote_undo,
};

const PORTAL: &str = "xdg-desktop-portal.service";
const INSPECT: &str = "--property=Id,LoadState,ActiveState,SubState,UnitFileState,DropInPaths,TriggeredBy,NeedDaemonReload,Job";

pub(super) fn fields(raw: &str) -> Option<BTreeMap<&str, &str>> {
    let mut data = BTreeMap::new();
    for line in raw.lines().filter(|line| !line.is_empty()) {
        let (name, value) = line.split_once('=')?;
        if name.is_empty()
            || line.chars().any(char::is_control)
            || data.insert(name, value).is_some()
        {
            return None;
        }
    }
    Some(data)
}

fn running(active: &str, sub_state: &str) -> RemoteValue {
    match (active, sub_state) {
        ("active", "running") => On,
        ("inactive", "dead") => Off,
        _ => Unknown,
    }
}

fn startup(state: &str) -> RemoteValue {
    match state {
        "enabled" => On,
        "disabled" => Off,
        _ => Unknown,
    }
}

#[derive(Clone, Debug)]
pub(super) struct Preview {
    pub running: RemoteValue,
    pub startup: RemoteValue,
    pub issue: Option<RemoteIssue>,
}

impl Preview {
    fn unavailable(issue: RemoteIssue) -> Self {
        Self {
            running: Unknown,
            startup: Unknown,
            issue: Some(issue),
        }
    }

    pub(super) fn parse(name: &str, raw: &str) -> Option<Self> {
        let map = fields(raw)?;
        let get = |key: &str| map.get(key).copied();
        if get("Id")? != name {
            return None;
        }
        let running = running(get("ActiveState")?, get("SubState")?);
        let startup = startup(get("UnitFileState")?);
        let issue = match get("LoadState")? {
            "not-found" if running == Off => {
                return Some(Self {
                    running: Missing,
                    startup: Missing,
                    issue: Some(RemoteIssue::Missing),
                });
            }
            "masked" => Some(ServiceError::Masked.into()),
            "loaded" if !get("DropInPaths")?.is_empty() => Some(RemoteIssue::Custom),
            "loaded" if !get("TriggeredBy")?.is_empty() => Some(RemoteIssue::Activation),
            "loaded" if get("NeedDaemonReload")? != "no" => Some(ServiceError::Reload.into()),
            "loaded" if !get("Job")?.is_empty() => Some(ServiceError::Busy.into()),
            "loaded" if running != Unknown => None,
            _ => Some(RemoteIssue::Unknown),
        };
        Some(Self {
            running,
            startup,
            issue,
        })
    }

    async fn read(name: &'static str, user: bool) -> Self {
        let raw = read_systemctl(user, &["show", "--all", INSPECT, "--", name], 16384).await;
        match raw {
            Ok(raw) => {
                Self::parse(name, &raw).unwrap_or_else(|| Self::unavailable(RemoteIssue::Unknown))
            }
            Err(error) => Self::unavailable(error.into()),
        }
    }
}

impl RemoteStatus {
    fn denied(
        kind: RemoteServiceKind,
        running: RemoteValue,
        startup: RemoteValue,
        issue: RemoteIssue,
    ) -> Self {
        let setting = |value| Setting {
            value,
            next: Err(issue.clone()),
        };
        Self {
            kind,
            running: setting(running),
            startup: setting(startup),
            restore: None,
        }
    }

    pub(super) fn assessed(
        kind: RemoteServiceKind,
        preview: Preview,
        mut before: Snapshot,
        startup_issue: Option<ServiceError>,
    ) -> Self {
        if running(&before.status.active, &before.status.sub_state) != preview.running
            || startup(&before.status.enablement) != preview.startup
        {
            return Self::denied(kind, Unknown, Unknown, ServiceError::Changed.into());
        }
        let review = |field: RemoteField, value: RemoteValue, view: Snapshot| {
            let enabled = value.next().ok_or(RemoteIssue::Unknown)?;
            let plan = review_remote_action(kind, field.action(enabled), view)?;
            Ok(RemoteChange {
                kind,
                field,
                enabled,
                plan,
            })
        };
        let startup = Setting {
            value: preview.startup,
            next: match startup_issue {
                Some(error) => Err(error.into()),
                None => review(RemoteField::Startup, preview.startup, before.clone()),
            },
        };
        // Live reviews never claim authority over install links. Their exact
        // snapshot still includes UnitFileState, and is re-read by both peers.
        before.install = None;
        let running = Setting {
            value: preview.running,
            next: review(RemoteField::Running, preview.running, before),
        };
        Self {
            kind,
            running,
            startup,
            restore: None,
        }
    }

    async fn inspect(kind: RemoteServiceKind) -> Self {
        let unit = kind.unit_name();
        let preview = Preview::read(unit, false).await;
        if let Some(issue) = preview.issue {
            return Self::denied(kind, preview.running, preview.startup, issue);
        }
        let observe = |permanent| observe_package_service(unit, kind.package(), permanent);
        let (before, issue) = match observe(true).await {
            Ok(info) => (info.snapshot, None),
            // A non-standard install section need not block a safe,
            // independently confirmed runtime action.
            Err(error) => match observe(false).await {
                Ok(info) => (info.snapshot, Some(error)),
                Err(error) => {
                    return Self::denied(kind, preview.running, preview.startup, error.into());
                }
            },
        };
        let mut status = Self::assessed(kind, preview, before.clone(), issue);
        if let Ok(next) = &status.startup.next {
            let receipt =
                tokio::task::spawn_blocking(move || review_remote_undo(kind, &before)).await;
            if let Ok(Ok(plan)) = receipt
                && plan.same_remote_review(&next.plan)
            {
                status.restore = Some(RemoteChange {
                    plan,
                    ..next.clone()
                });
            }
        }
        status
    }

    async fn read(kind: RemoteServiceKind) -> Self {
        tokio::time::timeout(Duration::from_secs(8), Self::inspect(kind))
            .await
            .unwrap_or_else(|_| Self::denied(kind, Unknown, Unknown, ServiceError::Timeout.into()))
    }

    pub(super) fn restrict(
        &mut self,
        local: &Result<safety::Evidence, RemoteIssue>,
        quiet: &Result<(), RemoteIssue>,
    ) {
        for setting in [&mut self.running, &mut self.startup] {
            if let Ok(change) = &setting.next {
                let stop = change.field == RemoteField::Running && !change.enabled;
                if let Some(issue) = local
                    .as_ref()
                    .err()
                    .or_else(|| if stop { quiet.as_ref().err() } else { None })
                {
                    setting.next = Err(issue.clone());
                }
            }
        }
        if self.startup.next.is_err() {
            self.restore = None;
        }
    }
}

impl RemotePanel {
    /// Only called on a mapped remote card or an explicit refresh. An
    /// unreadable optional portal cannot affect either system service.
    pub async fn read() -> Self {
        let [first, second] = RemoteServiceKind::ALL;
        let (first, second, portal) = tokio::join!(
            RemoteStatus::read(first),
            RemoteStatus::read(second),
            Preview::read(PORTAL, true)
        );
        let mut services = [first, second];
        if services
            .iter()
            .any(|s| s.running.next.is_ok() || s.startup.next.is_ok())
        {
            let stop = services
                .iter()
                .any(|s| s.running.next.is_ok() && s.running.value == On);
            let ssh = services
                .iter()
                .any(|s| s.kind == RemoteServiceKind::Sshd && s.running.value == On);
            let (local, quiet) = tokio::join!(safety::local(), safety::quiet(stop, ssh));
            for service in &mut services {
                service.restrict(&local, &quiet);
            }
        }
        Self {
            services,
            portal: portal.running,
            agent_configured: std::env::var_os("SSH_AUTH_SOCK").is_some_and(|p| !p.is_empty()),
        }
    }
}
