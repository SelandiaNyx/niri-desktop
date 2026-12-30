//! Submit the immutable reviewed document and draft exactly once. The manager
//! compares the file and history under lock. Only a matching read-back can
//! replace the editor buffer. Reload failure is separate from write failure.

use super::super::diff_validate::{conflict_message, is_conflict};
use super::super::helpers::{
    LiveReloadOutcome, UndoErrorKind, classify_undo_error, format_save_success_message,
    format_undo_success_message, try_app_reload,
};
use super::super::session::{Editor, Phase};
use super::{Change, ConfigMutationTargets, Review};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{ConfigBackupMeta, ConfigDocument, SystemOpsError};
use std::rc::Rc;

struct Receipt {
    saved: ConfigDocument,
    backups: Vec<ConfigBackupMeta>,
    reload: Applied,
    tunables: bool,
}

enum Applied {
    Niri { included: bool, observed: bool },
    Other(LiveReloadOutcome),
}

fn matches_review(target: Option<Option<&str>>, actual: Option<&str>) -> bool {
    target == Some(actual)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Published {
    Created,
    Updated { admin: bool },
    Removed,
    Restored,
    NoHistory,
}

fn receipt_message(
    published: Published,
    reload: LiveReloadOutcome,
    loc: UiLocale,
) -> (bool, String) {
    // IPC and process diagnostics may contain unrelated data. Never display
    // them in toasts even if the common formatter could sanitize their shape.
    let safe = match reload {
        LiveReloadOutcome::Failed(_) => LiveReloadOutcome::Failed(
            tr(loc, "请检查关联服务状态。", "Check the affected service.").into(),
        ),
        other => other,
    };
    let warn = matches!(
        safe,
        LiveReloadOutcome::Failed(_) | LiveReloadOutcome::MissingTool(_)
    );
    let description = match published {
        Published::Restored => return format_undo_success_message(&safe, loc),
        Published::Updated { admin } => return format_save_success_message(admin, &safe, loc),
        Published::Created => tr(
            loc,
            "已创建配置文件。撤销会移除本次创建的文件。",
            "File created. Undo will remove the new file.",
        ),
        Published::Removed => tr(
            loc,
            "已撤销首次创建并删除文件。",
            "Creation undone and file removed.",
        ),
        Published::NoHistory => tr(
            loc,
            "文件已保存，当前没有可用的撤销记录。",
            "File saved. No undo record is available for this revision.",
        ),
    };
    if warn {
        let suffix = tr(
            loc,
            "关联程序未重新载入。",
            " The affected app did not reload.",
        );
        (true, format!("{description}{suffix}"))
    } else {
        (published == Published::NoHistory, description.into())
    }
}

impl Editor {
    pub(super) fn commit(self: &Rc<Self>, review: Review, acknowledged: bool) {
        let Review {
            document,
            change,
            niri: reviewed,
            ..
        } = review;
        if self.gate.phase() != Phase::Confirming || !self.allows(&document, &change) {
            self.finish();
            return;
        }
        let revision = self.start(Phase::Writing);
        let loc = self.loc;
        let undo = matches!(change, Change::Undo);
        let targets = ConfigMutationTargets::from_entry(document.entry());
        let manager = self.runtime.config_mgr.clone();
        let niri = self.runtime.niri.clone();
        let socket = self.runtime.socket_path.clone();
        let weak = Rc::downgrade(self);
        let before = document.clone();
        self.status(
            tr(
                loc,
                "正在核对文件并提交已确认的更改…",
                "Verifying and applying the reviewed changes…",
            ),
            false,
        );
        let write = async move {
            // A KDL review owns its passive monitor. Never reload the
            // current compositor, shell or input method from this branch.
            let (saved, report) = match (targets.is_niri, reviewed) {
                (true, Some(review)) => {
                    let included = review.included();
                    let (saved, observed) =
                        review.apply(&manager, niri.as_ref(), acknowledged).await?;
                    (saved, Some(Applied::Niri { included, observed }))
                }
                (false, None) => {
                    let saved = match &change {
                        Change::Save(draft) => manager.save_document(&document, draft).await?,
                        Change::Undo => manager.undo_document(&document).await?,
                    };
                    (saved, None)
                }
                _ => return Err(SystemOpsError::Validation("review scope changed".into())),
            };
            let actual = saved.exists().then(|| saved.text());
            if saved.entry().id != document.entry().id
                || saved.entry().path != document.entry().path
                || !matches_review(change.target(&document), actual)
            {
                return Err(SystemOpsError::CommandFailed(
                    "config-readback-failed".into(),
                ));
            }
            let reload = match report {
                Some(status) => status,
                None => Applied::Other(
                    try_app_reload(targets.is_fcitx, targets.is_shell_state, socket).await,
                ),
            };
            let id = saved.entry().id.clone();
            let backups = tokio::task::spawn_blocking(move || manager.list_backups(&id))
                .await
                .unwrap_or_default();
            let tunables = targets.needs_tunable_sync;
            Ok(Receipt {
                saved,
                reload,
                backups,
                tunables,
            })
        };
        self.coord
            .spawn_scoped(&self.runtime, write, move |result| {
                let Some(ed) = weak.upgrade().filter(|e| e.accepts(revision, &before)) else {
                    return;
                };
                match result {
                    Ok(receipt) => ed.apply_receipt(undo, before.exists(), receipt),
                    Err(err) => ed.rejected(undo, &err),
                }
            });
    }

    fn apply_receipt(self: &Rc<Self>, undo: bool, existed: bool, receipt: Receipt) {
        let Receipt {
            saved,
            reload,
            backups,
            tunables,
        } = receipt;
        let published = match (undo, saved.exists(), existed, saved.can_undo()) {
            (true, false, _, _) => Published::Removed,
            (true, true, _, _) => Published::Restored,
            (false, _, _, false) => Published::NoHistory,
            (false, _, false, true) => Published::Created,
            (false, _, true, true) => Published::Updated {
                admin: saved.entry().requires_polkit,
            },
        };
        let (warn, message) = match reload {
            Applied::Other(reload) => receipt_message(published, reload, self.loc),
            Applied::Niri { included, observed } => {
                let text = match published {
                    Published::Created => tr(
                        self.loc,
                        "已创建文件。撤销前会检查主配置能否在移除文件后继续使用。",
                        "File created. Undo checks that the main configuration works without this file.",
                    ),
                    Published::Updated { .. } => tr(
                        self.loc,
                        "已保存文件并保留备份。",
                        "File saved with a backup.",
                    ),
                    Published::Restored => {
                        tr(self.loc, "已恢复上次备份。", "Previous backup restored.")
                    }
                    Published::Removed => tr(
                        self.loc,
                        "已撤销首次创建并删除文件。",
                        "Creation undone and file removed.",
                    ),
                    Published::NoHistory => tr(
                        self.loc,
                        "文件已保存，当前无法撤销。",
                        "File saved. Undo is unavailable.",
                    ),
                };
                let detail = super::niri::receipt(self.loc, included, observed);
                (
                    published == Published::NoHistory || included && !observed,
                    format!("{text}{detail}"),
                )
            }
        };
        let id = saved.entry().id.clone();
        self.install(saved, backups);
        if let Some(hooks) = self.hooks.upgrade() {
            if tunables {
                hooks.trigger_sync_tunables(&id);
            }
            hooks.trigger_refresh_backup_archive();
        }
        self.status(&message, warn);
        self.coord.toast(&message);
        self.finish();
    }

    fn rejected(self: &Rc<Self>, undo: bool, err: &SystemOpsError) {
        // Timeout or failed readback is indeterminate. Never retry or reload
        // automatically: keep the draft and block writes until explicit reload.
        if crate::domains::config_write_error::outcome_uncertain(err) {
            self.conflict.set(true);
        }
        let stale = is_conflict(err) || undo && classify_undo_error(err) == UndoErrorKind::NoBackup;
        if stale {
            self.conflict.set(true);
            self.status(conflict_message(self.loc), true);
            self.coord.toast(conflict_message(self.loc));
        } else {
            self.show_error(err);
        }
        self.finish();
        if stale {
            self.compare_disk();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_empty_file_is_never_a_successful_first_creation_undo() {
        assert!(!matches_review(None, None));
        assert!(!matches_review(Some(None), Some("")));
        assert!(matches_review(Some(None), None));
        assert!(!matches_review(Some(Some("")), None));
        assert!(matches_review(Some(Some("")), Some("")));
        assert!(!matches_review(Some(Some("edited\n")), Some("edited")));
        assert!(matches_review(Some(Some("edited\n")), Some("edited\n")));
    }

    #[test]
    fn reload_failure_keeps_the_successful_commit_and_omits_diagnostics() {
        for loc in UiLocale::ALL {
            for published in [
                Published::Updated { admin: false },
                Published::Created,
                Published::NoHistory,
                Published::Removed,
                Published::Restored,
            ] {
                let (warn, message) = receipt_message(
                    published,
                    LiveReloadOutcome::Failed("test-secret".into()),
                    loc,
                );
                assert!(warn);
                assert!(!message.contains("test-secret"));
                if published == Published::Removed {
                    assert!(message.contains(tr(loc, "删除文件", "file removed")));
                }
            }
        }
    }
}
