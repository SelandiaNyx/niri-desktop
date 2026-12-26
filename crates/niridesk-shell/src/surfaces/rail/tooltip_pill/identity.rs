//! Structured 2-line tooltip identity model and friendly-name resolvers for running Niri
//! windows (`app:<wid>`) and SNI system tray items (`tray:<registered_id>`).
//!
//! - **Owns**: `RailTooltipCopy`, `truncate_ellipsis`, `collapse_multiline`,
//!   `is_raw_dbus_bus_name`, `strip_status_icon_suffix`, `match_well_known_tray_app`,
//!   `resolve_running_app_identity`, and `resolve_tray_item_identity`.
//! - **Does NOT own**: Layer-Shell window lifecycle (`surface`) or full rail key dispatch
//!   (`stage_resolve`).

use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{DesktopAppEntry, NiriWindow, SniItemSnapshot};

use crate::daemon::match_desktop_app_for_stage;
use crate::surfaces::mpris_shared::sanitize_mpris_text;

/// Structured 2-line tooltip identity payload for `niridesk-stage` hover cards and fallback tips.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RailTooltipCopy {
    /// Friendly primary name (e.g. `"Antigravity"`, `"Fcitx5 输入法"`, `"系统音量 68%"`).
    pub primary: String,
    /// Optional compact technical identifier badge (e.g. `"antigravity-app"`, `"fcitx5"`, `"azurpromilia.exe"`).
    /// Always `None` when empty or case-insensitively identical to `primary`.
    pub tech_id: Option<String>,
    /// Optional concise secondary detail / status / interaction hint line.
    pub secondary: Option<String>,
}

impl RailTooltipCopy {
    pub(super) fn new(
        primary: impl Into<String>,
        tech_id: Option<String>,
        secondary: Option<String>,
    ) -> Self {
        let primary = sanitize_mpris_text(&primary.into(), 128);
        let tech_id = tech_id
            .map(|t| sanitize_mpris_text(&t, 96))
            .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case(&primary));
        let secondary = secondary
            .map(|s| sanitize_mpris_text(&s, 192))
            .filter(|s| !s.is_empty());
        Self {
            primary,
            tech_id,
            secondary,
        }
    }

    /// Flatten into a crisp single-line string for backwards-compatible tooltip consumers.
    #[cfg(test)]
    pub(crate) fn to_single_line(&self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(3);
        if !self.primary.is_empty() {
            parts.push(&self.primary);
        }
        if let Some(ref tid) = self.tech_id {
            parts.push(tid);
        }
        if let Some(ref sec) = self.secondary {
            parts.push(sec);
        }
        parts.join(" · ")
    }
}

fn truncate_ellipsis(input: &str, max_chars: usize) -> String {
    let mut chars = input.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…")
    } else {
        collected
    }
}

