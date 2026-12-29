//! Background assembly and local filtering for all three service views. No GTK objects
//! cross threads. Every row owns the original name and scope, independent of search text
//! or human-readable translations. Pagination never limits discovery or verification.

use std::collections::BTreeMap;

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    DesktopServiceScope, ServiceCatalog, ServiceEntry, ServiceError, SystemdServiceInfo,
    SystemdTimerInfo, TimerScope, is_valid_systemd_unit_name, list_service_catalog,
    list_timer_schedules,
};

use crate::domains::sanitize::sanitize_single_line;
use crate::i18n_helpers::{localize_systemd_description, localize_systemd_unit_label};

pub(super) const PAGE_SIZE: usize = 16;

#[derive(Clone)]
pub(super) enum Source {
    Services,
    Timers,
    Package(DesktopServiceScope),
    // A layout fixture cannot obtain a live package authority.
    #[cfg(test)]
    Preview {
        name: String,
        units: Vec<(String, bool)>,
    },
}

impl Source {
    pub fn package(&self) -> Option<&str> {
        match self {
            Self::Package(scope) => Some(scope.package()),
            #[cfg(test)]
            Self::Preview { name, .. } => Some(name),
            _ => None,
        }
    }

    fn files(&self) -> &[(String, bool)] {
        match self {
            Self::Package(scope) => scope.units(),
            #[cfg(test)]
            Self::Preview { units, .. } => units,
            _ => &[],
        }
    }

    pub fn has_scope(&self, user: bool) -> bool {
        self.package().is_none() || self.files().iter().any(|(_, scope)| *scope == user)
    }

    fn schedules(&self, user: bool) -> bool {
        matches!(self, Self::Timers)
            || self
                .files()
                .iter()
                .any(|(name, scope)| *scope == user && name.ends_with(".timer"))
    }

    fn includes(&self, unit: &str, user: bool) -> bool {
        match self {
            Self::Services => unit.ends_with(".service"),
            Self::Timers => unit.ends_with(".timer"),
            _ => self
                .files()
                .binary_search_by(|(name, scope)| (name.as_str(), *scope).cmp(&(unit, user)))
                .is_ok(),
        }
    }
}

pub(super) struct Row {
    pub item: ServiceEntry,
    pub title: String,
    pub description: String,
    pub schedule: Option<SystemdTimerInfo>,
    search: String,
}

impl Row {
    fn new(item: ServiceEntry, schedule: Option<SystemdTimerInfo>, loc: UiLocale) -> Self {
        let svc = &item.service;
        let title = sanitize_single_line(&localize_systemd_unit_label(&svc.unit, loc), 255);
        let description = if svc.unit.contains("@.") {
            tr(
                loc,
                "模板。搜索完整实例名即可单独管理。",
                "Template. Search for a full instance name to manage it.",
            )
            .to_owned()
        } else {
            sanitize_single_line(
                &localize_systemd_description(&svc.unit, &svc.description, loc),
                160,
            )
        };
        let description =
            if svc.unit.ends_with(".timer") && schedule.is_none() && !svc.unit.contains("@.") {
                let note = tr(loc, "未报告日程", "No schedule reported");
                if description.is_empty() {
                    note.to_owned()
                } else {
                    format!("{description} · {note}")
                }
            } else {
                description
            };
        let activation = schedule
            .as_ref()
            .map_or("", |timer| timer.activates.as_str());
        let search = format!(
            "{}\n{}\n{title}\n{description}\n{activation}",
            svc.unit, svc.description
        )
        .to_lowercase();
        Self {
            item,
            title,
            description,
            schedule,
            search,
        }
    }
}

#[derive(Default)]
pub(super) struct Inventory {
    pub rows: Vec<Row>,
    pub last_change: Option<String>,
    pub warning: Option<&'static str>,
}

