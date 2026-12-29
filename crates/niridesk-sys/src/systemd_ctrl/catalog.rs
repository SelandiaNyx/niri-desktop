//! Merge the manager's loaded units and the independent on-disk inventory.
//! Disabled units may never have run. A failed runtime query is not evidence of
//! inactivity. Only descriptions are sanitized, names are always compared byte for byte.
//! No commands are run per row or while the user is typing.

use std::collections::HashMap;

use serde_json::Value;

use super::{ServiceError, transport};
use crate::process_ctrl::sanitize_display_text;
use crate::system_ops::SystemdServiceInfo;

const MAX_LIST_BYTES: usize = 4 * 1024 * 1024;
const MAX_LIST_ENTRIES: usize = 16_384;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceEntry {
    pub service: SystemdServiceInfo,
    pub enablement: Option<String>,
}

impl ServiceEntry {
    pub fn matches(&self, keyword: &str) -> bool {
        let keyword = keyword.trim().to_lowercase();
        keyword.is_empty()
            || self.service.unit.to_lowercase().contains(&keyword)
            || self.service.description.to_lowercase().contains(&keyword)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceCatalog {
    pub entries: Vec<ServiceEntry>,
    pub runtime_available: bool,
    pub files_available: bool,
    /// Discovery never creates state files. An unreadable history only hides the shortcut.
    pub last_install_change: Option<String>,
}

pub(crate) fn inventory_name(id: &str) -> bool {
    // Read-only views support names escaped by systemd itself. A raw backslash,
    // shell glob or normalized identifier is never a valid selection.
    if !id.ends_with(".service") && !id.ends_with(".timer")
        || id.starts_with(['-', '.', '@'])
        || id.contains("..")
        || id.len() > 255
    {
        return false;
    }
    let mut bytes = id.bytes();
    while let Some(b) = bytes.next() {
        if b == b'\\' {
            if bytes.next() != Some(b'x')
                || !bytes.next().is_some_and(|c| c.is_ascii_hexdigit())
                || !bytes.next().is_some_and(|c| c.is_ascii_hexdigit())
            {
                return false;
            }
        } else if !b.is_ascii_alphanumeric() && !b"._-@:".contains(&b) {
            return false;
        }
    }
    true
}

fn rows(raw: &str) -> Result<Vec<Value>, ServiceError> {
    let data: Vec<Value> = serde_json::from_str(raw).map_err(|_| ServiceError::Incomplete)?;
    if data.len() > MAX_LIST_ENTRIES {
        return Err(ServiceError::Incomplete);
    }
    Ok(data)
}

fn state(raw: &Value) -> Option<String> {
    raw.as_str()
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 64
                && value
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        .map(str::to_owned)
}

fn parse_files(raw: &str) -> Result<HashMap<String, String>, ServiceError> {
    let data = rows(raw)?;
    let mut files = HashMap::new();
    for row in data {
        let Some(id) = row
            .get("unit_file")
            .or_else(|| row.get("unit"))
            .and_then(Value::as_str)
            .filter(|id| inventory_name(id))
        else {
            continue;
        };
        if let Some(value) = state(&row["state"]) {
            files.insert(id.to_owned(), value);
        }
    }
    Ok(files)
}

pub fn parse_unit_files_json(raw: &str) -> HashMap<String, String> {
    parse_files(raw).unwrap_or_default()
}

pub(super) fn template_name(unit: &str) -> Option<String> {
    let (base, kind) = unit.rsplit_once('.')?;
    let (prefix, instance) = base.split_once('@')?;
    (!prefix.is_empty() && !instance.is_empty()).then(|| format!("{prefix}@.{kind}"))
}

/// An enabled template may mean a *different* instance is enabled. Only a
/// structural property (no install rules) is safe to infer in the absence of an
/// explicit instance. Mutations always run is-enabled on the exact instance.
pub fn lookup_unit_enablement<'a>(
    states: &'a HashMap<String, String>,
    unit: &str,
) -> Option<&'a str> {
    if let Some(exact) = states.get(unit) {
        return Some(exact);
    }
    states
        .get(&template_name(unit)?)
        .map(String::as_str)
        .filter(|state| *state == "static")
}

fn parse_runtime(
    raw: &str,
    user_scope: bool,
) -> Result<HashMap<String, SystemdServiceInfo>, ServiceError> {
    let mut loaded = HashMap::new();
    for row in rows(raw)? {
        let Some(id) = row["unit"].as_str().filter(|id| inventory_name(id)) else {
            continue;
        };
        let text = row["description"]
            .as_str()
            .map(sanitize_display_text)
            .unwrap_or_default();
        let unit = id.to_string();
        loaded.insert(
            unit.clone(),
            SystemdServiceInfo {
                unit,
                user_scope,
                load_state: state(&row["load"]).unwrap_or_default(),
                active_state: state(&row["active"]).unwrap_or_default(),
                sub_state: state(&row["sub"]).unwrap_or_default(),
                description: text.chars().take(512).collect(),
            },
        );
    }
    Ok(loaded)
}