fn collapse_multiline(input: &str) -> String {
    input
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn is_raw_dbus_bus_name(s: &str) -> bool {
    let t = s.trim();
    t.starts_with(':') && t.contains('.') && t[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn strip_status_icon_suffix(raw: &str) -> &str {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.rfind("_status_icon_") {
        let digits = &trimmed[pos + "_status_icon_".len()..];
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return &trimmed[..pos];
        }
    }
    trimmed
}

fn match_well_known_tray_app(
    candidates: &[&str],
    loc: UiLocale,
) -> Option<(String, &'static str)> {
    for raw in candidates {
        let low = raw.trim().to_ascii_lowercase();
        if low.is_empty() {
            continue;
        }
        if low.contains("fcitx") {
            return Some((
                tr(loc, "Fcitx5 输入法", "Fcitx5 Input Method").to_string(),
                "fcitx5",
            ));
        }
        if low == "steam" || low.ends_with(".steam") || low.starts_with("steam_") {
            return Some(("Steam".to_string(), "steam"));
        }
        if low == "discord" || low.contains("discordapp") {
            return Some(("Discord".to_string(), "discord"));
        }
        if low == "telegram" || low == "telegram-desktop" || low == "org.telegram.desktop" {
            return Some(("Telegram".to_string(), "telegram-desktop"));
        }
        if low == "lutris" || low == "net.lutris.lutris" {
            return Some(("Lutris".to_string(), "net.lutris.Lutris"));
        }
        if low == "obs" || low == "com.obsproject.studio" {
            return Some(("OBS Studio".to_string(), "com.obsproject.Studio"));
        }
        if low == "nm-applet" || low == "networkmanager" {
            return Some((
                tr(loc, "网络管理器", "NetworkManager").to_string(),
                "nm-applet",
            ));
        }
        if low == "blueman" || low == "blueman-applet" || low == "blueman-tray" {
            return Some((
                tr(loc, "蓝牙管理器", "Blueman").to_string(),
                "blueman-applet",
            ));
        }
        if low == "flameshot" || low == "org.flameshot.flameshot" {
            return Some(("Flameshot".to_string(), "org.flameshot.Flameshot"));
        }
        if low == "keepassxc" || low == "org.keepassxc.keepassxc" {
            return Some(("KeePassXC".to_string(), "org.keepassxc.KeePassXC"));
        }
        if low == "spotify" || low == "com.spotify.client" {
            return Some(("Spotify".to_string(), "spotify"));
        }
        if low == "wechat" || low == "weixin" {
            return Some((tr(loc, "微信", "WeChat").to_string(), "wechat"));
        }
        if low == "qq" || low == "linuxqq" {
            return Some(("QQ".to_string(), "linuxqq"));
        }
    }
    None
}

/// Resolve rich friendly identity for a running Niri window pill (`app:<wid>`).
pub(crate) fn resolve_running_app_identity(
    win: &NiriWindow,
    group_count: usize,
    ws_idx: Option<u8>,
    desktop_apps: &[DesktopAppEntry],
    loc: UiLocale,
) -> RailTooltipCopy {
    let raw_app_id = win
        .app_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_title = win
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let desktop_entry = raw_app_id.and_then(|aid| match_desktop_app_for_stage(aid, desktop_apps));
    let primary = desktop_entry
        .map(|e| e.localized_name(loc.as_code()).trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| raw_app_id.map(ToOwned::to_owned))
        .or_else(|| raw_title.map(|t| truncate_ellipsis(&collapse_multiline(t), 36)))
        .unwrap_or_else(|| tr(loc, "运行中窗口", "App").to_string());

    let tech_id = raw_app_id.map(ToOwned::to_owned);

    let mut sec_parts: Vec<String> = Vec::with_capacity(4);
    if let Some(t) = raw_title {
        let clean_title = collapse_multiline(t);
        if !clean_title.is_empty()
            && !clean_title.eq_ignore_ascii_case(&primary)
            && raw_app_id.is_none_or(|a| !clean_title.eq_ignore_ascii_case(a))
        {
            sec_parts.push(truncate_ellipsis(&clean_title, 40));
        }
    }
    if let Some(idx) = ws_idx {
        sec_parts.push(match loc {
            UiLocale::ZhCn => format!("工作区 {idx:02}"),
            UiLocale::EnUs => format!("WS {idx:02}"),
        });
    }
    if group_count > 1 {
        sec_parts.push(match loc {
            UiLocale::ZhCn => format!("{group_count} 个窗口"),
            UiLocale::EnUs => format!("{group_count} windows"),
        });
    }
    sec_parts.push(tr(loc, "左键聚焦 · 中键关闭", "Click focus · Mid close").to_string());

    RailTooltipCopy::new(primary, tech_id, Some(sec_parts.join(" · ")))
}

/// Resolve rich friendly identity for an active SNI system tray item (`tray:<registered_id>`).
///
/// Always returns a non-empty `RailTooltipCopy` even if the item provides blank `title`, `id`, and
/// `tooltip` properties, falling back cleanly to `process_name`, `owner_pid`, or `bus_name`.
pub(crate) fn resolve_tray_item_identity(
    item: &SniItemSnapshot,
    desktop_apps: &[DesktopAppEntry],
    loc: UiLocale,
) -> RailTooltipCopy {
    let clean_id = strip_status_icon_suffix(&item.id);
    let clean_id_opt = (!clean_id.is_empty() && !is_raw_dbus_bus_name(clean_id)).then_some(clean_id);
    let proc_opt = item
        .process_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let title_trimmed = item.title.trim();
    let title_opt = (!title_trimmed.is_empty() && !is_raw_dbus_bus_name(title_trimmed))
        .then_some(title_trimmed);

    let mut match_candidates: Vec<&str> = Vec::with_capacity(3);
    if let Some(c) = clean_id_opt {
        match_candidates.push(c);
    }
    if let Some(p) = proc_opt {
        match_candidates.push(p);
    }
    if let Some(t) = title_opt {
        match_candidates.push(t);
    }

    let is_wine_tray = clean_id_opt.is_some_and(|c| c.to_ascii_lowercase().starts_with("wine-"))
        || proc_opt.is_some_and(|p| p.to_ascii_lowercase().ends_with(".exe"));
    let is_fcitx = match_candidates
        .iter()
        .any(|c| c.to_ascii_lowercase().contains("fcitx"));

    let (primary, preferred_tech): (String, Option<String>) = if is_wine_tray {
        let wine_title = title_opt
            .filter(|t| !t.to_ascii_lowercase().starts_with("wine-"))
            .map(ToOwned::to_owned);
        let fallback_tech = proc_opt.or(clean_id_opt).map(ToOwned::to_owned);
        match wine_title {
            Some(wt) => (wt, fallback_tech),
            None => (
                proc_opt
                    .map(ToOwned::to_owned)
                    .or_else(|| clean_id_opt.map(|c| format!("Wine ({c})")))
                    .unwrap_or_else(|| tr(loc, "Wine 应用", "Wine App").to_string()),
                clean_id_opt.map(ToOwned::to_owned),
            ),
        }
    } else if is_fcitx {
        (
            tr(loc, "Fcitx5 输入法", "Fcitx5 Input Method").to_string(),
            Some("fcitx5".to_string()),
        )
    } else if let Some(entry) = match_candidates
        .iter()
        .find_map(|cand| match_desktop_app_for_stage(cand, desktop_apps))
    {
        let tech = proc_opt
            .or(clean_id_opt)
            .map(ToOwned::to_owned)
            .or_else(|| {
                Some(
                    entry
                        .desktop_id
                        .strip_suffix(".desktop")
                        .unwrap_or(&entry.desktop_id)
                        .to_string(),
                )
            });
        (entry.localized_name(loc.as_code()).trim().to_string(), tech)
    } else if let Some((well_name, canonical_id)) = match_well_known_tray_app(&match_candidates, loc)
    {
        (well_name, Some(canonical_id.to_string()))
    } else if let Some(t) = title_opt {
        (t.to_string(), proc_opt.or(clean_id_opt).map(ToOwned::to_owned))
    } else if let Some(c) = clean_id_opt {
        (c.to_string(), proc_opt.map(ToOwned::to_owned))
    } else if let Some(p) = proc_opt {
        (p.to_string(), None)
    } else if let Some(pid) = item.owner_pid {
        (format!("PID {pid}"), None)
    } else if !item.bus_name.trim().is_empty() {
        (item.bus_name.trim().to_string(), None)
    } else {
        (tr(loc, "托盘应用", "Tray App").to_string(), None)
    };

    let tech_id = preferred_tech
        .or_else(|| proc_opt.map(ToOwned::to_owned))
        .or_else(|| clean_id_opt.map(ToOwned::to_owned));

    // Build concise, deduplicated live status line from `effective_tooltip_text()`.
    let raw_tip = item.effective_tooltip_text();
    let mut tip_parts: Vec<String> = Vec::new();
    for line in raw_tip.lines() {
        let seg = line.trim();
        if seg.is_empty()
            || seg.eq_ignore_ascii_case(&primary)
            || is_raw_dbus_bus_name(seg)
            || clean_id_opt.is_some_and(|c| seg.eq_ignore_ascii_case(c))
            || tip_parts.iter().any(|existing| existing.eq_ignore_ascii_case(seg))
        {
            continue;
        }
        tip_parts.push(seg.to_string());
    }

    let mut sec_parts: Vec<String> = Vec::with_capacity(2);
    if !tip_parts.is_empty() {
        sec_parts.push(truncate_ellipsis(&tip_parts.join(" · "), 64));
    }
    sec_parts.push(tr(loc, "左键打开 · 右键菜单", "Click open · Right-click menu").to_string());

    RailTooltipCopy::new(primary, tech_id, Some(sec_parts.join(" · ")))
}