impl Inventory {
    pub(super) fn build(
        catalog: ServiceCatalog,
        source: &Source,
        user: bool,
        schedules: Option<Vec<SystemdTimerInfo>>,
        loc: UiLocale,
    ) -> Self {
        let warning = if !catalog.runtime_available {
            Some(tr(
                loc,
                "仅显示已安装的单元。运行状态暂不可用。",
                "Showing installed units only. Runtime status is unavailable.",
            ))
        } else if !catalog.files_available {
            Some(tr(
                loc,
                "仅显示已加载的单元。自启状态待核实。",
                "Showing loaded units only. Startup settings need verification.",
            ))
        } else if schedules.is_none() {
            Some(tr(
                loc,
                "无法读取运行时间。仍可检查定时器状态。",
                "Schedule times are unavailable. Timer states can still be inspected.",
            ))
        } else {
            None
        };
        // Conflicting rows are not evidence. Avoid displaying a target or time
        // chosen solely by output order, even when duplicate names straddle buses.
        let mut unique = BTreeMap::new();
        for schedule in schedules
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.scope.is_user() == user)
        {
            unique
                .entry(schedule.unit.clone())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(schedule));
        }
        let mut rows: Vec<_> = catalog
            .entries
            .into_iter()
            .filter(|e| e.service.user_scope == user && source.includes(&e.service.unit, user))
            .map(|entry| {
                let schedule = unique.remove(&entry.service.unit).flatten();
                Row::new(entry, schedule, loc)
            })
            .collect();
        if matches!(source, Source::Timers) {
            rows.sort_by_key(|r| {
                r.schedule
                    .as_ref()
                    .and_then(|s| s.next_unix_usec)
                    .unwrap_or(u64::MAX)
            });
        }
        // An app never inherits an undo record from a different app or the global list.
        let last_change = catalog
            .last_install_change
            .filter(|name| source.package().is_none() && source.includes(name, user));
        Self {
            rows,
            last_change,
            warning,
        }
    }

    pub fn filter(&self, query: &str) -> Vec<&Row> {
        let keyword = query.trim().to_lowercase();
        self.rows
            .iter()
            .filter(|r| keyword.is_empty() || r.search.contains(&keyword))
            .collect()
    }

    /// An installed template alone is not a valid target. Show a concrete, user-entered
    /// instance as *unconfirmed*. It must still pass the full manager/package preflight.
    pub fn instance(&self, query: &str, loc: UiLocale) -> Option<Row> {
        let name = query.trim();
        if !is_valid_systemd_unit_name(name) {
            return None;
        }
        let (base, kind) = name.rsplit_once('.')?;
        let (prefix, id) = base.split_once('@')?;
        if id.is_empty() || !matches!(kind, "service" | "timer") {
            return None;
        }
        let template = format!("{prefix}@.{kind}");
        let owner = self
            .rows
            .iter()
            .find(|row| row.item.service.unit == template)?;
        if self.rows.iter().any(|row| row.item.service.unit == name) {
            return None;
        }
        let svc = SystemdServiceInfo {
            unit: name.to_string(),
            user_scope: owner.item.service.user_scope,
            load_state: "unknown".into(),
            active_state: String::new(),
            sub_state: String::new(),
            description: String::new(),
        };
        Some(Row::new(
            ServiceEntry {
                service: svc,
                enablement: None,
            },
            None,
            loc,
        ))
    }
}

pub(super) async fn load(
    source: Source,
    user: bool,
    loc: UiLocale,
) -> Result<Inventory, ServiceError> {
    let (catalog, schedules) = if source.schedules(user) {
        let scope = if user {
            TimerScope::User
        } else {
            TimerScope::System
        };
        let (catalog, schedules) =
            tokio::join!(list_service_catalog(user), list_timer_schedules(scope));
        (catalog?, schedules.ok())
    } else {
        (list_service_catalog(user).await?, Some(Vec::new()))
    };
    let mut inventory = Inventory::build(catalog, &source, user, schedules, loc);
    if let Source::Package(scope) = &source {
        inventory.last_change = scope.last_change(user).await;
    }
    Ok(inventory)
}

pub(super) fn page_bounds(matches: usize, requested: usize) -> (usize, usize) {
    let pages = matches.div_ceil(PAGE_SIZE).max(1);
    (requested.min(pages - 1), pages)
}

