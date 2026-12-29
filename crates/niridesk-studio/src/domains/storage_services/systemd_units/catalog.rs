//! Background assembly and local filtering for all three service views. No GTK objects
//! cross threads. Every row owns the original name and scope, independent of search text
//! or human-readable translations. Pagination never limits discovery or verification.

use std::collections::{BTreeMap, BTreeSet};

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    ServiceCatalog, ServiceEntry, ServiceError, SystemdServiceInfo, SystemdTimerInfo, TimerScope,
    is_valid_systemd_unit_name, list_service_catalog, list_timer_schedules,
};

use crate::domains::sanitize::sanitize_single_line;
use crate::i18n_helpers::{localize_systemd_description, localize_systemd_unit_label};

pub(super) const PAGE_SIZE: usize = 16;

#[derive(Clone)]
pub(super) enum Source {
    Services,
    Timers,
    Package {
        name: String,
        units: BTreeSet<(String, bool)>,
    },
}

impl Source {
    pub fn package(&self) -> Option<&str> {
        if let Self::Package { name, .. } = self {
            Some(name)
        } else {
            None
        }
    }

    pub fn has_scope(&self, user: bool) -> bool {
        match self {
            Self::Package { units, .. } => units.iter().any(|(_, scope)| *scope == user),
            _ => true,
        }
    }

    fn includes(&self, unit: &str, user: bool) -> bool {
        match self {
            Self::Services => unit.ends_with(".service"),
            Self::Timers => unit.ends_with(".timer"),
            Self::Package { units, .. } => units.contains(&(unit.to_string(), user)),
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
        let mut schedules: BTreeMap<_, _> = schedules
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.scope.is_user() == user)
            .map(|s| (s.unit.clone(), s))
            .collect();
        let mut rows: Vec<_> = catalog
            .entries
            .into_iter()
            .filter(|e| e.service.user_scope == user && source.includes(&e.service.unit, user))
            .map(|entry| {
                let schedule = schedules.remove(&entry.service.unit);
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
    let (catalog, schedules) = if matches!(source, Source::Timers) {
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
    Ok(Inventory::build(catalog, &source, user, schedules, loc))
}

pub(super) fn page_bounds(matches: usize, requested: usize) -> (usize, usize) {
    let pages = matches.div_ceil(PAGE_SIZE).max(1);
    (requested.min(pages - 1), pages)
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
        let source = Source::Package {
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
