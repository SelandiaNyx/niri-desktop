//! Unified per-app launch profile persistence helper and validated `custom_env` popover.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppLaunchProfile, DesktopAppEntry, set_app_launch_profile, validate_env_var_name,
    state_root_dir, validate_env_var_value,
};

use crate::domains::{
    BadgeKind, DomainCoordinator, app_icon_widget, clear_box_children, configure_ellipsize, make_pill_button,
    set_badge_state, set_pointer,
};
use crate::runtime::StudioRuntime;

pub(crate) fn format_custom_env_button_label(count: usize, locale: UiLocale) -> String {
    if count == 0 {
        tr(locale, "环境变量", "Custom Env").to_string()
    } else {
        match locale {
            UiLocale::ZhCn => format!("环境变量 ({count})"),
            UiLocale::EnUs => format!("Custom Env ({count})"),
        }
    }
}

pub(super) fn persist_launch_profile_async<F>(
    rt: &StudioRuntime,
    coord: &DomainCoordinator,
    badge: &gtk4::Label,
    desktop_id: &str,
    profile: AppLaunchProfile,
    loc: UiLocale,
    on_err: F,
) where
    F: FnOnce() + 'static,
{
    let lock = Arc::clone(&rt.perf_write_lock);
    let id_bg = desktop_id.to_string();
    let badge_fin = badge.clone();
    let coord_fin = coord.clone();
    set_badge_state(
        badge,
        BadgeKind::Neutral,
        tr(loc, "保存中…", "Saving..."),
    );
    coord.spawn_scoped(
        rt,
        async move {
            let _guard = lock.lock().await;
            tokio::task::spawn_blocking(move || {
                set_app_launch_profile(&state_root_dir(), &id_bg, &profile)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| e.to_string())?
        },
        move |res| match res {
            Ok(()) => {
                set_badge_state(&badge_fin, BadgeKind::Ok, tr(loc, "已保存", "Saved"));
                badge_fin.set_tooltip_text(Some("app_launch_profiles.json"));
            }
            Err(err) => {
                on_err();
                set_badge_state(
                    &badge_fin,
                    BadgeKind::Err,
                    tr(loc, "保存失败", "Save Failed"),
                );
                badge_fin.set_tooltip_text(Some(&err));
                coord_fin.toast(&match loc {
                    UiLocale::ZhCn => format!("保存应用启动配方失败：{err}"),
                    UiLocale::EnUs => format!("Failed saving app launch profile: {err}"),
                });
            }
        },
    );
}

pub(super) fn build_custom_env_popover(
    menu_btn: &gtk4::MenuButton,
    app: &DesktopAppEntry,
    profiles_map: &Rc<RefCell<BTreeMap<String, AppLaunchProfile>>>,
    rt: &StudioRuntime,
    card_badge: &gtk4::Label,
    coord: &DomainCoordinator,
    loc: UiLocale,
) -> gtk4::Popover {
    let popover = gtk4::Popover::builder()
        .has_arrow(true)
        .autohide(true)
        .build();

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
    root.add_css_class("nd-cpu-popover-body");
    root.set_size_request(390, -1);

    let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let icon_w = app_icon_widget(app.icon.as_deref(), "application-x-executable-symbolic", 22);
    let title_lbl = gtk4::Label::new(Some(app.localized_name(loc.as_code())));
    title_lbl.add_css_class("nd-nav-title");
    title_lbl.add_css_class("nd-user-content");
    title_lbl.set_halign(gtk4::Align::Start);
    title_lbl.set_hexpand(true);
    configure_ellipsize(&title_lbl, 28);

    let tag = gtk4::Label::new(Some("custom_env"));
    tag.add_css_class("nd-badge");
    tag.add_css_class("nd-user-content");
    head.append(&icon_w);
    head.append(&title_lbl);
    head.append(&tag);
    root.append(&head);

    let hint_lbl = gtk4::Label::new(Some(tr(
        loc,
        "变量名须由大写字母、数字与下划线组成（不能以数字开头），禁止注入高危系统与链接器变量。",
        "Variable names must match ^[A-Z_][A-Z0-9_]*$; dangerous linker and session variables are blocked.",
    )));
    hint_lbl.add_css_class("nd-caption");
    hint_lbl.set_halign(gtk4::Align::Start);
    hint_lbl.set_xalign(0.0);
    hint_lbl.set_wrap(true);
    root.append(&hint_lbl);

    let env_list_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let env_scroller = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .vscrollbar_policy(gtk4::PolicyType::Automatic)
        .max_content_height(180)
        .propagate_natural_height(true)
        .hexpand(true)
        .child(&env_list_box)
        .build();
    root.append(&env_scroller);

    let add_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let key_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "变量名", "VAR_NAME"))
        .hexpand(true)
        .build();
    key_entry.add_css_class("nd-user-content");
    key_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量名",
        "Environment variable name",
    ))]);

    let val_entry = gtk4::Entry::builder()
        .placeholder_text(tr(loc, "变量值", "value"))
        .hexpand(true)
        .build();
    val_entry.add_css_class("nd-user-content");
    val_entry.update_property(&[gtk4::accessible::Property::Label(tr(
        loc,
        "环境变量值",
        "Environment variable value",
    ))]);

    let add_btn = gtk4::Button::with_label(tr(loc, "添加", "Add"));
    add_btn.add_css_class("nd-action-primary");
    set_pointer(&add_btn);
    add_row.append(&key_entry);
    add_row.append(&val_entry);
    add_row.append(&add_btn);
    root.append(&add_row);

    let err_lbl = gtk4::Label::new(None);
    err_lbl.add_css_class("nd-caption");
    err_lbl.add_css_class("nd-user-content");
    err_lbl.set_halign(gtk4::Align::Start);
    err_lbl.set_xalign(0.0);
    err_lbl.set_wrap(true);
    err_lbl.set_visible(false);
    root.append(&err_lbl);

    let footer = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let clear_btn = make_pill_button(tr(loc, "清空环境变量", "Clear Env"), false);
    footer.append(&clear_btn);
    root.append(&footer);

    let sync_btn_badge = move |mb: &gtk4::MenuButton, count: usize| {
        mb.set_label(&format_custom_env_button_label(count, loc));
        if count > 0 {
            mb.add_css_class("active");
        } else {
            mb.remove_css_class("active");
        }
    };

    type CallbackSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    type CallbackWeakSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;
    let render_env_rows: CallbackSlot = Rc::new(RefCell::new(None));
    let render_env_weak: CallbackWeakSlot = Rc::downgrade(&render_env_rows);
    let render_fn: Rc<dyn Fn()> = {
        let lb_w = env_list_box.downgrade();
        let mb_w = menu_btn.downgrade();
        let did = app.desktop_id.clone();
        let map_r = Rc::clone(profiles_map);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let badge_w = card_badge.downgrade();
        let render_slot = render_env_weak.clone();

        Rc::new(move || {
            let Some(lb) = lb_w.upgrade() else { return; };
            clear_box_children(&lb);
            let env_entries: Vec<(String, String)> = map_r
                .borrow()
                .get(&did)
                .map(|p| p.custom_env.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default();
            if let Some(mb) = mb_w.upgrade() { sync_btn_badge(&mb, env_entries.len()); }

            if env_entries.is_empty() {
                let empty = gtk4::Label::new(Some(tr(
                    loc,
                    "尚未配置自定义环境变量。",
                    "No custom environment variables configured.",
                )));
                empty.add_css_class("nd-caption");
                empty.set_halign(gtk4::Align::Start);
                lb.append(&empty);
                return;
            }

            for (k, v) in env_entries {
                let erow = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                erow.add_css_class("nd-row");
                erow.add_css_class("compact");
                let kv_lbl = gtk4::Label::new(Some(&format!("{k}={v}")));
                kv_lbl.add_css_class("nd-caption");
                kv_lbl.add_css_class("nd-tabular");
                kv_lbl.add_css_class("nd-user-content");
                kv_lbl.set_halign(gtk4::Align::Start);
                kv_lbl.set_hexpand(true);
                configure_ellipsize(&kv_lbl, 34);

                let rm_btn = make_pill_button(tr(loc, "移除", "Remove"), false);
                let key_del = k;
                let id_c = did.clone();
                let map_c = Rc::clone(&map_r);
                let rt_inner = rt_c.clone();
                let coord_inner = coord_c.clone();
                let badge_w_inner = badge_w.clone();
                let slot_c = render_slot.clone();

                rm_btn.connect_clicked(move |_| {
                    if rt_inner.read_only_mode {
                        return;
                    }
                    let (prev_profile, updated) = {
                        let mut m = map_c.borrow_mut();
                        let prev = m.get(&id_c).cloned();
                        let entry = m.entry(id_c.clone()).or_default();
                        entry.custom_env.remove(&key_del);
                        let snap = entry.clone();
                        if snap.is_default() {
                            m.remove(&id_c);
                        }
                        (prev, snap)
                    };
                    let map_rb = Rc::clone(&map_c);
                    let id_rb = id_c.clone();
                    let slot_rb = slot_c.clone();
                    if let Some(badge_inner) = badge_w_inner.upgrade() {
                        persist_launch_profile_async(
                            &rt_inner,
                            &coord_inner,
                            &badge_inner,
                            &id_c,
                            updated,
                            loc,
                            move || {
                                let mut m = map_rb.borrow_mut();
                                match prev_profile {
                                    Some(p) => { m.insert(id_rb, p); }
                                    None => { m.remove(&id_rb); }
                                }
                                drop(m);
                                if let Some(rc) = slot_rb.upgrade()
                                    && let Some(ref f) = *rc.borrow()
                                {
                                    f();
                                }
                            },
                        );
                    }
                    if let Some(rc) = slot_c.upgrade()
                        && let Some(ref f) = *rc.borrow()
                    {
                        f();
                    }
                });

                erow.append(&kv_lbl);
                erow.append(&rm_btn);
                lb.append(&erow);
            }
        })
    };
    *render_env_rows.borrow_mut() = Some(Rc::clone(&render_fn));
    render_fn();
    {
        let slot_clear = Rc::clone(&render_env_rows);
        popover.connect_destroy(move |_| {
            if let Ok(mut s) = slot_clear.try_borrow_mut() {
                *s = None;
            }
        });
    }

    // Weak entry/label refs break `key_entry/val_entry -> connect_activate -> do_add -> entry`.
    let do_add: Rc<dyn Fn()> = {
        let did = app.desktop_id.clone();
        let map_c = Rc::clone(profiles_map);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let badge_w = card_badge.downgrade();
        let k_ent_w = key_entry.downgrade();
        let v_ent_w = val_entry.downgrade();
        let e_lbl_w = err_lbl.downgrade();
        let slot_c = render_env_weak.clone();

        Rc::new(move || {
            if rt_c.read_only_mode {
                return;
            }
            let (Some(k_ent), Some(v_ent)) = (k_ent_w.upgrade(), v_ent_w.upgrade()) else {
                return;
            };
            let k_raw = k_ent.text();
            let key = k_raw.trim();
            let val = v_ent.text().to_string();
            if let Err(err) =
                validate_env_var_name(key).and_then(|()| validate_env_var_value(&val))
            {
                let msg = match loc {
                    UiLocale::ZhCn => format!("变量校验失败：{err}"),
                    UiLocale::EnUs => format!("Validation error: {err}"),
                };
                if let Some(e_lbl) = e_lbl_w.upgrade() {
                    e_lbl.set_text(&msg);
                    e_lbl.set_visible(true);
                }
                return;
            }
            if let Some(e_lbl) = e_lbl_w.upgrade() {
                e_lbl.set_visible(false);
            }
            let (prev_profile, updated) = {
                let mut m = map_c.borrow_mut();
                let prev = m.get(&did).cloned();
                let entry = m.entry(did.clone()).or_default();
                entry.custom_env.insert(key.to_string(), val);
                (prev, entry.clone())
            };
            k_ent.set_text("");
            v_ent.set_text("");
            let map_rb = Rc::clone(&map_c);
            let id_rb = did.clone();
            let slot_rb = slot_c.clone();
            if let Some(badge_c) = badge_w.upgrade() {
                persist_launch_profile_async(
                    &rt_c,
                    &coord_c,
                    &badge_c,
                    &did,
                    updated,
                    loc,
                    move || {
                        let mut m = map_rb.borrow_mut();
                        match prev_profile {
                            Some(p) => { m.insert(id_rb, p); }
                            None => { m.remove(&id_rb); }
                        }
                        drop(m);
                        if let Some(rc) = slot_rb.upgrade()
                            && let Some(ref f) = *rc.borrow()
                        {
                            f();
                        }
                    },
                );
            }
            if let Some(rc) = slot_c.upgrade()
                && let Some(ref f) = *rc.borrow()
            {
                f();
            }
        })
    };
    {
        let add_fn = Rc::clone(&do_add);
        add_btn.connect_clicked(move |_| add_fn());
    }
    {
        let add_fn = Rc::clone(&do_add);
        key_entry.connect_activate(move |_| add_fn());
    }
    {
        let add_fn = do_add;
        val_entry.connect_activate(move |_| add_fn());
    }

    {
        let did = app.desktop_id.clone();
        let map_c = Rc::clone(profiles_map);
        let rt_c = rt.clone();
        let coord_c = coord.clone();
        let badge_w = card_badge.downgrade();
        let slot_c = render_env_weak;

        clear_btn.connect_clicked(move |_| {
            if rt_c.read_only_mode {
                return;
            }
            let (prev_profile, updated) = {
                let mut m = map_c.borrow_mut();
                let prev = m.get(&did).cloned();
                let entry = m.entry(did.clone()).or_default();
                entry.custom_env.clear();
                let snap = entry.clone();
                if snap.is_default() {
                    m.remove(&did);
                }
                (prev, snap)
            };
            let map_rb = Rc::clone(&map_c);
            let id_rb = did.clone();
            let slot_rb = slot_c.clone();
            if let Some(badge_c) = badge_w.upgrade() {
                persist_launch_profile_async(
                    &rt_c,
                    &coord_c,
                    &badge_c,
                    &did,
                    updated,
                    loc,
                    move || {
                        let mut m = map_rb.borrow_mut();
                        match prev_profile {
                            Some(p) => {
                                m.insert(id_rb, p);
                            }
                            None => {
                                m.remove(&id_rb);
                            }
                        }
                        drop(m);
                        if let Some(rc) = slot_rb.upgrade()
                            && let Some(ref f) = *rc.borrow()
                        {
                            f();
                        }
                    },
                );
            }
            if let Some(rc) = slot_c.upgrade()
                && let Some(ref f) = *rc.borrow()
            {
                f();
            }
        });
    }

    popover.set_child(Some(&root));
    popover
}

