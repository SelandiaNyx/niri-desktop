//! Async mutation handlers and signal wiring for Card `"net-proxy"`
//! (`network_remote::vpn_proxy_hosts::proxy_card`).
//!
//! - **Owns**: Save button, Disable & Remove button, and header Switch signal wiring plus the
//!   shared `spawn_blocking` apply runner protected by `ctx.busy`.
//! - **Does NOT own**: Widget construction or display sanitization helpers.
//! - **Safety & concurrency**: Every handler checks `read_only_mode` and `ctx.busy`, executes
//!   filesystem writes off the GTK main thread via `tokio::task::spawn_blocking`, restores control
//!   sensitivity on both `Ok` and `Err`, and passes every error through `sanitize_proxy_error`
//!   (credential masking + whitespace-first Bidi/control stripping).

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{
    SystemOpsError, SystemProxyConfig, apply_system_proxy_config, validate_system_proxy_config,
};

use super::super::super::confirm_destructive_with_cancel;
use super::sanitize::{
    format_proxy_disable_error, format_proxy_enable_validation_error, format_proxy_save_error,
    format_proxy_toggle_error, format_proxy_validation_error,
};
use super::weak_state::ProxyCardCtx;
use crate::domains::confirm_destructive;

/// Strip the 5 Unicode invisible/format characters (`ZWSP`/`ZWNJ`/`ZWJ`, Word Joiner, BOM) that
/// `sanitize::sanitize_proxy_display_text` does not filter, completing the canonical 17-char
/// Bidi/BOM/ZWSP defense before credential masking and display formatting.
fn strip_extra_format_chars(raw: &str) -> String {
    raw.chars()
        .filter(|&c| !matches!(c, '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}'))
        .collect()
}

/// Execute `apply_system_proxy_config` on the blocking pool while holding `ctx.busy`.
fn run_apply_async(
    ctx: &ProxyCardCtx,
    cfg: SystemProxyConfig,
    on_done: impl FnOnce(&ProxyCardCtx, Result<(), SystemOpsError>) + 'static,
) {
    ctx.mutation_started.set(true);
    ctx.busy.set(true);
    ctx.sync_sensitivity();

    let ctx_done = ctx.clone();
    let runtime = ctx.runtime.clone();
    ctx.coord.spawn_scoped(
        &runtime,
        async move {
            tokio::task::spawn_blocking(move || apply_system_proxy_config(&cfg))
                .await
                .map_err(|e| SystemOpsError::CommandFailed(e.to_string()))?
        },
        move |res| {
            ctx_done.busy.set(false);
            on_done(&ctx_done, res);
            ctx_done.sync_sensitivity();
        },
    );
}

/// Wire the `Save & Apply` button (validates raw URLs, writes drop-in, populates normalized URLs).
pub(super) fn wire_save_button(save_btn: &gtk4::Button, ctx: ProxyCardCtx) {
    save_btn.connect_clicked(move |_btn| {
        if ctx.runtime.read_only_mode || ctx.busy.get() {
            return;
        }
        ctx.clear_entry_errors();
        ctx.clear_feedback_error();

        let candidate = ctx.collect_from_entries(true);
        let validated = match validate_system_proxy_config(&candidate) {
            Ok(v) => v,
            Err(err) => {
                ctx.mark_invalid_fields(&candidate);
                let msg = format_proxy_validation_error(
                    &strip_extra_format_chars(&err.to_string()),
                    ctx.loc,
                );
                ctx.set_error_feedback(&msg, true);
                return;
            }
        };

        let cfg_done = validated.clone();
        run_apply_async(&ctx, validated, move |c, res| match res {
            Ok(()) => {
                c.apply_config(&cfg_done, true);
                let msg = tr(
                    c.loc,
                    "已写入 ~/.config/environment.d/60-niridesk-proxy.conf 并启用系统代理。",
                    "Saved ~/.config/environment.d/60-niridesk-proxy.conf and enabled proxy.",
                );
                c.set_ok_feedback(msg, true);
            }
            Err(err) => {
                let msg = format_proxy_save_error(
                    &strip_extra_format_chars(&err.to_string()),
                    c.loc,
                );
                c.set_error_feedback(&msg, true);
            }
        });
    });
}

