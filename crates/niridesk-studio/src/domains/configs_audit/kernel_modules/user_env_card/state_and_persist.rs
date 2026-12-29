//! The environment card binds each intent to its last successfully read file.
//! Refresh, edit, delete and undo share a background runner. A failed check
//! invalidates the view until a successful refresh. No filesystem operations
//! run on the GTK thread. Only weak widgets cross callback boundaries.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::arch_mirrors_bundle::UserEnvironment;
use niridesk_sys::{SystemOpsError, UserEnvEntry};

use super::super::super::ConfigsAuditHooks;
use super::format_and_sanitize::{
    USER_ENV_PATH_MAX_CHARS, default_user_env_status_copy, format_user_env_io_error,
    sanitize_user_env_display,
};
use super::widgets::WeakUserEnvWidgets;
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(super) type WeakVoidSyncHook = Weak<RefCell<Option<Rc<dyn Fn()>>>>;
pub(super) type PersistVarsFn = Rc<dyn Fn(Action)>;

/// UI actions specify one row, never an entire replacement file. The backend
/// compares against the original revision including hidden, unsupported lines.
pub(super) enum Action {
    Load,
    Refresh,
    Update(UserEnvEntry),
    Delete(String),
    Undo,
}

impl Action {
    fn notification(&self, loc: UiLocale) -> Option<&'static str> {
        Some(match self {
            Self::Load => return None,
            Self::Refresh => tr(loc, "已刷新会话环境变量。", "Session variables refreshed."),
            Self::Delete(_) => tr(loc, "已删除会话环境变量。", "Session variable removed."),
            Self::Update(_) => tr(loc, "已保存会话环境变量。", "Session variable saved."),
            Self::Undo => tr(
                loc,
                "已撤销上次环境变量更改。",
                "Last environment change undone.",
            ),
        })
    }

    fn mutates(&self) -> bool {
        !matches!(self, Self::Load | Self::Refresh)
    }

    fn apply(self, profile: Option<UserEnvironment>) -> Result<UserEnvironment, SystemOpsError> {
        if !self.mutates() {
            return UserEnvironment::load();
        }
        let current =
            profile.ok_or_else(|| SystemOpsError::Validation("missing revision".into()))?;
        if matches!(self, Self::Undo) {
            return current.undo();
        }
        let mut next = current.entries().to_vec();
        match self {
            Self::Update(entry) => {
                if let Some(old) = next.iter_mut().find(|var| var.key == entry.key) {
                    *old = entry;
                } else {
                    next.push(entry);
                }
            }
            Self::Delete(key) => next.retain(|var| var.key != key),
            _ => return Err(SystemOpsError::Validation("invalid action".into())),
        }
        current.save(&next)
    }
}

#[derive(Clone, Default)]
pub(super) struct UserEnvState {
    pub(super) vars: Rc<RefCell<Vec<UserEnvEntry>>>,
    pub(super) probed_once: Rc<Cell<bool>>,
    pub(super) loaded_ok: Rc<Cell<bool>>,
    pub(super) busy: Rc<Cell<bool>>,
    pub(super) load_gen: Rc<Cell<u64>>,
    profile: Rc<RefCell<Option<UserEnvironment>>>,
}

impl UserEnvState {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn next_gen(&self) -> u64 {
        let next = self.load_gen.get().wrapping_add(1);
        self.load_gen.set(next);
        next
    }

    pub(super) fn can_undo(&self) -> bool {
        self.profile
            .borrow()
            .as_ref()
            .is_some_and(UserEnvironment::can_undo)
    }

    fn replace_profile(&self, next: Option<UserEnvironment>) {
        self.probed_once.set(true);
        self.loaded_ok.set(next.is_some());
        *self.vars.borrow_mut() = next
            .as_ref()
            .map(|p| p.entries().to_vec())
            .unwrap_or_default();
        *self.profile.borrow_mut() = next;
    }
}

pub(super) fn invoke_render_weak(weak_slot: &WeakVoidSyncHook) {
    // Drop the borrow before invoking re-entrant GTK signals.
    let cb = weak_slot.upgrade().and_then(|s| s.borrow().clone());
    if let Some(f) = cb {
        f();
    }
}