#[cfg(test)]
pub(super) fn sample_schedule(unit: &str, target: &str, scope: TimerScope) -> SystemdTimerInfo {
    SystemdTimerInfo {
        unit: unit.into(),
        activates: target.into(),
        description: "Discard unused blocks".into(),
        scope,
        active_state: "active".into(),
        sub_state: "waiting".into(),
        enabled_state: "enabled".into(),
        next_unix_usec: None,
        left_usec: None,
        last_unix_usec: None,
        passed_usec: None,
        next_text: None,
        left_text: None,
        last_text: None,
        passed_text: None,
        is_protected: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, user: bool) -> ServiceEntry {
        ServiceEntry {
            service: SystemdServiceInfo {
                unit: name.to_owned(),
                user_scope: user,
                description: "Local backup".into(),
                active_state: "active".into(),
                load_state: "loaded".into(),
                sub_state: "running".into(),
            },
            enablement: Some("enabled".into()),
        }
    }

    #[test]
    fn packages_match_exact_file_and_scope_and_search_can_reach_the_last_row() {
        let source = Source::Preview {
            name: "app".into(),
            units: [("app.service".into(), true)].into(),
        };
        let catalog = ServiceCatalog {
            entries: vec![
                entry("app.service", false),
                entry("app-other.service", true),
                entry("app.service", true),
            ],
            runtime_available: true,
            files_available: true,
            last_install_change: Some("app.service".into()),
        };
        let visible = Inventory::build(catalog, &source, true, Some(vec![]), UiLocale::EnUs);
        assert_eq!(visible.rows.len(), 1);
        assert_eq!(visible.filter("BaCkUp").len(), 1);
        assert!(visible.last_change.is_none());

        let catalog = ServiceCatalog {
            entries: (0..51)
                .map(|i| entry(&format!("demo-{i}.service"), true))
                .collect(),
            runtime_available: true,
            files_available: true,
            last_install_change: None,
        };
        let visible = Inventory::build(
            catalog,
            &Source::Services,
            true,
            Some(vec![]),
            UiLocale::ZhCn,
        );
        assert_eq!(visible.filter(" DeMo-50 ").len(), 1);
        assert_eq!(page_bounds(51, 99), (3, 4));
        assert_eq!(page_bounds(0, 9), (0, 1));
    }

    #[test]
    fn package_timers_never_inherit_a_target_or_undo_from_another_scope() {
        let source = Source::Preview {
            name: "example".into(),
            units: vec![("demo.service".into(), false), ("demo.timer".into(), true)],
        };
        assert!(source.schedules(true));
        assert!(!source.schedules(false));
        assert!(!Source::Services.schedules(true));
        assert!(Source::Timers.schedules(false));
        let inventory = |schedules| {
            Inventory::build(
                ServiceCatalog {
                    entries: vec![
                        entry("demo.timer", true),
                        entry("demo.timer", false),
                        entry("other.timer", true),
                    ],
                    runtime_available: true,
                    files_available: true,
                    last_install_change: Some("demo.timer".into()),
                },
                &source,
                true,
                schedules,
                UiLocale::EnUs,
            )
        };
        let one = || sample_schedule("demo.timer", "real.job.service", TimerScope::User);
        let other = || sample_schedule("demo.timer", "system.backup.service", TimerScope::System);
        let visible = inventory(Some(vec![other(), one()]));
        assert_eq!(visible.rows.len(), 1);
        assert_eq!(visible.filter("REAL.job").len(), 1);
        assert!(visible.filter("system.backup").is_empty());
        assert!(visible.last_change.is_none());
        assert!(visible.warning.is_none());
        for schedules in [
            None,
            Some(vec![other()]),
            Some(vec![one(), one()]),
            Some(vec![one(), other(), one(), one()]),
        ] {
            let missing = inventory(schedules);
            assert!(missing.rows[0].schedule.is_none());
            assert!(missing.rows[0].description.contains("No schedule"));
            assert!(missing.filter("real.job").is_empty());
        }
    }

    #[test]
    fn only_an_exact_installed_template_generates_an_unconfirmed_instance() {
        let catalog = ServiceCatalog {
            entries: vec![
                entry("demo@.service", true),
                entry("demo@one.service", true),
            ],
            runtime_available: true,
            files_available: false,
            last_install_change: None,
        };
        let visible = Inventory::build(
            catalog,
            &Source::Services,
            true,
            Some(vec![]),
            UiLocale::EnUs,
        );
        assert!(visible.warning.is_some());
        assert!(
            visible
                .instance("demo@two.service", UiLocale::EnUs)
                .unwrap()
                .item
                .enablement
                .is_none()
        );
        for invalid in [
            "demo@one.service",
            "demo@.service",
            "other@two.service",
            "demo@*.service",
            "demo@two.timer",
        ] {
            assert!(visible.instance(invalid, UiLocale::EnUs).is_none());
        }
    }
}
