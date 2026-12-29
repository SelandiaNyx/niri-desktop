//! Local account list & curated desktop group toggle pills for `users_biometrics_ui`.
//!
//! - **What this file owns**: `CURATED_GROUPS`, last-`wheel`-admin lockout helpers, bilingual
//!   group confirmation text, rendering `ManagedUserAccount` rows (or empty state) with
//!   `.nd-user-content`, and confirming/executing async Polkit group membership changes.
//! - **Explicitly does NOT own**: `fprintd` PAM switches (`fprintd_section.rs`), locale/vconsole
//!   editing (`locale_section.rs`), or Polkit execution (`niridesk-sys`).
//! - **Safety & degradation boundaries**: Read-only mode disables every pill button; refresh
//!   callbacks use `WeakRefreshSlot` so row closures never form reference cycles with the card.
//!   Displayed usernames, shells, and group labels pass through canonical Bidi/control sanitization
//!   while raw `acct.username` is preserved verbatim for backend Polkit calls.

use std::fmt::Display;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{ManagedUserAccount, set_user_group_membership_via_polkit};

use crate::domains::{
    DomainCoordinator, build_empty_state, build_list_row, clear_box_children, confirm_action,
    make_pill_button,
};
use crate::runtime::StudioRuntime;

use super::sanitize::{
    MAX_GROUP_CHARS, MAX_SHELL_CHARS, MAX_USERNAME_CHARS, format_error_toast,
    sanitize_display_text, sanitize_field_or_fallback,
};
use super::{WeakRefreshSlot, trigger_refresh};

pub(super) const CURATED_GROUPS: &[&str] = &[
    "wheel", "video", "input", "render", "docker", "libvirt", "tss",
];

pub(super) fn count_wheel_admins(users: &[ManagedUserAccount]) -> usize {
    users
        .iter()
        .filter(|u| u.groups.iter().any(|g| g == "wheel"))
        .count()
}

pub(super) fn is_locked_last_wheel(group: &str, has_group: bool, wheel_admins: usize) -> bool {
    group == "wheel" && has_group && wheel_admins <= 1
}

pub(super) fn format_user_row_title(username: &str, uid: u32) -> String {
    let safe_user = sanitize_field_or_fallback(username, MAX_USERNAME_CHARS);
    format!("{safe_user} (UID {uid})")
}

pub(super) fn format_shell_subtitle(shell: &str) -> Option<String> {
    let safe = sanitize_display_text(shell, MAX_SHELL_CHARS);
    if safe.is_empty() { None } else { Some(safe) }
}

pub(super) fn format_group_confirm_body(
    loc: UiLocale,
    username: &str,
    group: &str,
    add: bool,
) -> String {
    let safe_user = sanitize_field_or_fallback(username, MAX_USERNAME_CHARS);
    let safe_group = sanitize_field_or_fallback(group, MAX_GROUP_CHARS);
    match loc {
        UiLocale::ZhCn => {
            if add {
                format!("确认将账户 {safe_user} 加入用户组 {safe_group}？")
            } else {
                format!("确认将账户 {safe_user} 移出用户组 {safe_group}？")
            }
        }
        UiLocale::EnUs => {
            if add {
                format!("Add user {safe_user} to group {safe_group}?")
            } else {
                format!("Remove user {safe_user} from group {safe_group}?")
            }
        }
    }
}

pub(super) fn format_group_failed_toast(loc: UiLocale, err: &dyn Display) -> String {
    format_error_toast(
        loc,
        "更新用户组权限失败",
        "Failed updating group membership",
        err,
    )
}

#[derive(Clone, Copy)]
pub(super) struct UsersRenderCtx<'a> {
    pub(super) runtime: &'a StudioRuntime,
    pub(super) coord: &'a DomainCoordinator,
    pub(super) loc: UiLocale,
    pub(super) read_only: bool,
    pub(super) refresh: &'a WeakRefreshSlot,
}

