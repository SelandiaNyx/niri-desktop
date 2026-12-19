//! App-grouped collapsible stack data model for the Notification & Calendar Drawer.
//!
//! - **Responsibility**: Groups incoming [`NotificationRow`] lists by normalized `app_name`,
//!   preserves newest-first recency ordering, tracks unread counts and max urgency per stack, and
//!   flattens groups into renderable entries honoring the caller's `expanded_groups` set.
//! - **Explicitly does NOT touch**: GTK widgets, D-Bus sockets, SQLite, or notification rules.
//! - **Fault-isolation boundary**: Pure deterministic transformation; empty app names safely fold
//!   into the `"__system__"` bucket without panicking.

use std::collections::{HashMap, HashSet};

use selandia_sys::NotificationRow;

/// Key used to group notifications whose `app_name` is empty or whitespace-only.
pub(crate) const SYSTEM_GROUP_KEY: &str = "__system__";

/// Notifications from a single application preserving newest-first ordering.
#[derive(Debug, Clone)]
pub(crate) struct NotificationGroup {
    pub key: String,
    pub display_app_name: String,
    pub items: Vec<NotificationRow>,
    pub unread_count: usize,
    pub max_urgency: u8,
}

impl NotificationGroup {
    #[inline]
    pub(crate) fn is_stack(&self) -> bool {
        self.items.len() >= 2
    }

    #[inline]
    pub(crate) fn latest_timestamp_ms(&self) -> i64 {
        self.items.first().map_or(0, |r| r.timestamp_ms)
    }

    #[inline]
    pub(crate) fn latest_summary(&self) -> &str {
        self.items
            .first()
            .map_or("", |r| if r.summary.is_empty() { &r.body } else { &r.summary })
    }
}

/// Flattened display item rendered inside the notification drawer scrolled list.
#[derive(Debug, Clone)]
pub(crate) enum DisplayEntry {
    /// Standalone notification (only 1 notification from that app).
    Single(NotificationRow),
    /// Collapsible stack header representing 2 or more notifications from the same app.
    GroupHeader {
        group: NotificationGroup,
        expanded: bool,
    },
    /// Individual notification displayed beneath an expanded stack header.
    GroupMember {
        group_key: String,
        row: NotificationRow,
    },
}

/// Normalize an application name into a case-insensitive grouping key.
pub(crate) fn normalize_group_key(app_name: &str) -> String {
    let trimmed = app_name.trim();
    if trimmed.is_empty() {
        SYSTEM_GROUP_KEY.to_string()
    } else {
        trimmed.to_lowercase()
    }
}

/// Group `rows` by normalized `app_name` while preserving order of first appearance (recency).
pub(crate) fn group_notifications_by_app(rows: &[NotificationRow]) -> Vec<NotificationGroup> {
    let mut groups: Vec<NotificationGroup> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for row in rows {
        let key = normalize_group_key(&row.app_name);
        if let Some(&idx) = index_by_key.get(&key) {
            let g = &mut groups[idx];
            if !row.read {
                g.unread_count += 1;
            }
            if row.urgency > g.max_urgency {
                g.max_urgency = row.urgency;
            }
            g.items.push(row.clone());
        } else {
            let idx = groups.len();
            index_by_key.insert(key.clone(), idx);
            groups.push(NotificationGroup {
                key,
                display_app_name: row.app_name.trim().to_string(),
                unread_count: usize::from(!row.read),
                max_urgency: row.urgency,
                items: vec![row.clone()],
            });
        }
    }

    groups
}

/// Flatten grouped notifications into display entries according to `expanded_groups`.
///
/// Groups with exactly 1 item always render as [`DisplayEntry::Single`]; groups with `>= 2`
/// items render as [`DisplayEntry::GroupHeader`] followed by [`DisplayEntry::GroupMember`] items
/// when expanded.
pub(crate) fn flatten_grouped_entries(
    groups: &[NotificationGroup],
    expanded_groups: &HashSet<String>,
) -> Vec<DisplayEntry> {
    let mut out = Vec::new();
    for g in groups {
        if g.is_stack() {
            let expanded = expanded_groups.contains(&g.key);
            out.push(DisplayEntry::GroupHeader {
                group: g.clone(),
                expanded,
            });
            if expanded {
                for row in &g.items {
                    out.push(DisplayEntry::GroupMember {
                        group_key: g.key.clone(),
                        row: row.clone(),
                    });
                }
            }
        } else if let Some(single) = g.items.first() {
            out.push(DisplayEntry::Single(single.clone()));
        }
    }
    out
}

/// Toggle expansion state for `key` and return the new expanded state (`true` = expanded).
pub(crate) fn toggle_group_expanded(expanded_groups: &mut HashSet<String>, key: &str) -> bool {
    if expanded_groups.contains(key) {
        expanded_groups.remove(key);
        false
    } else {
        expanded_groups.insert(key.to_string());
        true
    }
}

/// Remove stale keys from `expanded_groups` that no longer have a multi-item stack.
pub(crate) fn prune_expanded_groups(
    expanded_groups: &mut HashSet<String>,
    groups: &[NotificationGroup],
) {
    let live_stacks: HashSet<&str> = groups
        .iter()
        .filter(|g| g.is_stack())
        .map(|g| g.key.as_str())
        .collect();
    expanded_groups.retain(|k| live_stacks.contains(k.as_str()));
}
