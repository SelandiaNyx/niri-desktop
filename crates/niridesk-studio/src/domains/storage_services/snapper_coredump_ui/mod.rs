//! Card `"storage-snapper-coredump"` — Btrfs Snapper file-level diff & single-file restore
//! plus `systemd-coredump` crash black-box inspector & vacuum.
//!
//! - **Submodule layout**:
//!   - `layout.rs` — Static card widget tree and summary tiles.
//!   - `sanitize.rs` — Whitespace-first Bidi/control sanitization and localized formatters.
//!   - `snapper_list.rs` — Config selector, snapshot rows, diff loader, and Polkit restore UI.
//!   - `coredump_list.rs` — Collapsible crash inspector and sanitized clipboard copy action.
//!   - `actions.rs` — Top-level dropdown, refresh, cleanup, and vacuum signal wiring.
//!   - `tests.rs` — Pure host-independent unit tests for sanitization and copy hygiene.
//! - **Explicitly does NOT own**: Bootloader default kernel switching or snapshot creation
//!   (`boot_kernels/`) or privileged backend helpers (`niridesk-sys::os_convergence::snapper_coredump`).
//! - **Safety & degradation boundaries**: Protected auth/boot files are blocked in `niridesk-sys`;
//!   destructive restores/vacuums require `confirm_destructive` and respect `read_only_mode`;
//!   `do_refresh` captures only `WeakRef` widgets to avoid Rc/GTK cycles; card registration
//!   (`register_card_in_subtab("storage-snapper-coredump", ...)`) lives in `storage_services/mod.rs`.

mod actions;
mod coredump_list;
mod layout;
mod sanitize;
mod snapper_list;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    CoredumpInventory, SnapperInventory, probe_snapper_inventory, scan_coredump_dir,
};

use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

use self::actions::{CardControls, wire_card_controls};
use self::coredump_list::render_coredump_section;
use self::layout::build_card_layout;
use self::snapper_list::{SnapperConfigState, SnapperViewWidgets, render_snapper_section};

#[derive(Clone, Default)]
struct SnapCoreSnapshot {
    snapper: SnapperInventory,
    coredumps: CoredumpInventory,
}

/// Build Domain 7 card `"storage-snapper-coredump"`.
pub(in crate::domains::storage_services) fn build_snapper_coredump_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let ui = build_card_layout(loc, runtime.read_only_mode);

    let cfg_state = SnapperConfigState {
        active_cfg: Rc::new(RefCell::new(String::new())),
        config_names: Rc::new(RefCell::new(Vec::new())),
        suppress_cfg_cb: Rc::new(RefCell::new(false)),
    };
    let snap_widgets = SnapperViewWidgets {
        cfg_row: ui.cfg_row.downgrade(),
        cfg_dropdown: ui.cfg_dropdown.downgrade(),
        snap_val: ui.snap_val.downgrade(),
        snap_list: ui.snap_list.downgrade(),
        diff_header: ui.diff_header.downgrade(),
        diff_list: ui.diff_list.downgrade(),
    };
    let core_val_weak = ui.core_val.downgrade();
    let core_list_weak = ui.core_list.downgrade();

    // `do_refresh` holds only WeakRef widget handles so `refresh_btn` can own it without cycles.
    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let st = cfg_state.clone();
        let sw = snap_widgets;
        Rc::new(move || {
            let chosen = st.active_cfg.borrow().clone();
            let rt_d = rt.clone();
            let cd_d = cd.clone();
            let st_d = st.clone();
            let sw_d = sw.clone();
            let cv_d = core_val_weak.clone();
            let cl_d = core_list_weak.clone();
            cd.spawn_scoped(
                &rt,
                async move {
                    tokio::task::spawn_blocking(move || SnapCoreSnapshot {
                        snapper: probe_snapper_inventory(&chosen),
                        coredumps: scan_coredump_dir(),
                    })
                    .await
                },
                move |res| {
                    let Ok(snap) = res else { return };
                    render_snapper_section(&snap.snapper, &sw_d, &st_d, &rt_d, &cd_d, loc);
                    render_coredump_section(&snap.coredumps, &cv_d, &cl_d, &rt_d, &cd_d, loc);
                },
            );
        })
    };

    wire_card_controls(
        CardControls {
            cfg_dropdown: &ui.cfg_dropdown,
            refresh_btn: &ui.refresh_btn,
            cleanup_btn: &ui.cleanup_btn,
            vacuum_btn: &ui.vacuum_btn,
        },
        &cfg_state,
        &do_refresh,
        runtime,
        coord,
        loc,
    );

    do_refresh();
    ui.card
}
