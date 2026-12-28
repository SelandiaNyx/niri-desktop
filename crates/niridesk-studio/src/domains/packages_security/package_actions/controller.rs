//! Single coordinator for repository and local package transactions. Discard unmounted
//! sources before prompting. Retain only a scoped application hold during actual writes
//! so closing a window cannot interrupt an authorized pacman transaction.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::{
    CacheCleanupPlan, InstallPlan, PackageError, PackageOpOutcome, RemovalPlan, RemovalScope,
    preview_cache_cleanup, preview_package_install, preview_package_removal,
    preview_replacement_removal, preview_repository_install,
};

use super::super::shared::{
    AppControlShared, DomainSyncHooks, confirm_suggested_action, sync_after_package_mutation,
};
use super::{Request, cache, install, message, removal};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

enum Plan {
    Cache(CacheCleanupPlan),
    Install(InstallPlan),
    Remove(RemovalPlan, usize),
}

impl Request {
    async fn preview(self) -> Result<Plan, PackageError> {
        match self {
            Self::Cache => preview_cache_cleanup().await.map(Plan::Cache),
            Self::Install { name, repository } => match repository {
                Some(repo) => preview_repository_install(&repo, &name).await,
                None => preview_package_install(&[name]).await,
            }
            .map(Plan::Install),
            Self::Replaced { old, new } => {
                let plan = preview_replacement_removal(&old, &new).await?;
                Ok(Plan::Remove(plan, 1))
            }
            Self::Package(name) => {
                let plan = preview_package_removal(&[name], RemovalScope::Selected).await?;
                Ok(Plan::Remove(plan, 1))
            }
            Self::Orphans(mut names) => {
                // Further batches always need another preview and confirmation.
                let total = names.len();
                names.truncate(RemovalPlan::MAX_TARGETS);
                let plan = preview_package_removal(&names, RemovalScope::Orphans).await?;
                Ok(Plan::Remove(plan, total))
            }
            Self::Desktop(owner) => Ok(Plan::Remove(owner.preview_removal().await?, 1)),
        }
    }
}

impl Plan {
    async fn apply(self) -> Result<PackageOpOutcome, PackageError> {
        match self {
            Self::Cache(plan) => plan.apply_via_polkit().await,
            Self::Install(plan) => plan.apply_via_polkit().await,
            Self::Remove(plan, _) => plan.apply_via_polkit().await,
        }
    }
}

#[derive(Clone)]
pub(super) struct Actions {
    pub(super) runtime: StudioRuntime,
    pub(super) coord: DomainCoordinator,
    pub(super) shared: AppControlShared,
    pub(super) hooks: DomainSyncHooks,
    pub(super) loc: UiLocale,
}

