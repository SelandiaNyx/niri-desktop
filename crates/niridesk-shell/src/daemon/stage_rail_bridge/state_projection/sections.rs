//! Section-level projection helpers for workspaces, grouped running apps, MPRIS media,
//! SNI tray metadata, and active screencast labels inside [`StageRailState`].
//!
//! Strictly emits metadata (zero raw pixel arrays), enforces IPC slice caps, and routes
//! display labels through [`sanitize_projected_text`]. Stage tray keys are already bounded
//! by the Shell and must never be reconstructed from a truncated service address.

use std::collections::{BTreeMap, HashSet};

use niridesk_ipc::stage::{
    MAX_STAGE_RAIL_APPS, MAX_STAGE_RAIL_TRAY_ITEMS, MAX_STAGE_RAIL_WORKSPACES, StageRailApp,
    StageRailTrayItem, StageRailWorkspace,
};
use niridesk_sys::{MprisPlaybackStatus, SniItemStatus};

use super::hashing::{
    compute_app_icon_hash, compute_tray_icon_hash, is_text_only_tray_item,
    match_desktop_app_for_stage,
};
use super::sanitize::{sanitize_projected_id, sanitize_projected_text};
use crate::state::ShellModel;

fn app_monogram(app_id: &str, title: &str) -> String {
    let source = if !app_id.trim().is_empty() {
        app_id
            .trim()
            .rsplit('.')
            .find(|seg| !seg.is_empty())
            .unwrap_or(app_id.trim())
    } else {
        title.trim()
    };
    let mut chars = source
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect::<String>();
    if chars.is_empty() {
        chars.push('A');
    }
    if chars.is_ascii() {
        chars.to_ascii_uppercase()
    } else {
        chars.chars().take(1).collect()
    }
}

