//! Signal wiring for the net-proxy card. File operations run on the blocking
//! pool against the revision shown to the user. The switch follows a successful
//! read-back, never an intent or an optimistic write. Diagnostic text is chosen
//! by error class so neither credentials nor paths can leak into a toast.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::net_advanced::{ProxyProfile, ProxyReview};
use niridesk_sys::{SystemOpsError, SystemProxyConfig, validate_system_proxy_config};

use super::impact;
use super::sanitize::{
    format_proxy_disable_error, format_proxy_enable_validation_error, format_proxy_probe_error,
    format_proxy_save_error, format_proxy_toggle_error, format_proxy_validation_error,
};
use super::weak_state::ProxyCardCtx;
use crate::domains::{confirm_action, confirm_destructive};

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
                "代理文件已核对。重新登录后，用户服务可以继承这些变量。",
                "Saved file verified. User services can inherit these variables after login.",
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

#[derive(Clone, Copy)]
struct Ticket {
    generation: u64,
    draft: u64,
    visit: u64,
}

impl Ticket {
    fn current(ctx: &ProxyCardCtx) -> Self {
        Self {
            generation: ctx.generation.get(),
            draft: ctx.draft.get(),
            visit: ctx.visit.get(),
        }
    }
    fn matches(self, ctx: &ProxyCardCtx) -> bool {
        self.generation == ctx.generation.get()
            && self.draft == ctx.draft.get()
            && self.visit == ctx.visit.get()
    }
    fn start(ctx: &ProxyCardCtx) -> Option<Self> {
        if ctx.busy.get() || ctx.runtime.read_only_mode || !mapped(ctx) {
            return None;
        }
        ctx.busy.set(true);
        ctx.generation.set(ctx.generation.get().wrapping_add(1));
        ctx.sync_sensitivity();
        Some(Self::current(ctx))
    }
    fn finish(self, ctx: &ProxyCardCtx) -> bool {
        if ctx.generation.get() != self.generation {
            return false;
        }
        ctx.busy.set(false);
        ctx.sync_sensitivity();
        true
    }
}

fn mapped(ctx: &ProxyCardCtx) -> bool {
    ctx.widgets
        .refresh_btn
        .upgrade()
        .is_some_and(|b| b.is_mapped())
}

fn worker_error(_: tokio::task::JoinError) -> SystemOpsError {
    SystemOpsError::CommandFailed("proxy worker failed".into())
}

/// A snapshot is transferred to the worker when committing. Changes
/// made after review cannot substitute a different draft or undo target.
fn execute(ctx: &ProxyCardCtx, action: Action, plan: Option<ProxyReview>) {
    let Some(ticket) = Ticket::start(ctx) else {
        return;
    };
    let unchanged = plan.as_ref().is_some_and(ProxyReview::unchanged);
    let done = ctx.clone();
    ctx.coord.spawn_scoped(
        &ctx.runtime,
        async move {
            tokio::task::spawn_blocking(move || match plan {
                Some(review) => review.commit(),
                None => ProxyProfile::load(),
            })
            .await
            .map_err(worker_error)?
        },
        move |result| apply_result(&done, ticket, action, unchanged, result),
    );
}

fn apply_result(
    ctx: &ProxyCardCtx,
    ticket: Ticket,
    action: Action,
    unchanged: bool,
    result: Result<ProxyProfile, SystemOpsError>,
) {
    if !ticket.finish(ctx) {
        return;
    }
    // Even a programmatic edit or delayed paste must survive a background
    // refresh. A stale draft cannot authorize another save.
    let loc = ctx.loc;
    if ctx.draft.get() != ticket.draft {
        ctx.set_probe_failed(tr(
            loc,
            "操作期间输入已变化，已保留草稿。请刷新核对保存结果。",
            "Input changed during the operation. Your draft is intact. Refresh to check the file.",
        ));
        ctx.sync_sensitivity();
        return;
    }
    if ticket.visit != ctx.visit.get() && (action == Action::Refresh || result.is_ok()) {
        // An accepted write can finish while its card is hidden. Never
        // publish a pre-navigation snapshot on a new visit. Re-read after
        // success, but keep a failed commit's draft available for recovery.
        if action != Action::Refresh {
            ctx.user_edited.set(false);
        }
        if mapped(ctx) && !ctx.user_edited.get() {
            execute(ctx, Action::Refresh, None);
        }
        return;
    }
    match result {
        Ok(profile) => {
            let detail = if unchanged {
                tr(
                    loc,
                    "已核对文件，没有需要保存的变化。",
                    "File verified. No settings changed.",
                )
            } else {
                action.feedback(loc)
            };
            let extra = impact::warning(loc, profile.has_single_alias(), profile.bypasses_all());
            ctx.apply_config(profile);
            ctx.set_ok_feedback(&format!("{detail}{extra}"), action != Action::Refresh);
        }
        Err(err) => ctx.set_probe_failed(&action.failure(&err, loc)),
    }
    ctx.sync_sensitivity();
}

fn refresh(ctx: &ProxyCardCtx, button: &gtk4::Button) {
    if ctx.runtime.read_only_mode || ctx.busy.get() || !mapped(ctx) {
        return;
    }
    if !ctx.user_edited.get() {
        execute(ctx, Action::Refresh, None);
        return;
    }
    let ticket = Ticket::current(ctx);
    let next = ctx.clone();
    let loc = ctx.loc;
    confirm_destructive(
        Some(button),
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
        move || {
            if ticket.matches(&next) {
                execute(&next, Action::Refresh, None)
            }
        },
    );
}

