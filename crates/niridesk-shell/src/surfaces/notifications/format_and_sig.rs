//! Pure notification filtering, localized badge formatting, and incremental diff signatures.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use niridesk_ipc::UiLocale;
use niridesk_sys::NotificationRow;

use super::grouping::DisplayEntry;


pub(crate) fn filter_notifications_by_query(
    rows: &[NotificationRow],
    query: &str,
) -> Vec<NotificationRow> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return rows.to_vec();
    }
    rows.iter()
        .filter(|r| {
            r.app_name.to_lowercase().contains(&q)
                || r.summary.to_lowercase().contains(&q)
                || r.body.to_lowercase().contains(&q)
        })
        .cloned()
        .collect()
}

pub(crate) fn format_drawer_unread_label(
    loc: UiLocale,
    unread: u32,
    query: &str,
    matched: usize,
    total: usize,
) -> String {
    if query.trim().is_empty() {
        match loc {
            UiLocale::ZhCn if total > 0 && unread > 0 => {
                format!("通知中心 · 共 {total} 条 · {unread} 未读")
            }
            UiLocale::ZhCn if total > 0 => format!("通知中心 · 共 {total} 条"),
            UiLocale::ZhCn => format!("通知中心 · {unread} 未读"),
            UiLocale::EnUs if total > 0 && unread > 0 => {
                format!("Notifications · {total} Total · {unread} Unread")
            }
            UiLocale::EnUs if total > 0 => format!("Notifications · {total} Total"),
            UiLocale::EnUs => format!("Notifications · {unread} Unread"),
        }
    } else {
        match loc {
            UiLocale::ZhCn => format!("匹配 {matched}/{total} · {unread} 未读"),
            UiLocale::EnUs => format!("{matched}/{total} Shown · {unread} Unread"),
        }
    }
}

pub(crate) fn format_group_badge(loc: UiLocale, unread: usize, total: usize) -> String {
    if unread > 0 {
        match loc {
            UiLocale::ZhCn => format!("{unread} 未读 · {total} 条"),
            UiLocale::EnUs => format!("{unread} unread · {total}"),
        }
    } else {
        match loc {
            UiLocale::ZhCn => format!("{total} 条"),
            UiLocale::EnUs => format!("{total}"),
        }
    }
}

pub(super) fn display_entry_key(entry: &DisplayEntry) -> String {
    match entry {
        DisplayEntry::Single(n) => format!("n:{}", n.id),
        DisplayEntry::GroupMember { row, .. } => format!("m:{}", row.id),
        DisplayEntry::GroupHeader { group, .. } => format!("g:{}", group.key),
    }
}

pub(super) fn display_entry_sig(entry: &DisplayEntry, loc: UiLocale) -> u64 {
    let mut h = DefaultHasher::new();
    loc.as_code().hash(&mut h);
    match entry {
        DisplayEntry::Single(notif) => {
            0_u8.hash(&mut h);
            hash_notification_row(notif, &mut h);
        }
        DisplayEntry::GroupMember { group_key, row } => {
            1_u8.hash(&mut h);
            group_key.hash(&mut h);
            hash_notification_row(row, &mut h);
        }
        DisplayEntry::GroupHeader { group, expanded } => {
            2_u8.hash(&mut h);
            group.key.hash(&mut h);
            group.display_app_name.hash(&mut h);
            group.items.len().hash(&mut h);
            group.unread_count.hash(&mut h);
            group.max_urgency.hash(&mut h);
            group.latest_timestamp_ms().hash(&mut h);
            group.latest_summary().hash(&mut h);
            expanded.hash(&mut h);
            for item in &group.items {
                item.id.hash(&mut h);
                item.external_id.hash(&mut h);
            }
        }
    }
    h.finish()
}

fn hash_notification_row(notif: &NotificationRow, h: &mut DefaultHasher) {
    notif.id.hash(h);
    notif.external_id.hash(h);
    notif.timestamp_ms.hash(h);
    notif.urgency.hash(h);
    notif.app_name.hash(h);
    notif.summary.hash(h);
    notif.body.hash(h);
    notif.actions.hash(h);
}

