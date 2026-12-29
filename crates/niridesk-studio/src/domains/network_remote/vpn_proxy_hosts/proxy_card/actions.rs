//! Signal wiring for the net-proxy card. File operations run on the blocking
//! pool against the revision shown to the user. The switch follows a successful
//! read-back, never an intent or an optimistic write. Diagnostic text is chosen
//! by error class so neither credentials nor paths can leak into a toast.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::ProxyProfile;
use niridesk_sys::{SystemOpsError, SystemProxyConfig, validate_system_proxy_config};

use super::sanitize::{
    format_proxy_disable_error, format_proxy_enable_validation_error, format_proxy_probe_error,
    format_proxy_save_error, format_proxy_toggle_error, format_proxy_validation_error,
};
use super::weak_state::ProxyCardCtx;
use crate::domains::confirm_destructive;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Refresh,
    Save,
    Enable,
    Disable,
    Undo,
}

impl Action {
    fn feedback(self, loc: UiLocale) -> &'static str {
        match self {
            Self::Refresh => tr(
                loc,
                "仅管理本文件中的代理变量。其他配置可能覆盖这些设置。",
                "Other configuration files may override these proxy variables.",
            ),
            Self::Undo => tr(loc, "已撤销上次代理更改。", "Last proxy change undone."),
            Self::Disable => tr(
                loc,
                "已移除此配置中的代理变量，其他内容已保留。",
                "Proxy variables removed. Other settings were preserved.",
            ),
            Self::Save | Self::Enable => tr(
                loc,
                "代理设置已保存，重新登录后由用户服务继承。",
                "Proxy settings saved for user services at the next login.",
            ),
        }
    }

    fn failure(self, err: &SystemOpsError, loc: UiLocale) -> String {
        let reason = match err {
            SystemOpsError::Io(io) if io.kind() == std::io::ErrorKind::AlreadyExists => tr(
                loc,
                "文件或撤销记录已变化，请刷新后核对。",
                "The file or undo record changed. Refresh to review it.",
            ),
            SystemOpsError::Validation(_) => tr(
                loc,
                "存在冲突或无法解析的配置，请核对后刷新。",
                "Conflicting or unsupported entries. Review the file and refresh.",
            ),
            SystemOpsError::PermissionDenied(_) => tr(
                loc,
                "配置或备份路径不安全，请核对权限后刷新。",
                "Unsafe settings or backup path. Check permissions and refresh.",
            ),
            _ => tr(
                loc,
                "无法确认文件状态，请刷新后重试。",
                "Could not verify the file. Refresh before retrying.",
            ),
        };
        match self {
            Self::Refresh => format_proxy_probe_error(reason, loc),
            Self::Save => format_proxy_save_error(reason, loc),
            Self::Enable => format_proxy_toggle_error(reason, loc),
            Self::Disable => format_proxy_disable_error(reason, loc),
            Self::Undo => format!("{}{}", tr(loc, "撤销失败。", "Undo failed. "), reason),
        }
    }
}

fn run(ctx: &ProxyCardCtx, action: Action) {
    if ctx.busy.get() || (action != Action::Refresh && !ctx.writable()) {
        return;
    }
    ctx.clear_entry_errors();
    let current = ctx.profile.borrow().clone();
    let mut candidate = SystemProxyConfig::default();
    if matches!(action, Action::Save | Action::Enable) {
        let raw = ctx.collect_from_entries(true);
        let Ok(valid) = validate_system_proxy_config(&raw) else {
            ctx.expand_disclosure();
            ctx.mark_invalid_fields(&raw);
            let detail = tr(
                ctx.loc,
                "请填写至少一个含协议和端口的地址，并检查免代理列表。",
                "Enter at least one proxy URL with a scheme and port. Check the bypass list.",
            );
            let msg = if action == Action::Enable {
                format_proxy_enable_validation_error(detail, ctx.loc)
            } else {
                format_proxy_validation_error(detail, ctx.loc)
            };
            ctx.set_error_feedback(&msg, true);
            return;
        };
        candidate = valid;
    }
    ctx.busy.set(true);
    let generation = ctx.generation.get().saturating_add(1);
    ctx.generation.set(generation);
    ctx.sync_sensitivity();
    let done = ctx.clone();
    ctx.coord.spawn_scoped(
        &ctx.runtime,
        async move {
            tokio::task::spawn_blocking(move || {
                if action == Action::Refresh {
                    return ProxyProfile::load();
                }
                let profile =
                    current.ok_or_else(|| SystemOpsError::Validation("no revision".into()))?;
                if action == Action::Undo {
                    profile.undo()
                } else {
                    profile.save(&candidate)
                }
            })
            .await
            .map_err(|_| SystemOpsError::CommandFailed("proxy worker failed".into()))?
        },
        move |result| {
            if generation != done.generation.get() {
                return;
            }
            done.busy.set(false);
            match result {
                Ok(profile) => {
                    done.apply_config(profile);
                    done.set_ok_feedback(action.feedback(done.loc), action != Action::Refresh);
                }
                Err(err) => done.set_probe_failed(&action.failure(&err, done.loc)),
            }
            done.sync_sensitivity();
        },
    );
}

