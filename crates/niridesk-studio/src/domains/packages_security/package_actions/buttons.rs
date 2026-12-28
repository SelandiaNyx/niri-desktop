//! Install entry points. Preserve selected repository identities. Community builds
//! remain interactive and unprivileged so the user can inspect their build scripts.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use niridesk_sys::CommunityBuild;

use super::super::shared::{AppControlShared, DomainSyncHooks};
use super::{Actions, Request};
use crate::domains::{DomainCoordinator, set_pointer};
use crate::runtime::StudioRuntime;

pub(in crate::domains::packages_security) enum Source<'a> {
    Default,
    Repository(&'a str),
    Aur,
}

pub(in crate::domains::packages_security) fn install_button(
    name: &str,
    source: Source<'_>,
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    shared: &AppControlShared,
    hooks: &DomainSyncHooks,
    loc: UiLocale,
) -> gtk4::Button {
    let action = Actions::new(runtime, coord, shared, hooks, loc);
    let button = gtk4::Button::with_label(tr(loc, "安装", "Install"));
    set_pointer(&button);
    let name = name.to_owned();
    if matches!(source, Source::Aur) {
        button.add_css_class("nd-pill-btn");
        if shared.aur_helper.borrow().is_none() {
            button.set_label(tr(loc, "设置助手", "Set up helper"));
            button.set_tooltip_text(Some(tr(
                loc,
                "前往社区软件助手设置",
                "Set up an AUR helper",
            )));
            button.connect_clicked(move |_| {
                action
                    .coord
                    .navigate_to(StudioTab::PackagesSecurity, "pkg-aur-onboarding");
            });
        } else {
            button.set_label(tr(loc, "审阅并构建", "Review and build"));
            button.set_tooltip_text(Some(tr(
                loc,
                "在交互式终端中审阅构建脚本并确认安装",
                "Review the build script and confirm the installation in a terminal",
            )));
            button.connect_clicked(move |button| {
                action.confirm_community_build(button, CommunityBuild::Package(name.clone()))
            });
        }
    } else {
        button.add_css_class("nd-action-primary");
        button.set_tooltip_text(Some(tr(
            loc,
            "查看软件来源、版本和依赖，确认后再安装",
            "Review the source, version and dependencies before installing",
        )));
        let repository = match source {
            Source::Repository(repo) => Some(repo.to_owned()),
            _ => None,
        };
        let request = Request::Install { name, repository };
        button.connect_clicked(move |btn| action.begin(btn, request.clone()));
    }
    if runtime.read_only_mode {
        button.set_sensitive(false);
        button.set_tooltip_text(Some(tr(loc, "只读预览模式", "Read-only preview")));
    }
    button
}