fn candidate(ctx: &ProxyCardCtx, action: Action) -> Option<SystemProxyConfig> {
    if !matches!(action, Action::Save | Action::Enable) {
        return Some(SystemProxyConfig::default());
    }
    let raw = ctx.collect_from_entries()?;
    match validate_system_proxy_config(&raw) {
        Ok(valid) => Some(valid),
        Err(_) => {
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
            None
        }
    }
}

fn review(ctx: &ProxyCardCtx, action: Action) {
    if !ctx.writable() || !mapped(ctx) {
        return;
    }
    ctx.clear_entry_errors();
    let Some(input) = candidate(ctx, action) else {
        return;
    };
    let Some(current) = ctx.profile.borrow().clone() else {
        return;
    };
    let Some(ticket) = Ticket::start(ctx) else {
        return;
    };
    let next = ctx.clone();
    ctx.coord.spawn_scoped(
        &ctx.runtime,
        async move {
            tokio::task::spawn_blocking(move || {
                if action == Action::Undo {
                    current.review_undo()
                } else {
                    current.review(&input)
                }
            })
            .await
            .map_err(worker_error)?
        },
        move |result| {
            if !ticket.finish(&next) || !ticket.matches(&next) || !mapped(&next) {
                return;
            }
            match result {
                Ok(plan) if plan.unchanged() => execute(&next, action, Some(plan)),
                Ok(plan) => confirm(&next, ticket, action, plan),
                Err(error) => next.set_error_feedback(&action.failure(&error, next.loc), true),
            }
        },
    );
}

fn confirm(ctx: &ProxyCardCtx, ticket: Ticket, action: Action, plan: ProxyReview) {
    let Some(anchor) = ctx.widgets.refresh_btn.upgrade() else {
        return;
    };
    let loc = ctx.loc;
    let destructive = matches!(action, Action::Disable | Action::Undo);
    let (title, accept) = match action {
        Action::Save | Action::Enable => (
            tr(
                loc,
                "保存并启用此代理配置？",
                "Save and enable these proxy settings?",
            ),
            tr(loc, "保存并启用", "Save & Enable"),
        ),
        Action::Disable => (
            tr(loc, "停用此代理配置？", "Disable these proxy settings?"),
            tr(loc, "停用代理", "Disable"),
        ),
        Action::Undo => (
            tr(loc, "撤销上次代理更改？", "Undo the last proxy change?"),
            tr(loc, "撤销", "Undo"),
        ),
        Action::Refresh => return,
    };
    let detail = impact::detail(
        loc,
        &plan,
        action == Action::Undo,
        destructive && ctx.user_edited.get(),
    );
    let next = ctx.clone();
    let commit = move || {
        if ticket.matches(&next) && next.writable() {
            execute(&next, action, Some(plan))
        } else if mapped(&next) {
            next.set_error_feedback(
                tr(
                    loc,
                    "输入或文件版本已变化，请重新确认。",
                    "The draft or file changed. Review the change again.",
                ),
                true,
            )
        }
    };
    if destructive {
        confirm_destructive(Some(&anchor), title, &detail, accept, commit)
    } else {
        confirm_action(Some(&anchor), title, &detail, accept, commit)
    }
}

pub(super) fn wire_history(refresh_button: &gtk4::Button, undo: &gtk4::Button, ctx: ProxyCardCtx) {
    if ctx.runtime.read_only_mode {
        if let Some(badge) = ctx.widgets.state_badge.upgrade() {
            badge.set_text(tr(ctx.loc, "只读预览", "Preview"))
        }
        ctx.set_ok_feedback(
            tr(
                ctx.loc,
                "预览不会读取真实代理配置。",
                "Preview does not read proxy settings.",
            ),
            false,
        );
        ctx.sync_sensitivity();
        return;
    }
    // Never read the drop-in just because Studio initialized another
    // panel. Leaving invalidates dialogs, not a write already confirmed.
    let enter = ctx.clone();
    refresh_button.connect_map(move |_| {
        if !enter.user_edited.get() {
            execute(&enter, Action::Refresh, None)
        }
    });
    let draft = ctx.visit.clone();
    refresh_button.connect_unmap(move |_| draft.set(draft.get().wrapping_add(1)));
    let reader = ctx.clone();
    refresh_button.connect_clicked(move |button| refresh(&reader, button));
    undo.connect_clicked(move |_| review(&ctx, Action::Undo));
}
pub(super) fn wire_save_button(save_btn: &gtk4::Button, ctx: ProxyCardCtx) {
    save_btn.connect_clicked(move |_| review(&ctx, Action::Save));
}
pub(super) fn wire_disable_button(disable_btn: &gtk4::Button, ctx: ProxyCardCtx) {
    disable_btn.connect_clicked(move |_| review(&ctx, Action::Disable));
}
pub(super) fn wire_enable_switch(enable_switch: &gtk4::Switch, ctx: ProxyCardCtx) {
    enable_switch.connect_state_set(move |_, want| {
        if ctx.syncing_sw.get() {
            return glib::Propagation::Proceed;
        }
        let committed = ctx.committed_enabled.get();
        ctx.set_switch_silently(committed);
        if want != committed {
            review(
                &ctx,
                if want {
                    Action::Enable
                } else {
                    Action::Disable
                },
            )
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