/// An owned guard drops on every path, including cancelled futures and callbacks
/// skipped by the generation check. Do not queue stale user intent behind a write.
pub(in crate::domains::packages_security) fn acquire(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> Option<tokio::sync::OwnedMutexGuard<()>> {
    if runtime.read_only_mode {
        return None;
    }
    match runtime.package_write_lock.clone().try_lock_owned() {
        Ok(lock) => Some(lock),
        Err(_) => {
            coord.toast(tr(
                loc,
                "请等待当前软件包操作完成。",
                "Wait for the current package operation to finish.",
            ));
            None
        }
    }
}

impl Actions {
    pub(super) fn new(
        runtime: &StudioRuntime,
        coord: &DomainCoordinator,
        shared: &AppControlShared,
        hooks: &DomainSyncHooks,
        loc: UiLocale,
    ) -> Self {
        Self {
            runtime: runtime.clone(),
            coord: coord.clone(),
            shared: shared.clone(),
            hooks: hooks.clone(),
            loc,
        }
    }

    pub(super) fn begin(&self, button: &gtk4::Button, request: Request) {
        let Some(guard) = acquire(&self.runtime, &self.coord, self.loc) else {
            return;
        };
        let anchor = button.downgrade();
        let action = self.clone();
        button.set_sensitive(false);
        let notice = self
            .coord
            .progress_notice(if matches!(request, Request::Cache) {
                tr(self.loc, "正在核对缓存文件…", "Checking cached archives…")
            } else {
                tr(self.loc, "正在检查依赖关系…", "Checking dependencies…")
            });
        self.coord
            .spawn_scoped(&self.runtime, request.preview(), move |result| {
                drop(notice);
                drop(guard);
                let Some(btn) = anchor.upgrade() else { return };
                btn.set_sensitive(true);
                if !btn.is_mapped() {
                    return;
                }
                let Some(window) = btn.root().and_then(|r| r.downcast::<gtk4::Window>().ok())
                else {
                    return;
                };
                if let Some(popover) = btn
                    .ancestor(gtk4::Popover::static_type())
                    .and_then(|w| w.downcast::<gtk4::Popover>().ok())
                {
                    popover.popdown();
                }
                match result {
                    Ok(plan) => action.review(&window, plan),
                    Err(error) => action.report(&window, error),
                }
            });
    }

    fn review(self, window: &gtk4::Window, plan: Plan) {
        let generation = self.coord.generation();
        let host = window.downgrade();
        let loc = self.loc;
        let action = self.clone();
        let confirm = move |approved| {
            if let Some(window) = host.upgrade()
                && window.is_mapped()
                && action.coord.generation() == generation
            {
                action.apply(&window, approved);
            }
        };
        match plan {
            Plan::Cache(plan) => cache::choose(window, plan, loc, move |p| confirm(Plan::Cache(p))),
            Plan::Install(plan) => {
                install::choose(window, plan, loc, move |p| confirm(Plan::Install(p)))
            }
            Plan::Remove(plan, total) => {
                let launchers = removal::launcher_labels(
                    plan.launchers(),
                    &self.shared.library.apps.borrow(),
                    loc,
                );
                removal::choose(window, plan, &launchers, total, loc, move |p| {
                    confirm(Plan::Remove(p, total))
                });
            }
        }
    }

    fn apply(&self, window: &gtk4::Window, plan: Plan) {
        let Some(guard) = acquire(&self.runtime, &self.coord, self.loc) else {
            return;
        };
        let action = self.clone();
        let holding = window.application().map(|app| app.hold());
        let host = window.downgrade();
        let success = match plan {
            Plan::Cache(_) => tr(
                self.loc,
                "已清理旧版本缓存。",
                "Old package archives removed.",
            ),
            Plan::Install(_) => tr(self.loc, "安装完成。", "Installation complete."),
            Plan::Remove(..) => tr(self.loc, "卸载完成。", "Uninstall complete."),
        };
        let notice = self.coord.progress_notice(tr(
            self.loc,
            "正在处理已确认的软件包变更…",
            "Applying the reviewed package changes…",
        ));
        self.coord
            .spawn_scoped(&self.runtime, plan.apply(), move |result| {
                drop(notice);
                let _holding = holding;
                drop(guard);
                let Some(window) = host.upgrade().filter(|w| w.is_mapped()) else {
                    return;
                };
                match result {
                    Ok(_) => {
                        action.coord.toast(success);
                        action.refresh();
                    }
                    Err(error) => action.report(&window, error),
                }
            });
    }

    pub(super) fn refresh(&self) {
        sync_after_package_mutation(
            &self.runtime,
            &self.coord,
            &self.shared,
            &self.hooks,
            self.loc,
            false,
        );
    }

    fn preview_tool(&self, window: &gtk4::Window) {
        let Some(guard) = acquire(&self.runtime, &self.coord, self.loc) else {
            return;
        };
        let host = window.downgrade();
        let action = self.clone();
        let request = Request::Install {
            name: "pacman-contrib".into(),
            repository: None,
        };
        self.coord
            .spawn_scoped(&self.runtime, request.preview(), move |result| {
                drop(guard);
                let Some(window) = host.upgrade().filter(|w| w.is_mapped()) else {
                    return;
                };
                match result {
                    Ok(plan) => action.review(&window, plan),
                    Err(error) => action.report(&window, error),
                }
            });
    }

    fn report(&self, window: &gtk4::Window, error: PackageError) {
        let text = message(self.loc, &error);
        if error == PackageError::CacheToolMissing {
            let host = window.downgrade();
            let generation = self.coord.generation();
            let action = self.clone();
            confirm_suggested_action(
                Some(window),
                tr(self.loc, "需要缓存清理工具", "Cache utility required"),
                &text,
                tr(self.loc, "查看安装清单", "Review installation"),
                move || {
                    if let Some(window) = host.upgrade().filter(|w| w.is_mapped())
                        && action.coord.generation() == generation
                    {
                        action.preview_tool(&window);
                    }
                },
            );
            return;
        }
        if matches!(error, PackageError::NeedsUpgrade | PackageError::Repository) {
            let coord = self.coord.clone();
            let generation = coord.generation();
            let host = window.downgrade();
            // Navigation only. Full system upgrades always require their own confirmation.
            confirm_suggested_action(
                Some(window),
                tr(self.loc, "暂时无法安装", "Installation unavailable"),
                &text,
                tr(self.loc, "查看系统更新", "Review system updates"),
                move || {
                    if coord.generation() == generation
                        && host.upgrade().is_some_and(|w| w.is_mapped())
                    {
                        coord.navigate_to(StudioTab::PackagesSecurity, "pkg-repo-search");
                    }
                },
            );
            return;
        }
        self.coord.toast(&text);
        // After an external change or interruption the inventory may be stale.
        if matches!(
            error,
            PackageError::Changed
                | PackageError::AlreadyInstalled
                | PackageError::TimedOut
                | PackageError::Failed
        ) {
            self.refresh();
        }
    }
}
