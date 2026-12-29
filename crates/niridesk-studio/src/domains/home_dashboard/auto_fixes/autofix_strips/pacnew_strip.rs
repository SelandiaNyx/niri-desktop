//! Bounded read-only `.pacnew`/`.pacsave` attention banner for Home Card 1.
//!
//! - **Owns**: [`attach_pacnew_strip`], returning the generation-scoped refresh callback.
//! - **Does NOT own**: Package config scanning (`niridesk_sys::scan_pac_files`) or diff merging
//!   (deep-jumps to `(StudioTab::ConfigsAudit, "pacnew-resolver")`).
//! - **Fault-isolation & safety boundaries**: Runs scans off the UI thread with a 5 s timeout and
//!   monotonic generation guard; captures `glib::WeakRef` handles so `on_hydrated_once` and
//!   `HealthCtx::refresh_pacnew` never keep destroyed widgets alive; sanitizes sample paths with
//!   whitespace-first Bidi filtering before display.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::scan_pac_files;

use super::super::classify_and_links::{format_pacnew_attention_copy, summarize_pacnew_report};
use super::sanitize::format_pacnew_samples_text;
use crate::domains::{
    BadgeKind, DomainCoordinator, configure_ellipsize, safe_icon, set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

/// Build and attach the Arch `.pacnew`/`.pacsave` attention strip (hidden unless >= 1 pending).
///
/// Returns a generation-scoped refresh closure safe to invoke from `HealthCtx` after re-checks.
pub(super) fn attach_pacnew_strip(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    ov_body: &gtk4::Box,
    loc: UiLocale,
) -> Rc<dyn Fn()> {
    let pacnew_strip = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    pacnew_strip.add_css_class("nd-autofix-banner");
    pacnew_strip.add_css_class("warn");
    pacnew_strip.set_visible(false);

    let pacnew_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 10);
    let pacnew_icon = safe_icon(Some("dialog-warning-symbolic"), "emblem-important-symbolic");
    pacnew_icon.set_pixel_size(18);
    pacnew_icon.add_css_class("nd-autofix-icon");
    pacnew_icon.set_valign(gtk4::Align::Center);

    let pacnew_col = gtk4::Box::new(gtk4::Orientation::Vertical, 2);
    pacnew_col.set_hexpand(true);

    let pacnew_title_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let pacnew_title = gtk4::Label::new(Some(tr(
        loc,
        "发现软件包配置候选文件",
        "Package configuration files found",
    )));
    pacnew_title.add_css_class("nd-row-title");
    pacnew_title.set_halign(gtk4::Align::Start);
    configure_ellipsize(&pacnew_title, 48);

    let pacnew_badge = gtk4::Label::new(None);
    set_badge_state(&pacnew_badge, BadgeKind::Warn, tr(loc, "检查中", "Checking"));
    pacnew_badge.add_css_class("nd-tabular");
    pacnew_badge.set_valign(gtk4::Align::Center);
    pacnew_title_row.append(&pacnew_title);
    pacnew_title_row.append(&pacnew_badge);

    let pacnew_desc = gtk4::Label::new(Some(tr(
        loc,
        "正在后台只读扫描 /etc 中的软件包更新残留配置文件…",
        "Scanning /etc in the background for pending package config residuals...",
    )));
    pacnew_desc.add_css_class("nd-caption");
    pacnew_desc.set_halign(gtk4::Align::Start);
    pacnew_desc.set_xalign(0.0);
    pacnew_desc.set_wrap(true);

    let pacnew_samples = gtk4::Label::new(None);
    pacnew_samples.add_css_class("nd-caption");
    pacnew_samples.add_css_class("nd-user-content");
    pacnew_samples.set_halign(gtk4::Align::Start);
    configure_ellipsize(&pacnew_samples, 64);
    pacnew_samples.set_visible(false);

    pacnew_col.append(&pacnew_title_row);
    pacnew_col.append(&pacnew_desc);
    pacnew_col.append(&pacnew_samples);

    let pacnew_jump_btn = gtk4::Button::with_label(tr(loc, "查看候选文件", "Review files"));
    pacnew_jump_btn.add_css_class("nd-action-primary");
    pacnew_jump_btn.set_valign(gtk4::Align::Center);
    pacnew_jump_btn.set_tooltip_text(Some(tr(
        loc,
        "在配置中心按需对比公开配置，保留候选文件",
        "Compare public configurations in Configs & Audit. Candidate files are kept.",
    )));
    set_pointer(&pacnew_jump_btn);
    {
        let coord_pac = coord.clone();
        pacnew_jump_btn.connect_clicked(move |_| {
            coord_pac.navigate_to(StudioTab::ConfigsAudit, "pacnew-resolver");
        });
    }

    pacnew_row.append(&pacnew_icon);
    pacnew_row.append(&pacnew_col);
    pacnew_row.append(&pacnew_jump_btn);
    pacnew_strip.append(&pacnew_row);
    ov_body.append(&pacnew_strip);

    let pacnew_scan_seq = Rc::new(Cell::new(0_u64));
    // Hold weak widget handles so `HealthCtx` and `on_hydrated_once` never retain destroyed UI.
    let strip_weak = pacnew_strip.downgrade();
    let badge_weak = pacnew_badge.downgrade();
    let desc_weak = pacnew_desc.downgrade();
    let samples_weak = pacnew_samples.downgrade();

    let refresh_pacnew: Rc<dyn Fn()> = {
        let rt_p = runtime.clone();
        let coord_p = coord.clone();
        let seq_ref = Rc::clone(&pacnew_scan_seq);

        Rc::new(move || {
            let seq = seq_ref.get().wrapping_add(1);
            seq_ref.set(seq);
            let seq_chk = Rc::clone(&seq_ref);
            let strip_w = strip_weak.clone();
            let badge_w = badge_weak.clone();
            let desc_w = desc_weak.clone();
            let samples_w = samples_weak.clone();

            coord_p.spawn_scoped(
                &rt_p,
                async move {
                    tokio::time::timeout(
                        Duration::from_secs(5),
                        tokio::task::spawn_blocking(scan_pac_files),
                    )
                    .await
                    .ok()
                    .and_then(Result::ok)
                },
                move |report_opt| {
                    if seq_chk.get() != seq {
                        return;
                    }
                    let (Some(strip_d), Some(badge_d), Some(desc_d), Some(samples_d)) = (
                        strip_w.upgrade(),
                        badge_w.upgrade(),
                        desc_w.upgrade(),
                        samples_w.upgrade(),
                    ) else {
                        return;
                    };
                    let Some(summary) = report_opt.as_ref().and_then(summarize_pacnew_report) else {
                        strip_d.set_visible(false);
                        return;
                    };
                    let (mut badge_txt, mut desc_txt) = format_pacnew_attention_copy(&summary, loc);
                    if report_opt.as_ref().is_some_and(|report|report.incomplete()) {
                        badge_txt=tr(loc,"部分结果","Partial scan").into();
                        desc_txt.push_str(tr(loc,"部分目录未检查，数量可能更多。"," Some locations were not checked. There may be more files."));
                    }
                    set_badge_state(&badge_d, BadgeKind::Warn, &badge_txt);
                    desc_d.set_text(&desc_txt);
                    if let Some(text) =
                        format_pacnew_samples_text(&summary.sample_paths, summary.extra_count)
                    {
                        samples_d.set_text(&text);
                        samples_d.set_tooltip_text(Some(&text));
                        samples_d.set_visible(true);
                    } else {
                        samples_d.set_visible(false);
                    }
                    strip_d.set_visible(true);
                },
            );
        })
    };
    {
        let rp = Rc::clone(&refresh_pacnew);
        coord.on_hydrated_once(move || rp());
    }
    refresh_pacnew
}