fn merge(
    runtime: Result<HashMap<String, SystemdServiceInfo>, ServiceError>,
    files: Result<HashMap<String, String>, ServiceError>,
    user_scope: bool,
) -> Result<ServiceCatalog, ServiceError> {
    let runtime_available = runtime.is_ok();
    let files_available = files.is_ok();
    if !files_available && let Err(error) = &runtime {
        return Err(error.clone());
    }
    let mut loaded = runtime.unwrap_or_default();
    let states = files.unwrap_or_default();
    for unit in states.keys() {
        loaded
            .entry(unit.clone())
            .or_insert_with(|| SystemdServiceInfo {
                unit: unit.clone(),
                user_scope,
                load_state: if runtime_available {
                    "unloaded"
                } else {
                    "unknown"
                }
                .to_owned(),
                active_state: String::new(),
                sub_state: String::new(),
                description: String::new(),
            });
    }
    let mut entries: Vec<_> = loaded
        .into_values()
        .map(|service| ServiceEntry {
            enablement: lookup_unit_enablement(&states, &service.unit).map(str::to_owned),
            service,
        })
        .collect();
    entries.sort_unstable_by(|a, b| {
        fn rank(entry: &ServiceEntry) -> u8 {
            match entry.service.active_state.as_str() {
                "failed" => 0,
                "active" | "reloading" => 1,
                _ => 2,
            }
        }
        (rank(a), &a.service.unit).cmp(&(rank(b), &b.service.unit))
    });
    Ok(ServiceCatalog {
        entries,
        runtime_available,
        files_available,
        last_install_change: None,
    })
}

async fn file_states(user: bool) -> Result<HashMap<String, String>, ServiceError> {
    let raw = transport::read(
        user,
        &["list-unit-files", "--type=service,timer", "--output=json"],
        MAX_LIST_BYTES,
    )
    .await?;
    parse_files(&raw)
}

pub async fn list_systemd_unit_enablement(user_scope: bool) -> HashMap<String, String> {
    file_states(user_scope).await.unwrap_or_default()
}

pub async fn list_service_catalog(user_scope: bool) -> Result<ServiceCatalog, ServiceError> {
    let (runtime, files) = tokio::join!(
        transport::read(
            user_scope,
            &[
                "list-units",
                "--type=service,timer",
                "--all",
                "--output=json"
            ],
            MAX_LIST_BYTES
        ),
        file_states(user_scope)
    );
    let mut catalog = merge(
        runtime.and_then(|raw| parse_runtime(&raw, user_scope)),
        files,
        user_scope,
    )?;
    catalog.last_install_change = super::journal::latest(user_scope)
        .ok()
        .flatten()
        .map(|r| r.target().unit);
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inventory_uses_exact_raw_ids_merges_files_and_preserves_scope() {
        let loaded = parse_runtime(
            r#"[
            {"unit":"foo.service", "description":"Test\u202e Server","active":"active"},
            {"unit":"foo.service ", "description":"impostor"},
            {"unit":"f\u202eoo.service", "description":"impostor"},
            {"unit":"sock@a.service","active":"failed"}
        ]"#,
            true,
        );
        let files = parse_files(
            r#"[
            {"unit_file":"foo.service","state":"enabled"},
            {"unit_file":"foo.service ","state":"disabled"},
            {"unit_file":"sock@.service","state":"enabled"},
            {"unit_file":"fresh.service","state":"disabled"}
        ]"#,
        );
        let result = merge(loaded, files, true).unwrap();
        let entries = result.entries;
        assert_eq!(entries.len(), 4);
        assert!(entries.iter().all(|entry| entry.service.user_scope));
        assert_eq!(entries[0].service.unit, "sock@a.service");
        assert_eq!(entries[0].enablement, None);
        assert!(entries[1].matches("test SERVER"));
        assert_eq!(entries[1].enablement.as_deref(), Some("enabled"));
        assert_eq!(entries[2].service.load_state, "unloaded");
        assert!(entries[2].matches("  FRESH  "));
    }

    #[test]
    fn offline_and_partial_inventories_are_distinct_from_an_empty_manager() {
        let files = parse_files(r#"[{"unit_file":"a.timer","state":"disabled"}]"#);
        let result = merge(Err(ServiceError::Unavailable), files, false).unwrap();
        assert!(!result.runtime_available && result.files_available);
        assert_eq!(result.entries[0].service.load_state, "unknown");
        assert!(result.entries[0].service.active_state.is_empty());
        assert!(merge(parse_runtime("not json", true), parse_files("[]x"), true).is_err());
        assert!(
            merge(parse_runtime("[]", true), parse_files("[]"), true)
                .unwrap()
                .entries
                .is_empty()
        );
    }
}