/// Wire the `Disable & Remove` button with destructive confirmation and busy guard.
pub(super) fn wire_disable_button(disable_btn: &gtk4::Button, ctx: ProxyCardCtx) {
    disable_btn.connect_clicked(move |btn| {
        if ctx.runtime.read_only_mode || ctx.busy.get() {
            return;
        }
        let ctx_confirm = ctx.clone();
        confirm_destructive(
            Some(btn),
            tr(
                ctx.loc,
                "停用并移除系统代理配置？",
                "Disable & Remove System Proxy?",
            ),
            tr(
                ctx.loc,
                "将删除 ~/.config/environment.d/60-niridesk-proxy.conf，新启动的应用将不再通过该代理联网。是否继续？",
                "Removes ~/.config/environment.d/60-niridesk-proxy.conf so newly launched apps connect directly. Continue?",
            ),
            tr(ctx.loc, "停用并移除", "Disable & Remove"),
            move || {
                if ctx_confirm.runtime.read_only_mode || ctx_confirm.busy.get() {
                    return;
                }
                ctx_confirm.clear_entry_errors();
                ctx_confirm.clear_feedback_error();
                let snapshot = ctx_confirm.collect_from_entries(false);
                let payload = SystemProxyConfig {
                    enabled: false,
                    ..Default::default()
                };
                run_apply_async(&ctx_confirm, payload, move |c, res| match res {
                    Ok(()) => {
                        c.apply_config(&snapshot, false);
                        let msg = tr(
                            c.loc,
                            "已停用代理并清理 ~/.config/environment.d/60-niridesk-proxy.conf。",
                            "Proxy disabled and 60-niridesk-proxy.conf removed cleanly.",
                        );
                        c.set_ok_feedback(msg, true);
                    }
                    Err(err) => {
                        let msg = format_proxy_disable_error(
                            &strip_extra_format_chars(&err.to_string()),
                            c.loc,
                        );
                        c.set_error_feedback(&msg, true);
                    }
                });
            },
        );
    });
}

/// Wire the header quick-toggle switch with validation on enable and confirmation on disable.
pub(super) fn wire_enable_switch(enable_switch: &gtk4::Switch, ctx: ProxyCardCtx) {
    enable_switch.connect_state_set(move |sw, want| {
        if ctx.syncing_sw.get() {
            return glib::Propagation::Proceed;
        }
        if ctx.runtime.read_only_mode {
            return glib::Propagation::Stop;
        }
        if ctx.busy.get() {
            ctx.set_switch_silently(ctx.committed_enabled.get());
            return glib::Propagation::Stop;
        }
        ctx.clear_entry_errors();
        ctx.clear_feedback_error();

        let candidate = ctx.collect_from_entries(want);
        let effective_cfg = if want {
            match validate_system_proxy_config(&candidate) {
                Ok(validated) => validated,
                Err(err) => {
                    ctx.expand_disclosure();
                    ctx.mark_invalid_fields(&candidate);
                    let msg = format_proxy_enable_validation_error(
                        &strip_extra_format_chars(&err.to_string()),
                        ctx.loc,
                    );
                    ctx.set_error_feedback(&msg, true);
                    ctx.set_switch_silently(ctx.committed_enabled.get());
                    return glib::Propagation::Stop;
                }
            }
        } else {
            candidate
        };

        let ctx_run = ctx.clone();
        let cand_run = effective_cfg;
        let run_toggle = move || {
            if ctx_run.runtime.read_only_mode || ctx_run.busy.get() {
                ctx_run.set_switch_silently(ctx_run.committed_enabled.get());
                return;
            }
            let cfg_done = cand_run.clone();
            run_apply_async(&ctx_run, cand_run, move |c, res| match res {
                Ok(()) => {
                    c.apply_config(&cfg_done, false);
                    let msg = if want {
                        tr(
                            c.loc,
                            "已启用并写入代理环境配置。",
                            "System proxy drop-in enabled.",
                        )
                    } else {
                        tr(
                            c.loc,
                            "已停用代理并清理独立配置片段。",
                            "System proxy drop-in disabled and removed.",
                        )
                    };
                    c.set_ok_feedback(msg, true);
                }
                Err(err) => {
                    c.set_switch_silently(c.committed_enabled.get());
                    let msg = format_proxy_toggle_error(
                        &strip_extra_format_chars(&err.to_string()),
                        c.loc,
                    );
                    c.set_error_feedback(&msg, true);
                }
            });
        };

        if want {
            run_toggle();
        } else {
            let ctx_cancel = ctx.clone();
            confirm_destructive_with_cancel(
                Some(sw),
                tr(
                    ctx.loc,
                    "停用并移除系统代理配置？",
                    "Disable & Remove System Proxy?",
                ),
                tr(
                    ctx.loc,
                    "关闭后将移除 ~/.config/environment.d/60-niridesk-proxy.conf。是否继续？",
                    "Disabling removes ~/.config/environment.d/60-niridesk-proxy.conf. Continue?",
                ),
                tr(ctx.loc, "停用代理", "Disable Proxy"),
                ctx.loc,
                run_toggle,
                move || {
                    ctx_cancel.set_switch_silently(ctx_cancel.committed_enabled.get());
                },
            );
        }
        glib::Propagation::Stop
    });
}
