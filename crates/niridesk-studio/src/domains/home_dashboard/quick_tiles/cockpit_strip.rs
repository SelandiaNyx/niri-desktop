//! Compact 4-tile Live Subsystem Telemetry strip attached beneath Home Card 2's 2×4 quick grid.
//!
//! - **Owns**: `attach_cockpit_telemetry_strip` and deferred `on_hydrated_once` off-thread probes
//!   for VPN/WireGuard, isolated system proxy, PipeWire WebRTC echo-cancel, and systemd timers.
//! - **Does NOT own**: Pure classifiers (`models_and_classify.rs`) or the 2×4 quick toggle grid
//!   (`controls_card.rs`).
//! - **Fault-isolation & safety boundaries**: Every probe runs with an explicit `tokio::time::timeout`
//!   inside `coord.spawn_scoped`; missing tools degrade gracefully to default/neutral views.

use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::{ProxyProfile,profiles};
use niridesk_sys::{
    EchoCancelStatus, TimerScope, list_systemd_timers, audio_profiles::probe_echo_cancel_configuration,
    probe_wireguard_interfaces, SystemProxyConfig, SystemOpsError,
};

use super::models_and_classify::{
    CockpitSignal, CockpitSignalView, classify_echo_cancel_signal, classify_proxy_signal, classify_timers_signal,
    classify_vpn_signal,
};
use super::tile_widgets::{CockpitTileWidgets, apply_cockpit_tile_view, build_cockpit_tile};
use crate::domains::{BadgeKind, DomainCoordinator};
use crate::runtime::StudioRuntime;

fn unavailable_tunnels(loc: UiLocale) -> CockpitSignalView {
    CockpitSignalView {
        badge_kind: BadgeKind::Warn,
        badge_text: tr(loc, "未知", "Unknown").into(),
        detail_text: tr(loc, "隧道状态未核实", "Tunnels unverified").into(),
        detail_is_raw: false,
    }
}

fn unavailable_proxy(loc: UiLocale) -> CockpitSignalView {
    CockpitSignalView {
        badge_kind: BadgeKind::Warn,
        badge_text: tr(loc, "未知", "Unknown").into(),
        detail_text: tr(loc, "无法核对设置", "Settings unavailable").into(),
        detail_is_raw: false,
    }
}

// Run before returning from the worker. Only fixed, localized categories
// reach the tile. A failed read says nothing about the actual network route.
fn saved_proxy_view(
    saved: Result<Option<SystemProxyConfig>, SystemOpsError>,
    loc: UiLocale,
) -> CockpitSignalView {
    match saved {
        Ok(Some(config)) => classify_proxy_signal(&config, loc),
        Ok(None) => CockpitSignalView {
            badge_kind: BadgeKind::Neutral,
            badge_text: tr(loc, "无文件", "No file").into(),
            detail_text: tr(loc, "未创建代理文件", "No saved proxy file").into(),
            detail_is_raw: false,
        },
        Err(_) => unavailable_proxy(loc),
    }
}