fn confirm(ctx: &ProxyCardCtx, anchor: &impl IsA<gtk4::Widget>, action: Action) {
    if ctx.busy.get() || (action != Action::Refresh && !ctx.writable()) {
        return;
    }
    let loc = ctx.loc;
    let (title, detail, accept) = match action {
        Action::Refresh => (
            tr(
                loc,
                "舍弃未保存的代理更改？",
                "Discard unsaved proxy changes?",
            ),
            tr(
                loc,
                "刷新将用已保存的设置替换输入内容。",
                "Refreshing replaces your draft with the saved settings.",
            ),
            tr(loc, "刷新", "Refresh"),
        ),
        Action::Disable => (
            tr(loc, "停用此代理配置？", "Disable these proxy settings?"),
            tr(
                loc,
                "仅移除代理和免代理变量。保留其他内容，舍弃未保存的输入。",
                "Remove only proxy and bypass variables. Other entries stay intact. Unsaved input will be discarded.",
            ),
            tr(loc, "停用代理", "Disable"),
        ),
        Action::Undo => (
            tr(loc, "撤销上次代理更改？", "Undo the last proxy change?"),
            tr(
                loc,
                "恢复更改前的文件与权限，舍弃未保存的输入。文件已变化时会停止。",
                "Restore the previous file and permissions and discard unsaved input. Changes made since then block undo.",
            ),
            tr(loc, "撤销", "Undo"),
        ),
        _ => return,
    };
    let generation = ctx.generation.get();
    let next = ctx.clone();
    confirm_destructive(Some(anchor), title, detail, accept, move || {
        if generation == next.generation.get() {
            run(&next, action);
        }
    });
}

pub(super) fn wire_history(refresh: &gtk4::Button, undo: &gtk4::Button, ctx: ProxyCardCtx) {
    run(&ctx, Action::Refresh);
    let refresh_ctx = ctx.clone();
    refresh.connect_clicked(move |button| {
        if refresh_ctx.user_edited.get() {
            confirm(&refresh_ctx, button, Action::Refresh);
        } else {
            run(&refresh_ctx, Action::Refresh);
        }
    });
    undo.connect_clicked(move |button| confirm(&ctx, button, Action::Undo));
}

pub(super) fn wire_save_button(save_btn: &gtk4::Button, ctx: ProxyCardCtx) {
    save_btn.connect_clicked(move |_| run(&ctx, Action::Save));
}

pub(super) fn wire_disable_button(disable_btn: &gtk4::Button, ctx: ProxyCardCtx) {
    disable_btn.connect_clicked(move |btn| confirm(&ctx, btn, Action::Disable));
}

pub(super) fn wire_enable_switch(enable_switch: &gtk4::Switch, ctx: ProxyCardCtx) {
    enable_switch.connect_state_set(move |sw, want| {
        if ctx.syncing_sw.get() {
            return glib::Propagation::Proceed;
        }
        // Reset immediately. A cancellation, failed validation or interrupted
        // operation must leave both GtkSwitch properties at the last known value.
        let committed = ctx.committed_enabled.get();
        ctx.set_switch_silently(committed);
        if ctx.writable() && want != committed {
            if want {
                run(&ctx, Action::Enable);
            } else {
                confirm(&ctx, sw, Action::Disable);
            }
        }
        glib::Propagation::Stop
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices_never_embed_file_errors_or_proxy_values() {
        for action in [
            Action::Refresh,
            Action::Undo,
            Action::Disable,
            Action::Enable,
            Action::Save,
        ] {
            let private = "secret-user:secret-pass";
            let error = SystemOpsError::Validation(private.into());
            for loc in [UiLocale::ZhCn, UiLocale::EnUs] {
                let detail = action.failure(&error, loc);
                assert!(!detail.contains(private));
                assert_eq!(detail.is_ascii(), loc == UiLocale::EnUs);
                assert_eq!(action.feedback(loc).is_ascii(), loc == UiLocale::EnUs);
            }
        }
    }
}