pub(super) fn populate_users_list(
    list: &gtk4::Box,
    users: &[ManagedUserAccount],
    ctx: UsersRenderCtx<'_>,
) {
    clear_box_children(list);

    if users.is_empty() {
        list.append(&build_empty_state(
            "system-users-symbolic",
            tr(
                ctx.loc,
                "未检测到普通本地账户",
                "No local regular accounts found",
            ),
            tr(
                ctx.loc,
                "仅枚举 UID 在正常范围内的本地账户。",
                "Only standard UID local accounts are listed.",
            ),
        ));
        return;
    }

    let wheel_admins = count_wheel_admins(users);

    for acct in users {
        let title = format_user_row_title(&acct.username, acct.uid);
        let subtitle = format_shell_subtitle(&acct.shell);
        let row = build_list_row(
            Some("avatar-default-symbolic"),
            &title,
            subtitle.as_deref(),
            false,
        );
        row.title.add_css_class("nd-user-content");
        if let Some(sub) = &row.subtitle {
            sub.add_css_class("nd-user-content");
        }
        // Measure one column from the widest label. Mixed-width GTK flow
        // allocation can undercount the last line and draw its controls
        // on top of the next account or the fingerprint status.
        let pills = gtk4::FlowBox::builder()
            .homogeneous(true)
            .selection_mode(gtk4::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .column_spacing(4)
            .row_spacing(4)
            .halign(gtk4::Align::Fill)
            .build();

        for &grp in CURATED_GROUPS {
            let has = acct.groups.iter().any(|g| g == grp);
            let b = make_pill_button(grp, has);
            b.add_css_class("nd-user-content");
            let locked_wheel = is_locked_last_wheel(grp, has, wheel_admins);
            b.set_sensitive(!ctx.read_only && !locked_wheel);
            if locked_wheel {
                b.set_tooltip_text(Some(tr(
                    ctx.loc,
                    "禁止移除最后一个 wheel 管理员账户",
                    "Refusing to remove the last wheel administrator",
                )));
            } else {
                connect_group_pill(&b, &acct.username, grp, has, ctx);
            }
            pills.insert(&b, -1);
        }

        let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
        col.append(&row.root);
        col.append(&pills);
        list.append(&col);
    }
}

fn connect_group_pill(
    btn: &gtk4::Button,
    username: &str,
    grp: &'static str,
    has: bool,
    ctx: UsersRenderCtx<'_>,
) {
    let uname = username.to_string();
    let rt_g = ctx.runtime.clone();
    let cd_g = ctx.coord.clone();
    let loc = ctx.loc;
    let rf_g = ctx.refresh.clone();
    btn.connect_clicked(move |clicked| {
        let add = !has;
        let heading = tr(loc, "修改用户组权限", "Update Group Membership");
        let body_txt = format_group_confirm_body(loc, &uname, grp, add);
        let u_c = uname.clone();
        let rt_c = rt_g.clone();
        let cd_c = cd_g.clone();
        let rf_c = rf_g.clone();
        confirm_action(
            Some(clicked),
            heading,
            &body_txt,
            tr(loc, "确认执行", "Apply"),
            move || {
                let u_bg = u_c.clone();
                let cd_end = cd_c.clone();
                let rf_end = rf_c.clone();
                cd_c.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            set_user_group_membership_via_polkit(&u_bg, grp, add)
                        })
                        .await
                    },
                    move |res| match res {
                        Ok(Ok(())) => {
                            cd_end.toast(tr(
                                loc,
                                "用户组权限已更新。",
                                "Group membership updated.",
                            ));
                            trigger_refresh(&rf_end);
                        }
                        Ok(Err(e)) => cd_end.toast(&format_group_failed_toast(loc, &e)),
                        Err(e) => cd_end.toast(&format_group_failed_toast(loc, &e)),
                    },
                );
            },
        );
    });
}
