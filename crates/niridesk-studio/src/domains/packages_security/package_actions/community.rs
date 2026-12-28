//! User-initiated AUR sessions. Viewing helper sources runs no build steps. Keep
//! raw text selectable and request a second confirmation before an interactive build.
//! Terminal lifetime is bounded by the backend and never substitutes for a local rescan.

use gtk4::prelude::*;
use libadwaita::prelude::{AlertDialogExt, AlertDialogExtManual};
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{AurHelperChoice, CommunityBuild, review_aur_helper};

use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::{Actions, acquire};
use crate::domains::DomainCoordinator;
use crate::runtime::StudioRuntime;

pub(in crate::domains::packages_security) fn wire_helper_review(
    button: &gtk4::Button,
    choice: AurHelperChoice,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) {
    let actions = Actions::new(runtime, coord, shared, hooks, loc);
    button.connect_clicked(move |button| {
        if actions.runtime.read_only_mode {
            return;
        }
        let button_w = button.downgrade();
        let done = actions.clone();
        button.set_sensitive(false);
        let notice = actions.coord.progress_notice(tr(
            loc,
            "正在下载构建脚本供审阅…",
            "Downloading the recipe for review…",
        ));
        actions
            .coord
            .spawn_scoped(&actions.runtime, review_aur_helper(choice), move |result| {
                drop(notice);
                let Some(button) = button_w.upgrade() else {
                    return;
                };
                button.set_sensitive(true);
                if !button.is_mapped() {
                    return;
                }
                match result {
                    Ok(recipe) => {
                        done.confirm_community_build(&button, CommunityBuild::Helper(recipe))
                    }
                    Err(_) => done.coord.toast(tr(
                        loc,
                        "无法完整读取构建文件，已停止。请检查网络和构建工具。",
                        "Could not verify all build files. Check the network and build tools.",
                    )),
                }
            });
    });
}

impl Actions {
    pub(super) fn confirm_community_build(&self, button: &gtk4::Button, build: CommunityBuild) {
        if self.runtime.read_only_mode || !button.is_mapped() {
            return;
        }
        let Some(window) = button
            .root()
            .and_then(|r| r.downcast::<gtk4::Window>().ok())
        else {
            return;
        };
        let loc = self.loc;
        let name = match &build {
            CommunityBuild::Helper(recipe) => recipe.choice().package_name(),
            CommunityBuild::Package(name) => name.as_str(),
        };
        let heading = match loc {
            UiLocale::ZhCn => format!("审阅社区软件包 {name}"),
            UiLocale::EnUs => format!("Review community package {name}"),
        };
        let dialog = libadwaita::AlertDialog::builder()
            .heading(heading)
            .body(tr(
                loc,
                "社区脚本会以你的身份运行，可访问个人文件。请先核对来源和代码。仅在信任时继续，构建和安装在交互式终端中确认。",
                "Community scripts run as you and can access your files. Check the source and code before proceeding. Continue only if trusted. Review build and install prompts in the terminal.",
            ))
            .build();
        if let CommunityBuild::Helper(recipe) = &build {
            let scroll = gtk4::ScrolledWindow::builder()
                .hscrollbar_policy(gtk4::PolicyType::Never)
                .min_content_height(248)
                .build();
            let files = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
            for (file, text) in recipe.files() {
                let name = gtk4::Label::new(Some(file));
                name.add_css_class("nd-row-title");
                name.add_css_class("nd-user-content");
                name.set_wrap(true);
                name.set_max_width_chars(36);
                name.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
                name.set_xalign(0.0);
                files.append(&name);
                let view = gtk4::TextView::builder()
                    .monospace(true)
                    .editable(false)
                    .cursor_visible(false)
                    .wrap_mode(gtk4::WrapMode::WordChar)
                    .build();
                view.add_css_class("nd-user-content");
                view.buffer().set_text(text);
                files.append(&view);
            }
            scroll.set_child(Some(&files));
            dialog.set_extra_child(Some(&scroll));
        }
        dialog.add_response("cancel", tr(loc, "取消", "Cancel"));
        dialog.add_response("build", tr(loc, "继续构建", "Continue to build"));
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let generation = self.coord.generation();
        let caller = self.clone();
        let host = window.downgrade();
        dialog.choose(
            Some(&window),
            gtk4::gio::Cancellable::NONE,
            move |response| {
                if response != "build" || caller.coord.generation() != generation {
                    return;
                }
                let Some(host) = host.upgrade().filter(|w| w.is_mapped()) else {
                    return;
                };
                let Some(guard) = acquire(&caller.runtime, &caller.coord, loc) else {
                    return;
                };
                let hold = host.application().map(|app| app.hold());
                let done = caller.clone();
                caller
                    .coord
                    .toast(tr(loc, "正在启动交互式构建…", "Opening interactive build…"));
                caller
                    .coord
                    .spawn_scoped(&caller.runtime, build.run(), move |status| {
                        let _hold = hold;
                        drop(guard);
                        done.coord.toast(match status {
                            Ok(true) => tr(
                                loc,
                                "构建会话已结束，正在核对安装状态。",
                                "Build session ended. Checking installed packages.",
                            ),
                            Ok(false) => tr(
                                loc,
                                "构建未正常结束，正在核对安装状态。",
                                "Build did not finish normally. Checking installed packages.",
                            ),
                            Err(_) => tr(
                                loc,
                                "无法完成构建，请检查终端和构建工具。",
                                "Could not finish the session. Check the terminal and build tools.",
                            ),
                        });
                        done.refresh();
                    });
            },
        );
    }
}
