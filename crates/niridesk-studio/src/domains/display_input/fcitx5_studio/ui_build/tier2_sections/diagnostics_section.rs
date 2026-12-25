//! Section 5 for `"input-fcitx5"` Tier 2: Wayland & Electron IME diagnostics.
//!
//! - **Owns**: Widget tree assembly for the read-only Wayland protocol badge, session IM env var
//!   summary label, and Electron/Chromium Wayland IME flag switch.
//! - **Does NOT own**: Environment probing (`snapshot_sync.rs`) or flag toggle persistence
//!   (`tier2_actions.rs`).
//! - **Safety**: Raw env var names and CLI flags stay verbatim and marked `.nd-user-content`;
//!   read-only mode disables `electron_sw` and applies a sanitized tooltip.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;

use super::sanitize::apply_readonly_tooltip;
use crate::domains::{
    build_group_label, build_list, build_list_row, configure_ellipsize, set_pointer,
};

pub(super) struct DiagnosticsWidgets {
    pub(super) wayland_proto_badge: gtk4::Label,
    pub(super) env_vars_val: gtk4::Label,
    pub(super) electron_sw: gtk4::Switch,
}

pub(super) fn build_diagnostics_section(
    tier2_box: &gtk4::Box,
    ro: bool,
    ro_tip: &str,
    loc: UiLocale,
) -> DiagnosticsWidgets {
    // 5. Wayland & Electron Diagnostics
    tier2_box.append(&build_group_label(tr(
        loc,
        "Wayland 与跨框架应用输入协议诊断",
        "Wayland & Electron IME Diagnostics",
    )));
    let diag_list = build_list();

    let wayland_proto_row = build_list_row(
        Some("video-display-symbolic"),
        tr(loc, "Wayland 原生输入协议状态", "Wayland Native IME Protocol"),
        Some(tr(
            loc,
            "在 Niri 会话下原生桌面应用无需强制覆盖传统输入法变量",
            "Native Wayland apps use text-input-v3 directly without forcing GTK_IM_MODULE",
        )),
        false,
    );
    let wayland_proto_badge = gtk4::Label::new(Some(tr(loc, "检测中…", "Checking…")));
    wayland_proto_badge.add_css_class("nd-badge");
    wayland_proto_row.trailing.append(&wayland_proto_badge);
    diag_list.append(&wayland_proto_row.root);

    let env_vars_row = build_list_row(
        None,
        tr(loc, "当前会话环境变量", "Session IM Environment"),
        Some("XMODIFIERS / GTK_IM_MODULE / QT_IM_MODULE"),
        false,
    );
    if let Some(ref sub) = env_vars_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let env_vars_val = gtk4::Label::new(Some("…"));
    env_vars_val.add_css_class("nd-caption");
    env_vars_val.add_css_class("nd-user-content");
    configure_ellipsize(&env_vars_val, 38);
    env_vars_row.trailing.append(&env_vars_val);
    diag_list.append(&env_vars_row.root);

    let electron_row = build_list_row(
        None,
        tr(
            loc,
            "为跨框架桌面应用启用 Wayland 输入法参数",
            "Enable Electron & Chromium Wayland IME Flags",
        ),
        Some("electron / chromium / chrome · --enable-wayland-ime"),
        false,
    );
    if let Some(ref sub) = electron_row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let electron_sw = gtk4::Switch::builder()
        .active(false)
        .valign(gtk4::Align::Center)
        .build();
    if ro {
        electron_sw.set_sensitive(false);
        apply_readonly_tooltip(&electron_sw, ro, ro_tip);
    }
    set_pointer(&electron_sw);
    electron_row.trailing.append(&electron_sw);
    diag_list.append(&electron_row.root);

    tier2_box.append(&diag_list);

    DiagnosticsWidgets {
        wayland_proto_badge,
        env_vars_val,
        electron_sw,
    }
}
