//! Card `"pkg-security"` — host firewall toggle, Polkit agent, secret keyring, and screencast
//! privacy shield for `packages_security::firewall_ports`.
//!
//! - **Owns**:
//!   - `mod.rs`: Thin card constructor (`build_security_card`) and initial async probe dispatch.
//!   - `state_and_rows.rs`: `SecurityCardState`, pure helpers (`probe_screencast_rules_present`,
//!     `probe_polkit_agent_online`, `firewall_row_desc_and_badge`), and security rows renderer.
//!   - `polkit_actions.rs`: Firewall toggle only. Keyring rules are read-only in `pam_details.rs`.
//!   - `tests.rs`: Focused unit tests for screencast probe and firewall row single-language copy.
//! - **Does NOT own**: Listening ports & rule table (`ports_card.rs`, `ports_rules_refresh/`) or
//!   shared port/keyring formatters (`helpers.rs`).
//! - **Safety & degradation**:
//!   - Zero synchronous disk/subprocess I/O on the GTK main thread; firewall backend, Niri
//!     screencast rule content, and session Polkit daemon probes run inside background workers
//!     via `coord.spawn_scoped`.
//!   - Monotonic `refresh_gen` prevents stale read probes from clobbering newer mutation results;
//!     `sec_refresh_btn` stays disabled while a Polkit mutation (`fw_busy`) is in flight.
//!   - All privileged mutations execute through `niridesk_sys` Polkit helpers after explicit user
//!     confirmation dialogs; `read_only_mode` disables all mutation buttons.

mod pam_details;
mod polkit_actions;
mod state_and_rows;

#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::app_store_and_netsec::firewall_ports::FirewallPanel;
use niridesk_sys::probe_remote_and_security;

use self::state_and_rows::{
    SecurityCardState, populate_security_rows, probe_polkit_agent_online,
    probe_screencast_rules_present,
};
use super::super::shared::DomainSyncHooks;
use crate::domains::{DomainCoordinator, build_section_card, make_pill_button};
use crate::runtime::{StudioInitialData, StudioRuntime};

pub(in crate::domains::packages_security) fn build_security_card(
    runtime: &StudioRuntime,
    initial: &StudioInitialData,
    coord: &DomainCoordinator,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Box {
    let (sec_card, sec_actions, sec_body) = build_section_card(
        tr(loc, "系统安全与隐私保护", "System Security & Privacy"),
        Some(tr(
            loc,
            "分别检查防火墙的当前状态与开机策略、系统授权、密钥环和屏幕共享保护。",
            "Review firewall activity and startup settings, authorization, the keyring and screen sharing protection.",
        )),
    );

    let sec_refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    sec_refresh_btn.set_tooltip_text(Some(tr(
        loc,
        "重新核验防火墙、密钥环与隐私防护状态",
        "Re-check firewall, keyring, and privacy status",
    )));
    sec_actions.append(&sec_refresh_btn);

    let niri_root_cfg = runtime.niri_root_config.clone();
    let polkit_sock = runtime.socket_path.clone();
    let has_niri = initial.niri_version.is_some();

    let state = Rc::new(SecurityCardState {
        sec_body: sec_body.downgrade(),
        refresh_btn: sec_refresh_btn.downgrade(),
        refresh_gen: Rc::new(Cell::new(0)),
        fw_busy: Rc::new(Cell::new(false)),
        remote_sec: Rc::new(RefCell::new(initial.remote_security.clone())),
        fw_panel: RefCell::new(Ok(None)),
        fw_undo: RefCell::new(None),
        fw_backend_loaded: Rc::new(Cell::new(false)),
        polkit_ok: Rc::new(Cell::new(
            initial.daemon_online || initial.daemon_pid.is_some(),
        )),
        // Initialized false and probed asynchronously below to avoid main-thread `.is_file()` I/O.
        screencast_ok: Rc::new(Cell::new(false)),
        runtime: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        loc,
    });

    populate_security_rows(&state);

    if runtime.read_only_mode {
        sec_refresh_btn.set_sensitive(false);
        return sec_card;
    }

    // A hidden sub-tab and a read-only preview do not inspect the host.
    // Each remap obtains a fresh generation of the same independent reads.
    let refresh = Rc::new(move |explicit: bool| {
        if state.fw_busy.get() {
            return;
        }
        let generation = state.bump_refresh_gen();
        state.set_refresh_btn_sensitive(false);
        let done = state.clone();
        let cfg = niri_root_cfg.clone();
        let socket = polkit_sock.clone();
        state.coord.spawn_scoped(
            &state.runtime,
            async move {
                let security = async {
                    if explicit {
                        Some(probe_remote_and_security().await)
                    } else {
                        None
                    }
                };
                tokio::join!(
                    security,
                    FirewallPanel::read(),
                    tokio::task::spawn_blocking(move || probe_screencast_rules_present(
                        &cfg, has_niri
                    )),
                    probe_polkit_agent_online(&socket),
                )
            },
            move |(report, panel, sc, agent)| {
                if generation != done.refresh_gen.get() || done.sec_body.upgrade().is_none() {
                    return;
                }
                done.set_refresh_btn_sensitive(true);
                if let Some(rs) = report {
                    done.remote_sec.replace(rs);
                }
                done.accept_panel(panel);
                done.polkit_ok.set(agent);
                if let Ok(sc) = sc {
                    done.screencast_ok.set(sc)
                }
                populate_security_rows(&done);
                if explicit {
                    done.hooks.trigger_ports_rules();
                    done.coord.toast(tr(
                        done.loc,
                        "已刷新安全检查。",
                        "Security checks refreshed.",
                    ));
                }
            },
        );
    });
    let seed = refresh.clone();
    sec_card.connect_map(move |_| seed(false));
    sec_refresh_btn.connect_clicked(move |_| refresh(true));
    sec_card
}
