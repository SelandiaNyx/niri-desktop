//! Card `"appearance-users-bio-locale"` — Local multi-user & desktop group governance,
//! `fprintd` biometric PAM integration, and lossless `/etc/locale.conf` + `/etc/vconsole.conf`.
//!
//! - **What this file owns**:
//!   - Local account list (`1000..65534`) with curated desktop group pill toggles and `wheel`
//!     last-admin lockout protection.
//!   - `fprintd` enrollment summary and idempotent PAM switches (`niridesk-lock`, `greetd`, `polkit-1`).
//!   - Lossless `LANG`, `KEYMAP`, and `FONT` editor inside a collapsible disclosure.
//! - **Explicitly does NOT own**: Login shell `chsh` / greeter wallpaper (`identity_account.rs`)
//!   or Polkit execution (`niridesk-sys::os_convergence::users_biometrics_locale`).
//! - **Safety & degradation boundaries**: All queries/writes run off the GTK main thread via
//!   `coord.spawn_scoped`; read-only mode disables all mutating controls; dynamic user strings
//!   carry `.nd-user-content`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::os_convergence::{
    FprintdPosture, ManagedUserAccount, SystemLocaleConsole, configure_fprintd_pam_via_polkit,
    list_regular_users_and_groups, probe_fprintd_posture, read_system_locale_vconsole,
    save_system_locale_vconsole_via_polkit, set_user_group_membership_via_polkit,
};

use crate::domains::{
    DomainCoordinator, build_disclosure, build_empty_state, build_list, build_list_row,
    build_section_card, clear_box_children, confirm_action, labeled_field, make_pill_button,
    set_pointer,
};
use crate::runtime::StudioRuntime;

const CURATED_GROUPS: &[&str] = &["wheel", "video", "input", "render", "docker", "libvirt", "tss"];

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;

#[derive(Clone, Default)]
struct UsersBioSnapshot {
    users: Vec<ManagedUserAccount>,
    fprintd: FprintdPosture,
    locale_console: SystemLocaleConsole,
}

fn current_username() -> String {
    niridesk_sys::fs_safe::current_username_trusted()
        .unwrap_or_else(|_| std::env::var("USER").unwrap_or_default())
}

struct PamRowCtx<'a> {
    runtime: &'a StudioRuntime,
    coord: &'a DomainCoordinator,
    loc: UiLocale,
    refresh: &'a RefreshSlot,
}

fn make_pam_switch_row(
    title: &str,
    service: &'static str,
    enabled: bool,
    read_only: bool,
    ctx: PamRowCtx<'_>,
) -> gtk4::Widget {
    let PamRowCtx {
        runtime,
        coord,
        loc,
        refresh,
    } = ctx;
    let row = build_list_row(Some("fingerprint-symbolic"), title, Some(service), false);
    if let Some(sub) = &row.subtitle {
        sub.add_css_class("nd-user-content");
    }
    let sw = gtk4::Switch::builder()
        .active(enabled)
        .sensitive(!read_only)
        .valign(gtk4::Align::Center)
        .build();
    set_pointer(&sw);
    sw.update_relation(&[gtk4::accessible::Relation::LabelledBy(&[
        row.title.upcast_ref()
    ])]);

    let guard = Rc::new(Cell::new(false));
    let rt = runtime.clone();
    let cd = coord.clone();
    let rf = Rc::clone(refresh);
    let g_cb = Rc::clone(&guard);
    sw.connect_state_set(move |sw_ref, desired| {
        if g_cb.get() {
            return glib::Propagation::Proceed;
        }
        let sw_c = sw_ref.clone();
        let g_done = Rc::clone(&g_cb);
        let rt_in = rt.clone();
        let cd_in = cd.clone();
        let rf_in = Rc::clone(&rf);
        let orig = !desired;
        cd.spawn_scoped(
            &rt,
            async move {
                tokio::task::spawn_blocking(move || {
                    configure_fprintd_pam_via_polkit(service, desired)
                })
                .await
            },
            move |join_res| match join_res {
                Ok(Ok(())) => {
                    cd_in.toast(&match loc {
                        UiLocale::ZhCn => format!("已更新 {service} 的 fprintd PAM 配置。"),
                        UiLocale::EnUs => format!("Updated fprintd PAM setting for {service}."),
                    });
                    let _ = rt_in;
                    if let Some(cb) = rf_in.borrow().clone() {
                        cb();
                    }
                }
                Ok(Err(e)) => {
                    g_done.set(true);
                    sw_c.set_active(orig);
                    g_done.set(false);
                    cd_in.toast(&match loc {
                        UiLocale::ZhCn => format!("更新 PAM 失败：{e}"),
                        UiLocale::EnUs => format!("Failed updating PAM: {e}"),
                    });
                }
                Err(e) => {
                    g_done.set(true);
                    sw_c.set_active(orig);
                    g_done.set(false);
                    cd_in.toast(&e.to_string());
                }
            },
        );
        glib::Propagation::Proceed
    });

    row.trailing.append(&sw);
    row.root
}