fn failure(err: &SystemOpsError, loc: UiLocale, writing: bool, undo: bool) -> String {
    // Native errors may include values, paths or credentials. Use only the
    // classification to decide what the user can safely do next.
    let detail = match err {
        SystemOpsError::Io(io) if io.kind() == std::io::ErrorKind::AlreadyExists => tr(
            loc,
            "文件或撤销记录已变化，请刷新后核对。",
            "The file or undo record changed. Refresh to review it.",
        ),
        SystemOpsError::Validation(_) => tr(
            loc,
            "存在重复项或无法安全编辑的值，请核对配置后刷新。",
            "Duplicate or unsupported values. Review the configuration and refresh.",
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
    if undo {
        format!("{}{}", tr(loc, "撤销失败。", "Undo failed. "), detail)
    } else {
        format_user_env_io_error(loc, writing, detail)
    }
}

fn show_success(weak: &WeakUserEnvWidgets, profile: &UserEnvironment, loc: UiLocale, clear: bool) {
    if let Some(path) = weak.path_label.upgrade() {
        path.set_text(&sanitize_user_env_display(
            &profile.path().display().to_string(),
            USER_ENV_PATH_MAX_CHARS,
        ));
    }
    if clear {
        // Clear the value first so clearing a secret-looking key cannot reveal
        // the old value through a visibility-change signal.
        for entry in [&weak.val_entry, &weak.key_entry] {
            if let Some(input) = entry.upgrade() {
                input.set_text("");
            }
        }
    }
    if let Some(label) = weak.status_lbl.upgrade() {
        label.remove_css_class("error");
        label.set_text(if profile.has_proxy_overrides() {
            tr(
                loc,
                "已保留手写代理变量。它们可能覆盖系统代理卡片中的设置。",
                "Existing proxy variables were preserved and may override the proxy card.",
            )
        } else {
            default_user_env_status_copy(loc)
        });
    }
}

pub(super) fn build_persist_vars_fn(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    hooks: &ConfigsAuditHooks,
    loc: UiLocale,
    weak: WeakUserEnvWidgets,
    state: &UserEnvState,
    render: WeakVoidSyncHook,
) -> PersistVarsFn {
    let rt = runtime.clone();
    let coord = coord.clone();
    let hooks = hooks.clone();
    let st = state.clone();

    Rc::new(move |action| {
        let writing = action.mutates();
        let undo = matches!(action, Action::Undo);
        if st.busy.get()
            || (writing && (rt.read_only_mode || !st.loaded_ok.get()))
            || (undo && !st.can_undo())
        {
            return;
        }
        let clear = !matches!(action, Action::Delete(_) | Action::Load);
        let notice = action.notification(loc);
        st.busy.set(true);
        let generation = st.next_gen();
        let profile = st.profile.borrow().clone();
        invoke_render_weak(&render);

        let done = st.clone();
        let ui = weak.clone();
        let notify = coord.clone();
        let catalog = hooks.clone();
        let rerender = render.clone();
        coord.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || action.apply(profile))
                    .await
                    .map_err(|_| {
                        SystemOpsError::CommandFailed("environment worker failed".into())
                    })?
            },
            move |res| {
                if generation != done.load_gen.get() {
                    return;
                }
                done.busy.set(false);
                match res {
                    Ok(reloaded) => {
                        show_success(&ui, &reloaded, loc, clear);
                        done.replace_profile(Some(reloaded));
                        if writing {
                            catalog.trigger_refresh_editor_catalog();
                        }
                        if let Some(msg) = notice {
                            notify.toast(msg);
                        }
                    }
                    Err(err) => {
                        done.replace_profile(None);
                        let msg = failure(&err, loc, writing, undo);
                        if let Some(label) = ui.status_lbl.upgrade() {
                            label.add_css_class("error");
                            label.set_text(&msg);
                        }
                        notify.toast(&msg);
                    }
                }
                invoke_render_weak(&rerender);
            },
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_write_without_a_checked_revision_and_no_raw_errors() {
        for action in [
            Action::Undo,
            Action::Delete("EDITOR".into()),
            Action::Update(UserEnvEntry {
                key: "EDITOR".into(),
                value: "vim".into(),
            }),
        ] {
            assert!(action.mutates());
            assert!(action.apply(None).is_err());
        }
        let raw = "TEST_TOKEN=fixture-value";
        let err = SystemOpsError::Validation(raw.into());
        for loc in UiLocale::ALL {
            for (write, undo) in [(false, false), (true, false), (true, true)] {
                let detail = failure(&err, loc, write, undo);
                assert!(!detail.contains(raw));
                assert_eq!(detail.is_ascii(), loc == UiLocale::EnUs);
            }
        }
    }
}