/// Attach the 4-tile Wave 1–2 live subsystem telemetry strip to `qc_body` and schedule bounded
/// off-thread hydration probes once initial startup completes.
pub(super) fn attach_cockpit_telemetry_strip(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    qc_body: &gtk4::Box,
    loc: UiLocale,
) {
    let sep = gtk4::Separator::new(gtk4::Orientation::Horizontal);
    sep.set_margin_top(2);
    qc_body.append(&sep);

    let deep_hdr = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let deep_lbl = gtk4::Label::new(Some(tr(
        loc,
        "底层引擎实时状态 · 点击直达对应工作台",
        "LIVE SUBSYSTEM TELEMETRY · CLICK TO OPEN",
    )));
    deep_lbl.add_css_class("nd-overline");
    deep_lbl.set_halign(gtk4::Align::Start);
    deep_lbl.set_hexpand(true);
    deep_hdr.append(&deep_lbl);
    qc_body.append(&deep_hdr);

    let cockpit_grid = gtk4::Grid::builder()
        .column_spacing(10)
        .row_spacing(8)
        .column_homogeneous(true)
        .hexpand(true)
        .build();

    let mut cockpit_tiles: Vec<(CockpitSignal, CockpitTileWidgets)> =
        Vec::with_capacity(CockpitSignal::ALL.len());
    for (idx, sig) in CockpitSignal::ALL.iter().enumerate() {
        let tile = build_cockpit_tile(*sig, loc);
        let (target_tab, target_card) = sig.target();
        let coord_j = coord.clone();
        tile.btn.connect_clicked(move |_| {
            coord_j.navigate_to(target_tab, target_card);
        });
        cockpit_grid.attach(&tile.btn, idx as i32, 0, 1, 1);
        cockpit_tiles.push((*sig, tile));
    }
    qc_body.append(&cockpit_grid);

    let cockpit_of = |sig: CockpitSignal| -> CockpitTileWidgets {
        cockpit_tiles
            .iter()
            .find(|(s, _)| *s == sig)
            .map(|(_, w)| w.clone())
            .unwrap_or_else(|| build_cockpit_tile(sig, loc))
    };

    // Defer secondary subsystem probes until hydration finishes so cold start never fires
    // all 8 probes twice within ~500ms; `on_hydrated_once` still fires them if `preserve_active`
    // keeps Home mounted across hydration (e.g. Ctrl+K open during startup).
    let rt_c = runtime.clone();
    let coord_c = coord.clone();
    let vpn_w = cockpit_of(CockpitSignal::VpnTunnels);
    let proxy_w = cockpit_of(CockpitSignal::SystemProxy);
    let ec_w = cockpit_of(CockpitSignal::EchoCancel);
    let timers_w = cockpit_of(CockpitSignal::ActiveTimers);
    coord.on_hydrated_once(move || {
        // 1. Active objects only. Home never opens a saved VPN profile.
        if rt_c.read_only_mode {
            apply_cockpit_tile_view(&vpn_w, &unavailable_tunnels(loc));
        } else {
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    match tokio::time::timeout(Duration::from_secs(4), async {
                        tokio::join!(probe_wireguard_interfaces(), profiles::active_tunnels())
                    }).await {
                        Ok((Ok(wg), Ok(active))) => classify_vpn_signal(&wg, &active, loc),
                        _ => unavailable_tunnels(loc),
                    }
                },
                move |view| apply_cockpit_tile_view(&vpn_w, &view),
            );
        }

        // 2. Saved session proxy. Preview must not open real user settings.
        if rt_c.read_only_mode {
            apply_cockpit_tile_view(&proxy_w, &unavailable_proxy(loc));
        } else {
            let tile_w = proxy_w;
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::time::timeout(
                        Duration::from_secs(2),
                        tokio::task::spawn_blocking(move || saved_proxy_view(ProxyProfile::read_saved(), loc)),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or_else(|| unavailable_proxy(loc))
                },
                move |view| apply_cockpit_tile_view(&tile_w, &view),
            );
        }

        // 3. PipeWire WebRTC Echo-Cancel (`niridesk_sys::audio_profiles`)
        {
            let tile_w = ec_w;
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::time::timeout(Duration::from_secs(4), tokio::task::spawn_blocking(probe_echo_cancel_configuration))
                        .await
                        .ok()
                        .and_then(Result::ok)
                },
                move |status_opt| {
                    let st = status_opt.unwrap_or(EchoCancelStatus {
                        conf_installed: false,
                        conf_path: Default::default(),
                        module_available: false,
                        webrtc_aec_available: false,
                        runtime_node_active: false,
                        options: Default::default(),
                        easyeffects: Default::default(),
                    });
                    let view = classify_echo_cancel_signal(&st, loc);
                    apply_cockpit_tile_view(&tile_w, &view);
                },
            );
        }

        // 4. Active System & User Systemd Timers (`niridesk_sys::timers_smart`)
        {
            let tile_w = timers_w;
            coord_c.spawn_scoped(
                &rt_c,
                async move {
                    tokio::time::timeout(Duration::from_secs(5), async {
                        tokio::join!(
                            list_systemd_timers(TimerScope::System),
                            list_systemd_timers(TimerScope::User)
                        )
                    })
                    .await
                    .unwrap_or_default()
                },
                move |(sys_timers, user_timers)| {
                    let view = classify_timers_signal(&sys_timers, &user_timers, loc);
                    apply_cockpit_tile_view(&tile_w, &view);
                },
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use niridesk_design::validate_single_language_copy;

    #[test]
    fn proxy_summary_separates_missing_empty_unreadable_and_bypass_without_raw_values() {
        for loc in UiLocale::ALL {
            let absent = saved_proxy_view(Ok(None), loc);
            let empty = saved_proxy_view(Ok(Some(SystemProxyConfig::default())), loc);
            let denied = saved_proxy_view(Err(SystemOpsError::PermissionDenied("secret".into())), loc);
            let config = SystemProxyConfig {
                enabled: true,
                https_proxy: "https://user:secret@private.invalid".into(),
                no_proxy: "*.private.invalid,*".into(),
                ..Default::default()
            };
            let bypass = saved_proxy_view(Ok(Some(config)), loc);
            assert_eq!(absent.badge_kind, BadgeKind::Neutral);
            assert_eq!(empty.badge_kind, BadgeKind::Neutral);
            assert_eq!(denied.badge_kind, BadgeKind::Warn);
            assert_eq!(bypass.badge_kind, BadgeKind::Warn);
            assert_ne!(absent.badge_text, empty.badge_text);
            assert_ne!(denied.badge_text, bypass.badge_text);
            assert_eq!(denied.badge_text, unavailable_proxy(loc).badge_text);
            for view in [absent, empty, denied, bypass] {
                assert!(!view.detail_is_raw);
                for text in [view.badge_text, view.detail_text] {
                    assert!(!text.contains("secret") && !text.contains("private.invalid"));
                    validate_single_language_copy(loc, &text).unwrap();
                }
            }
        }
    }
}