pub(super) fn format_recording_mmss(elapsed_ms: u64) -> String {
    let total_secs = elapsed_ms / 1000;
    let mins = (total_secs / 60).min(999);
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

pub(super) fn project_workspaces(model: &ShellModel) -> Vec<StageRailWorkspace> {
    let mut workspaces_raw: Vec<_> = model.niri.workspaces.iter().collect();
    workspaces_raw.sort_by_key(|ws| (ws.idx, ws.id));

    let mut workspaces = Vec::with_capacity(workspaces_raw.len().min(MAX_STAGE_RAIL_WORKSPACES));
    for ws in workspaces_raw.into_iter().take(MAX_STAGE_RAIL_WORKSPACES) {
        let mut cols: HashSet<usize> = HashSet::new();
        let mut win_count = 0usize;
        for w in model.niri.windows.values() {
            if w.workspace_id == Some(ws.id) {
                win_count += 1;
                if let Some([col, _]) = w.layout.pos_in_scrolling_layout {
                    cols.insert(col);
                }
            }
        }
        let col_count = if !cols.is_empty() {
            cols.len()
        } else {
            win_count
        };
        let name = ws
            .name
            .as_deref()
            .map(|n| sanitize_projected_text(n, 24))
            .filter(|s| !s.is_empty());
        workspaces.push(StageRailWorkspace {
            id: ws.id,
            idx: ws.idx.clamp(1, 99),
            name,
            active: ws.is_focused || ws.is_active,
            occupied: win_count > 0,
            column_count: col_count.min(12) as u8,
        });
    }
    if workspaces.is_empty() {
        workspaces.push(StageRailWorkspace {
            id: model.snapshot.active_workspace_id.unwrap_or(1),
            idx: 1,
            name: None,
            active: true,
            occupied: model.snapshot.running_window_count > 0,
            column_count: model.snapshot.running_window_count.min(12) as u8,
        });
    }
    workspaces
}

/// Group running windows deterministically by lowercase `app_id` (falling back to window id),
/// keeping one crisp pill per app group with focused status prioritized.
pub(super) fn project_apps(model: &ShellModel) -> Vec<StageRailApp> {
    let mut app_groups: BTreeMap<String, StageRailApp> = BTreeMap::new();
    let mut wins_sorted: Vec<_> = model.niri.windows.values().collect();
    wins_sorted.sort_by_key(|w| (!w.is_focused, w.workspace_id.unwrap_or(u64::MAX), w.id));
    for w in wins_sorted {
        let raw_app_id = w.app_id.as_deref().unwrap_or("");
        let raw_title = w.title.as_deref().unwrap_or("");
        let key = if !raw_app_id.trim().is_empty() {
            raw_app_id.trim().to_ascii_lowercase()
        } else {
            format!("win-{}", w.id)
        };
        let title = sanitize_projected_text(raw_title, 64);
        if let Some(existing) = app_groups.get_mut(&key) {
            existing.window_count = existing.window_count.saturating_add(1).min(12);
            if w.is_focused {
                existing.focused = true;
                existing.window_id = w.id;
                existing.title = title;
            }
        } else {
            let label = app_monogram(raw_app_id, raw_title);
            let desktop_icon = match_desktop_app_for_stage(raw_app_id, &model.desktop_apps)
                .and_then(|e| e.icon.as_deref());
            let icon_hash = Some(compute_app_icon_hash(
                raw_app_id,
                desktop_icon,
                model.theme.roles.ink,
            ));
            app_groups.insert(
                key,
                StageRailApp {
                    window_id: w.id,
                    app_id: sanitize_projected_id(raw_app_id, 64),
                    title,
                    label,
                    focused: w.is_focused,
                    window_count: 1,
                    icon_hash,
                },
            );
        }
    }
    let mut apps: Vec<StageRailApp> = app_groups.into_values().collect();
    apps.sort_by_key(|a| (!a.focused, a.window_id));
    apps.truncate(MAX_STAGE_RAIL_APPS);
    apps
}

pub(super) fn project_media(model: &ShellModel) -> (bool, bool, Option<String>, Option<u16>) {
    let Some(track) = model.mpris.as_ref() else {
        return (false, false, None, None);
    };
    let playing = track.status == MprisPlaybackStatus::Playing;
    // Sanitize `title` before the emptiness check so Bidi/control/zero-width-only titles
    // fall back cleanly to the sanitized `player_identity` instead of emitting `None`.
    let title = sanitize_projected_text(&track.title, 32);
    let lbl = if !title.is_empty() {
        Some(title)
    } else {
        Some(sanitize_projected_text(&track.player_identity, 32)).filter(|s| !s.is_empty())
    };
    let progress_permille = track.length_us.filter(|&l| l > 0).map(|len_us| {
        let extra_us = if playing {
            model
                .mpris_synced_at
                .map_or(0_i64, |t| i64::try_from(t.elapsed().as_micros()).unwrap_or(i64::MAX))
        } else {
            0
        };
        let est_us = track
            .position_us
            .max(0)
            .saturating_add(extra_us)
            .clamp(0, len_us);
        // Quantize to 1% increments (`0..=100` * 10) so Idle 0 FPS stays crisp.
        let ratio = est_us as f64 / len_us as f64;
        if ratio.is_finite() {
            ((ratio * 100.0).round().clamp(0.0, 100.0) as u16) * 10
        } else {
            0
        }
    });
    (true, playing, lbl, progress_permille)
}

pub(super) fn project_tray(model: &ShellModel) -> (Vec<StageRailTrayItem>, u16) {
    let mut active_tray_total = 0u16;
    let mut tray_items = Vec::with_capacity(MAX_STAGE_RAIL_TRAY_ITEMS);
    for item in &model.tray_items {
        if item.status == SniItemStatus::Passive {
            continue;
        }
        active_tray_total = active_tray_total.saturating_add(1);
        if tray_items.len() >= MAX_STAGE_RAIL_TRAY_ITEMS {
            continue;
        }
        let Some(item_id) = model.stage_tray_key(item) else {
            continue;
        };
        let text_only = is_text_only_tray_item(item);
        let raw_label = if text_only {
            item.label.as_deref().unwrap_or("").to_string()
        } else {
            let tip = item.effective_tooltip_text();
            if !tip.is_empty() {
                tip
            } else if !item.title.trim().is_empty() {
                item.title.clone()
            } else {
                item.id.clone()
            }
        };
        let icon_hash = if text_only {
            0
        } else {
            compute_tray_icon_hash(item)
        };
        tray_items.push(StageRailTrayItem {
            item_id: item_id.to_owned(),
            label: sanitize_projected_text(&raw_label, 48),
            has_menu: item.menu_path.is_some() || item.item_is_menu,
            icon_hash,
        });
    }
    (tray_items, active_tray_total)
}

pub(super) fn project_active_cast_label(model: &ShellModel) -> Option<String> {
    let count = model.niri.casts.values().filter(|c| c.is_active).count();
    if count == 0 {
        None
    } else if model
        .niri
        .casts
        .values()
        .any(|c| c.is_active && c.is_dynamic_target)
    {
        Some(if count == 1 {
            "DYN".to_string()
        } else {
            format!("DYN {count}")
        })
    } else {
        Some(if count == 1 {
            "CAST".to_string()
        } else {
            format!("CAST {count}")
        })
    }
}

#[cfg(test)]
mod tests {
    use niridesk_sys::{NiriCast, NiriCastKind, NiriCastTarget, StateStore, UserDesktopState};

    use super::*;
    use crate::daemon::stage_rail_bridge::state_projection::rail_state::build_stage_rail_state;

    fn make_cast(id: u64, is_active: bool, is_dynamic_target: bool) -> NiriCast {
        NiriCast {
            stream_id: id,
            session_id: id,
            kind: NiriCastKind::PipeWire,
            target: NiriCastTarget::Nothing {},
            is_dynamic_target,
            is_active,
            pid: None,
            pw_node_id: None,
        }
    }

    #[test]
    fn inactive_casts_are_excluded_from_stage_projection() {
        let store = StateStore::open_in_memory().unwrap();
        let mut model = ShellModel::new(true, store, UserDesktopState::default());
        model.niri.casts.insert(1, make_cast(1, false, true));

        assert_eq!(project_active_cast_label(&model), None);
        let state = build_stage_rail_state(&model);
        assert_eq!(state.active_cast_count, 0);
        assert!(!state.active_cast_dynamic);
        assert_eq!(state.active_cast_label, None);

        // Adding an active static cast must still ignore the inactive dynamic cast.
        model.niri.casts.insert(2, make_cast(2, true, false));
        let state = build_stage_rail_state(&model);
        assert_eq!(state.active_cast_count, 1);
        assert!(!state.active_cast_dynamic);
        assert_eq!(state.active_cast_label.as_deref(), Some("CAST"));
    }
}
