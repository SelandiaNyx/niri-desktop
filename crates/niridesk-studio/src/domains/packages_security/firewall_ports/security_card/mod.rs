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
use niridesk_sys::{detect_installed_host_firewall, probe_remote_and_security};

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
            "核验并一键启停主机防火墙，检查 Polkit 权限认证、加密密钥环与屏幕共享敏感图层自动隐身机制。",
            "Inspect and toggle host firewall via Polkit, and verify secret keyring and screencast privacy block-out.",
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
        fw_backend: Rc::new(RefCell::new(None)),
        fw_backend_loaded: Rc::new(Cell::new(false)),
        polkit_ok: Rc::new(Cell::new(initial.daemon_online || initial.daemon_pid.is_some())),
        // Initialized false and probed asynchronously below to avoid main-thread `.is_file()` I/O.
        screencast_ok: Rc::new(Cell::new(false)),
        runtime: runtime.clone(),
        coord: coord.clone(),
        hooks: hooks.clone(),
        loc,
    });

    populate_security_rows(&state);

    // Probe host firewall backend, Niri screencast rule content & Polkit agent off the GTK main thread.
    {
        let init_gen = state.refresh_gen.get();
        let st_done = Rc::clone(&state);
        let niri_cfg_bg = niri_root_cfg.clone();
        let sock_bg = polkit_sock.clone();
        coord.spawn_scoped(
            runtime,
            async move {
                let (bk_res, sc_res, pk_ok) = tokio::join!(
                    tokio::task::spawn_blocking(detect_installed_host_firewall),
                    tokio::task::spawn_blocking(move || {
                        probe_screencast_rules_present(&niri_cfg_bg, has_niri)
                    }),
                    probe_polkit_agent_online(&sock_bg),
                );
                (bk_res.ok().flatten(), sc_res.ok(), pk_ok)
            },
            move |(bk, sc_opt, pk_ok)| {
                if st_done.refresh_gen.get() != init_gen {
                    return;
                }
                *st_done.fw_backend.borrow_mut() = bk;
                st_done.fw_backend_loaded.set(true);
                st_done.polkit_ok.set(pk_ok);
                if let Some(sc) = sc_opt {
                    st_done.screencast_ok.set(sc);
                }
                populate_security_rows(&st_done);
            },
        );
    }

    {
        let st_click = Rc::clone(&state);
        let niri_cfg = niri_root_cfg;
        let sock = polkit_sock;
        sec_refresh_btn.connect_clicked(move |btn| {
            if st_click.fw_busy.get() {
                return;
            }
            let next_gen = st_click.refresh_gen.get().wrapping_add(1);
            st_click.refresh_gen.set(next_gen);
            btn.set_sensitive(false);

            let st_done = Rc::clone(&st_click);
            let niri_cfg_bg = niri_cfg.clone();
            let sock_bg = sock.clone();
            st_click.coord.spawn_scoped(
                &st_click.runtime,
                async move {
                    let (rs, bk_res, sc_res, pk_ok) = tokio::join!(
                        probe_remote_and_security(),
                        tokio::task::spawn_blocking(detect_installed_host_firewall),
                        tokio::task::spawn_blocking(move || {
                            probe_screencast_rules_present(&niri_cfg_bg, has_niri)
                        }),
                        probe_polkit_agent_online(&sock_bg),
                    );
                    (rs, bk_res.ok().flatten(), sc_res.ok(), pk_ok)
                },
                move |(rs, bk, sc_opt, pk_ok)| {
                    if st_done.refresh_gen.get() != next_gen {
                        return;
                    }
                    if !st_done.fw_busy.get() {
                        st_done.set_refresh_btn_sensitive(true);
                    }
                    *st_done.remote_sec.borrow_mut() = rs;
                    *st_done.fw_backend.borrow_mut() = bk;
                    st_done.fw_backend_loaded.set(true);
                    st_done.polkit_ok.set(pk_ok);
                    if let Some(sc) = sc_opt {
                        st_done.screencast_ok.set(sc);
                    }
                    populate_security_rows(&st_done);
                    st_done.hooks.trigger_ports_rules();
                    st_done.coord.toast(tr(
                        st_done.loc,
                        "已刷新系统安全与隐私防护状态。",
                        "Refreshed system security and privacy checks.",
                    ));
                },
            );
        });
    }

    sec_card
}