/// Build Domain 1 card `"appearance-users-bio-locale"`.
pub(in crate::domains::appearance) fn build_users_biometrics_card(
    runtime: &StudioRuntime,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Box {
    let (card, actions, body) = build_section_card(
        tr(
            loc,
            "多用户权限、指纹 PAM 与系统语言",
            "Accounts, Biometric PAM & System Locale",
        ),
        Some(tr(
            loc,
            "管理本机普通账户桌面用户组、fprintd 指纹认证服务以及 locale.conf 与 vconsole.conf。",
            "Manage local account desktop groups, fprintd biometric PAM services, and /etc/locale.conf & /etc/vconsole.conf.",
        )),
    );

    let refresh_btn = make_pill_button(tr(loc, "刷新", "Refresh"), false);
    actions.append(&refresh_btn);

    let users_list = build_list();
    let fp_summary = gtk4::Label::new(Some(tr(loc, "正在检测指纹设备…", "Probing fingerprint reader…")));
    fp_summary.add_css_class("nd-caption");
    fp_summary.set_xalign(0.0);
    fp_summary.set_wrap(true);
    let fp_list = build_list();

    let lang_entry = gtk4::Entry::new();
    lang_entry.add_css_class("nd-user-content");
    lang_entry.set_placeholder_text(Some("en_US.UTF-8"));
    lang_entry.set_sensitive(!runtime.read_only_mode);
    let keymap_entry = gtk4::Entry::new();
    keymap_entry.add_css_class("nd-user-content");
    keymap_entry.set_placeholder_text(Some("us"));
    keymap_entry.set_sensitive(!runtime.read_only_mode);
    let font_entry = gtk4::Entry::new();
    font_entry.add_css_class("nd-user-content");
    font_entry.set_placeholder_text(Some("Lat2-Terminus16"));
    font_entry.set_sensitive(!runtime.read_only_mode);

    let save_locale_btn = make_pill_button(
        tr(loc, "保存系统配置", "Save System Config"),
        false,
    );
    save_locale_btn.set_sensitive(!runtime.read_only_mode);

    let locale_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    locale_box.set_margin_top(6);
    locale_box.append(&labeled_field(tr(loc, "系统 LANG", "System LANG"), &lang_entry));
    locale_box.append(&labeled_field(tr(loc, "TTY 键盘 KEYMAP", "TTY KEYMAP"), &keymap_entry));
    locale_box.append(&labeled_field(tr(loc, "TTY 字体 FONT", "TTY FONT"), &font_entry));
    let save_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    save_row.set_halign(gtk4::Align::End);
    save_row.append(&save_locale_btn);
    locale_box.append(&save_row);

    let locale_disc = build_disclosure(
        tr(
            loc,
            "系统语言与 TTY 控制台",
            "System Locale & TTY Console",
        ),
        Some("locale.conf"),
        false,
        &locale_box,
    );

    body.append(&users_list);
    body.append(&fp_summary);
    body.append(&fp_list);
    body.append(&locale_disc);

    let refresh_slot: RefreshSlot = Rc::new(RefCell::new(None));
    let do_refresh: Rc<dyn Fn()> = {
        let rt = runtime.clone();
        let cd = coord.clone();
        let ul = users_list.clone();
        let fps = fp_summary.clone();
        let fpl = fp_list.clone();
        let le = lang_entry.clone();
        let ke = keymap_entry.clone();
        let fe = font_entry.clone();
        let rf_slot = Rc::clone(&refresh_slot);
        let ro = runtime.read_only_mode;
        Rc::new(move || {
            let rt_bg = rt.clone();
            let cd_done = cd.clone();
            let ul_d = ul.clone();
            let fps_d = fps.clone();
            let fpl_d = fpl.clone();
            let le_d = le.clone();
            let ke_d = ke.clone();
            let fe_d = fe.clone();
            let rf_d = Rc::clone(&rf_slot);
            cd.spawn_scoped(
                &rt,
                async move {
                    let user = current_username();
                    let (base, fp) = tokio::join!(
                        tokio::task::spawn_blocking(|| {
                            (list_regular_users_and_groups(), read_system_locale_vconsole())
                        }),
                        probe_fprintd_posture(&user),
                    );
                    let (users, locale_console) = base.unwrap_or_default();
                    UsersBioSnapshot {
                        users,
                        fprintd: fp,
                        locale_console,
                    }
                },
                move |snap| {
                    clear_box_children(&ul_d);
                    clear_box_children(&fpl_d);

                    let wheel_admins = snap
                        .users
                        .iter()
                        .filter(|u| u.groups.iter().any(|g| g == "wheel"))
                        .count();

                    if snap.users.is_empty() {
                        ul_d.append(&build_empty_state(
                            "system-users-symbolic",
                            tr(loc, "未检测到普通本地账户", "No local regular accounts found"),
                            tr(loc, "仅枚举 UID 在正常范围内的本地账户。", "Only standard UID local accounts are listed."),
                        ));
                    } else {
                        for acct in &snap.users {
                            let title = format!("{} (UID {})", acct.username, acct.uid);
                            let row = build_list_row(
                                Some("avatar-default-symbolic"),
                                &title,
                                Some(&acct.shell),
                                false,
                            );
                            row.title.add_css_class("nd-user-content");
                            if let Some(sub) = &row.subtitle {
                                sub.add_css_class("nd-user-content");
                            }
                            let pills = gtk4::FlowBox::builder()
                                .selection_mode(gtk4::SelectionMode::None)
                                .min_children_per_line(1)
                                .max_children_per_line(4)
                                .column_spacing(4)
                                .row_spacing(4)
                                .halign(gtk4::Align::End)
                                .build();
                            for &grp in CURATED_GROUPS {
                                let has = acct.groups.iter().any(|g| g == grp);
                                let b = make_pill_button(grp, has);
                                let locked_wheel = grp == "wheel" && has && wheel_admins <= 1;
                                b.set_sensitive(!ro && !locked_wheel);
                                if locked_wheel {
                                    b.set_tooltip_text(Some(tr(
                                        loc,
                                        "禁止移除最后一个 wheel 管理员账户",
                                        "Refusing to remove the last wheel administrator",
                                    )));
                                } else {
                                    let uname = acct.username.clone();
                                    let rt_g = rt_bg.clone();
                                    let cd_g = cd_done.clone();
                                    let rf_g = Rc::clone(&rf_d);
                                    b.connect_clicked(move |btn| {
                                        let add = !has;
                                        let heading = tr(loc, "修改用户组权限", "Update Group Membership");
                                        let body_txt = match loc {
                                            UiLocale::ZhCn => {
                                                if add {
                                                    format!("确认将账户 {uname} 加入用户组 {grp}？")
                                                } else {
                                                    format!("确认将账户 {uname} 移出用户组 {grp}？")
                                                }
                                            }
                                            UiLocale::EnUs => {
                                                if add {
                                                    format!("Add user {uname} to group {grp}?")
                                                } else {
                                                    format!("Remove user {uname} from group {grp}?")
                                                }
                                            }
                                        };
                                        let u_c = uname.clone();
                                        let rt_c = rt_g.clone();
                                        let cd_c = cd_g.clone();
                                        let rf_c = Rc::clone(&rf_g);
                                        confirm_action(
                                            Some(btn),
                                            heading,
                                            &body_txt,
                                            tr(loc, "确认执行", "Apply"),
                                            move || {
                                                let u_bg = u_c.clone();
                                                let cd_end = cd_c.clone();
                                                let rf_end = Rc::clone(&rf_c);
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
                                                            cd_end.toast(tr(loc, "用户组权限已更新。", "Group membership updated."));
                                                            if let Some(cb) = rf_end.borrow().clone() {
                                                                cb();
                                                            }
                                                        }
                                                        Ok(Err(e)) => cd_end.toast(&e.to_string()),
                                                        Err(e) => cd_end.toast(&e.to_string()),
                                                    },
                                                );
                                            },
                                        );
                                    });
                                }
                                pills.insert(&b, -1);
                            }
                            let col = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
                            col.append(&row.root);
                            col.append(&pills);
                            ul_d.append(&col);
                        }
                    }

                    let fp = &snap.fprintd;
                    let fp_text = match loc {
                        UiLocale::ZhCn => {
                            if fp.fprintd_available {
                                format!(
                                    "fprintd 已就绪，已录入 {} 枚指纹。PAM 模块：{}",
                                    fp.enrolled_fingers.len(),
                                    if fp.pam_module_installed { "已安装" } else { "未安装" }
                                )
                            } else {
                                format!(
                                    "未检测到活跃的 fprintd 指纹服务。PAM 模块：{}",
                                    if fp.pam_module_installed { "已安装" } else { "未安装" }
                                )
                            }
                        }
                        UiLocale::EnUs => {
                            if fp.fprintd_available {
                                format!(
                                    "fprintd ready ({} enrolled fingers). PAM module: {}",
                                    fp.enrolled_fingers.len(),
                                    if fp.pam_module_installed { "installed" } else { "missing" }
                                )
                            } else {
                                format!(
                                    "No active fprintd reader detected. PAM module: {}",
                                    if fp.pam_module_installed { "installed" } else { "missing" }
                                )
                            }
                        }
                    };
                    fps_d.set_text(&fp_text);

                    fpl_d.append(&make_pam_switch_row(
                        tr(loc, "锁屏指纹认证", "Lockscreen Fingerprint"),
                        "niridesk-lock",
                        fp.lock_pam_enabled,
                        ro || !fp.pam_module_installed,
                        PamRowCtx {
                            runtime: &rt_bg,
                            coord: &cd_done,
                            loc,
                            refresh: &rf_d,
                        },
                    ));
                    fpl_d.append(&make_pam_switch_row(
                        tr(loc, "登录界面指纹认证", "Greeter Fingerprint"),
                        "greetd",
                        fp.greetd_pam_enabled,
                        ro || !fp.pam_module_installed,
                        PamRowCtx {
                            runtime: &rt_bg,
                            coord: &cd_done,
                            loc,
                            refresh: &rf_d,
                        },
                    ));
                    fpl_d.append(&make_pam_switch_row(
                        tr(loc, "Polkit 提权指纹认证", "Polkit Fingerprint"),
                        "polkit-1",
                        fp.polkit_pam_enabled,
                        ro || !fp.pam_module_installed,
                        PamRowCtx {
                            runtime: &rt_bg,
                            coord: &cd_done,
                            loc,
                            refresh: &rf_d,
                        },
                    ));

                    le_d.set_text(&snap.locale_console.lang);
                    ke_d.set_text(&snap.locale_console.keymap);
                    fe_d.set_text(&snap.locale_console.console_font);
                },
            );
        })
    };

    *refresh_slot.borrow_mut() = Some(Rc::clone(&do_refresh));
    {
        let slot_clear = Rc::clone(&refresh_slot);
        card.connect_destroy(move |_| {
            slot_clear.borrow_mut().take();
        });
    }
    {
        let rf = Rc::clone(&do_refresh);
        refresh_btn.connect_clicked(move |_| rf());
    }
    {
        let rt = runtime.clone();
        let cd = coord.clone();
        let le = lang_entry;
        let ke = keymap_entry;
        let fe = font_entry;
        let rf = Rc::clone(&do_refresh);
        save_locale_btn.connect_clicked(move |btn| {
            let lang = le.text().to_string();
            let keymap = ke.text().to_string();
            let font = fe.text().to_string();
            let rt_c = rt.clone();
            let cd_c = cd.clone();
            let rf_c = Rc::clone(&rf);
            confirm_action(
                Some(btn),
                tr(loc, "保存系统语言与控制台配置", "Save System Locale & Console"),
                tr(
                    loc,
                    "将先备份现有配置文件，再经 Polkit 原子更新 locale.conf 与 vconsole.conf。",
                    "Back up existing files first, then atomically update /etc/locale.conf and /etc/vconsole.conf via Polkit.",
                ),
                tr(loc, "保存", "Save"),
                move || {
                    let cd_end = cd_c.clone();
                    let rf_end = Rc::clone(&rf_c);
                    cd_c.spawn_scoped(
                        &rt_c,
                        async move {
                            tokio::task::spawn_blocking(move || {
                                save_system_locale_vconsole_via_polkit(&lang, &keymap, &font)
                            })
                            .await
                        },
                        move |res| match res {
                            Ok(Ok(())) => {
                                cd_end.toast(tr(loc, "系统语言与 TTY 配置已保存。", "Saved locale.conf and vconsole.conf."));
                                rf_end();
                            }
                            Ok(Err(e)) => cd_end.toast(&e.to_string()),
                            Err(e) => cd_end.toast(&e.to_string()),
                        },
                    );
                },
            );
        });
    }

    do_refresh();
    card
}
