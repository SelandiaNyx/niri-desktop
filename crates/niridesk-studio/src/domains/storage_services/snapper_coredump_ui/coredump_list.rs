//! `systemd-coredump` crash list renderer and sanitized clipboard copy action for
//! `snapper_coredump_ui`.
//!
//! - **What this file owns**:
//!   - Updating the coredump stat tile and rendering up to 15 crash rows or an empty state.
//!   - Querying `query_sanitized_coredump_info(pid)` off the GTK main thread and writing
//!     Bidi/control-sanitized multiline output to the clipboard.
//! - **Explicitly does NOT own**: Vacuum Polkit confirmation (`actions.rs`), Snapper diffs
//!   (`snapper_list.rs`), or `/home/<user>` path redaction (`niridesk-sys`).
//! - **Safety & degradation boundaries**: Captures `gtk4::glib::WeakRef` for widgets inside
//!   async callbacks; displayed `comm` names and clipboard payloads pass through `sanitize.rs`.

use gtk4::glib::WeakRef;
use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{CoredumpInventory, query_sanitized_coredump_info};

use crate::domains::{
    DomainCoordinator, build_empty_state, build_list_row, clear_box_children, make_pill_button,
};
use crate::i18n_helpers::format_bytes_compact;
use crate::runtime::StudioRuntime;

use super::sanitize::{
    COREDUMP_CLIPBOARD_MAX_CHARS, LABEL_DISPLAY_MAX_CHARS, format_coredump_tile,
    format_error_toast, sanitize_display_text, sanitize_multiline_text,
};

/// Render the coredump summary tile and collapsible crash inspector list.
pub(super) fn render_coredump_section(
    cores: &CoredumpInventory,
    core_val_weak: &WeakRef<gtk4::Label>,
    core_list_weak: &WeakRef<gtk4::Box>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) {
    let (Some(cv), Some(cl)) = (core_val_weak.upgrade(), core_list_weak.upgrade()) else {
        return;
    };

    clear_box_children(&cl);

    let sz = format_bytes_compact(cores.total_bytes);
    cv.set_text(&format_coredump_tile(loc, cores.entries.len(), &sz));

    if cores.entries.is_empty() {
        cl.append(&build_empty_state(
            "security-high-symbolic",
            tr(loc, "暂无崩溃转储记录", "No coredump records"),
            tr(
                loc,
                "系统运行稳定，未发现存储的崩溃文件。",
                "No stored crash dumps found.",
            ),
        ));
        return;
    }

    for entry in cores.entries.iter().take(15) {
        let safe_comm = sanitize_display_text(&entry.comm, LABEL_DISPLAY_MAX_CHARS);
        let sub = format!(
            "PID {} · UID {} · {}",
            entry.pid,
            entry.uid,
            format_bytes_compact(entry.size_bytes)
        );
        let row = build_list_row(
            Some("dialog-warning-symbolic"),
            &safe_comm,
            Some(&sub),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(sub_lbl) = &row.subtitle {
            sub_lbl.add_css_class("nd-user-content");
        }

        let copy_btn = make_pill_button(
            tr(loc, "复制脱敏摘要", "Copy Sanitized Info"),
            false,
        );
        let pid = entry.pid;
        let rt_i = runtime.clone();
        let cd_i = coord.clone();
        copy_btn.connect_clicked(move |btn| {
            let btn_weak = btn.downgrade();
            let cd_end = cd_i.clone();
            cd_i.spawn_scoped(
                &rt_i,
                async move {
                    tokio::task::spawn_blocking(move || query_sanitized_coredump_info(pid)).await
                },
                move |r| match r {
                    Ok(Ok(info)) => {
                        let safe_info = sanitize_multiline_text(&info, COREDUMP_CLIPBOARD_MAX_CHARS);
                        if let Some(b) = btn_weak.upgrade() {
                            b.clipboard().set_text(&safe_info);
                            cd_end.toast(tr(
                                loc,
                                "已复制脱敏崩溃摘要。",
                                "Copied sanitized crash summary.",
                            ));
                        }
                    }
                    Ok(Err(e)) => cd_end.toast(&format_error_toast(&e.to_string(), loc)),
                    Err(e) => cd_end.toast(&format_error_toast(&e.to_string(), loc)),
                },
            );
        });

        row.trailing.append(&copy_btn);
        cl.append(&row.root);
    }
}
