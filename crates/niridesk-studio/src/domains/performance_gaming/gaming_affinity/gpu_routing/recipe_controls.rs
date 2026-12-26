//! Per-application launch recipe controls (`GameMode`, `MangoHud`, `Force Wayland`,
//! custom env popover, and `Launch`) for `"perf-gpu-routing"`.
//!
//! What this file owns:
//! - Building the bottom recipe pill row for each desktop application entry.
//! - Eliminating 3×N strong button self-cycles inside `wire_recipe_toggle` by using the signal
//!   parameter `btn_ref` and downgrading rollback/badge handles to `glib::WeakRef`.
//!
//! What this file does NOT own: GPU routing pills or CPU affinity popover (`app_row.rs`).

use std::rc::Rc;

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::UiLocale;
use niridesk_sys::{
    AppLaunchProfile, DesktopAppEntry, GpuLaunchMode, launch_desktop_app_with_profile,
};

use super::app_row::AppRowCtx;
use crate::domains::performance_gaming::gaming_affinity::custom_env::{
    build_custom_env_popover, format_custom_env_button_label, persist_launch_profile_async,
};
use crate::domains::{make_pill_button, set_pill_active, set_pointer};

pub(super) fn build_recipe_row(
    app: &DesktopAppEntry,
    disp_title: &str,
    ctx: &AppRowCtx<'_>,
) -> gtk4::Box {
    let loc = ctx.loc;
    let desktop_id = app.desktop_id.clone();
    let cur_profile = ctx
        .launch_profiles
        .borrow()
        .get(&desktop_id)
        .cloned()
        .unwrap_or_default();

    let recipe_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    let recipe_lbl = gtk4::Label::new(Some(tr(loc, "启动配方：", "Recipe:")));
    recipe_lbl.add_css_class("nd-caption");
    recipe_lbl.set_valign(gtk4::Align::Center);
    recipe_row.append(&recipe_lbl);

    let recipe_flow = gtk4::FlowBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .row_spacing(4)
        .column_spacing(6)
        .max_children_per_line(4)
        .hexpand(true)
        .valign(gtk4::Align::Center)
        .build();

    let gm_btn = make_pill_button("GameMode", cur_profile.gamemode);
    gm_btn.set_tooltip_text(Some(if ctx.gamemode_installed {
        tr(
            loc,
            "启动该应用时自动启用 GameMode 游戏性能守护",
            "Wrap launch with gamemoderun when enabled",
        )
    } else {
        tr(
            loc,
            "当前未检测到 gamemoded，开启后将在安装完成时自动生效",
            "gamemoderun not detected; applies automatically once installed",
        )
    }));

    let mh_btn = make_pill_button("MangoHud", cur_profile.mangohud);
    mh_btn.set_tooltip_text(Some(if ctx.mangohud_installed {
        tr(
            loc,
            "启动该应用时自动注入 MangoHud 性能浮层",
            "Wrap launch with MangoHud overlay when enabled",
        )
    } else {
        tr(
            loc,
            "当前未检测到 MangoHud，开启后将在安装完成时自动生效",
            "mangohud not detected; applies automatically once installed",
        )
    }));

    let wl_btn = make_pill_button(
        tr(loc, "强制 Wayland", "Force Wayland"),
        cur_profile.force_wayland,
    );
    wl_btn.set_tooltip_text(Some(tr(
        loc,
        "自动注入 Proton 与图形应用原生 Wayland 环境变量",
        "Set PROTON_ENABLE_WAYLAND=1, SDL_VIDEODRIVER=wayland, and ELECTRON_OZONE_PLATFORM_HINT=wayland",
    )));

    let env_btn_lbl = format_custom_env_button_label(cur_profile.custom_env.len(), loc);
    let env_menu_btn = gtk4::MenuButton::builder()
        .label(&env_btn_lbl)
        .valign(gtk4::Align::Center)
        .build();
    env_menu_btn.add_css_class("nd-cpu-menu");
    if !cur_profile.custom_env.is_empty() {
        env_menu_btn.add_css_class("active");
    }
    set_pointer(&env_menu_btn);
    env_menu_btn.set_tooltip_text(Some(tr(
        loc,
        "管理此应用的专属自定义环境变量",
        "Manage validated custom environment variables for this application",
    )));

    let launch_btn = make_pill_button(tr(loc, "启动", "Launch"), false);
    launch_btn.set_tooltip_text(Some(tr(
        loc,
        "立即按当前显卡、CPU 绑核与启动配方启动此应用",
        "Launch this application immediately with its GPU, CPU affinity, and launch recipe",
    )));

    if ctx.rt.read_only_mode || !ctx.prof_ready {
        let reason = if ctx.rt.read_only_mode {
            tr(loc, "只读预览模式", "Read-only preview")
        } else {
            tr(loc, "正在加载已保存的启动配方…", "Loading saved launch recipes...")
        };
        for w in [
            gm_btn.upcast_ref::<gtk4::Widget>(),
            mh_btn.upcast_ref::<gtk4::Widget>(),
            wl_btn.upcast_ref::<gtk4::Widget>(),
            env_menu_btn.upcast_ref::<gtk4::Widget>(),
            launch_btn.upcast_ref::<gtk4::Widget>(),
        ] {
            w.set_sensitive(false);
            w.set_tooltip_text(Some(reason));
        }
    } else {
        let wire_recipe_toggle =
            |btn: &gtk4::Button, field_selector: fn(&mut AppLaunchProfile) -> &mut bool| {
                let id_c = desktop_id.clone();
                let prof_map = Rc::clone(ctx.launch_profiles);
                let rt_c = ctx.rt.clone();
                let badge_w = ctx.badge_weak.clone();
                let coord_done = ctx.coord.clone();

                // Use signal arg `btn_ref` + weak rollback ref so zero strong self-cycles form.
                btn.connect_clicked(move |btn_ref| {
                    if rt_c.read_only_mode {
                        return;
                    }
                    let (prev_profile, prev_flag, new_flag, updated) = {
                        let mut map = prof_map.borrow_mut();
                        let prev_profile = map.get(&id_c).cloned();
                        let entry = map.entry(id_c.clone()).or_default();
                        let flag = field_selector(entry);
                        let prev_flag = *flag;
                        let new_flag = !prev_flag;
                        *flag = new_flag;
                        let snapshot = entry.clone();
                        if snapshot.is_default() {
                            map.remove(&id_c);
                        }
                        (prev_profile, prev_flag, new_flag, snapshot)
                    };
                    set_pill_active(btn_ref, new_flag);
                    let Some(badge_c) = badge_w.upgrade() else {
                        return;
                    };
                    let map_rb = Rc::clone(&prof_map);
                    let id_rb = id_c.clone();
                    let btn_rb_w = btn_ref.downgrade();
                    persist_launch_profile_async(
                        &rt_c,
                        &coord_done,
                        &badge_c,
                        &id_c,
                        updated,
                        loc,
                        move || {
                            {
                                let mut map = map_rb.borrow_mut();
                                match prev_profile {
                                    Some(p) => {
                                        map.insert(id_rb, p);
                                    }
                                    None => {
                                        map.remove(&id_rb);
                                    }
                                }
                            }
                            if let Some(b) = btn_rb_w.upgrade() {
                                set_pill_active(&b, prev_flag);
                            }
                        },
                    );
                });
            };

        wire_recipe_toggle(&gm_btn, |p| &mut p.gamemode);
        wire_recipe_toggle(&mh_btn, |p| &mut p.mangohud);
        wire_recipe_toggle(&wl_btn, |p| &mut p.force_wayland);

        {
            let app_owned = app.clone();
            let prof_map = Rc::clone(ctx.launch_profiles);
            let rt_c = ctx.rt.clone();
            let badge_w = ctx.badge_weak.clone();
            let coord_done = ctx.coord.clone();
            env_menu_btn.set_create_popup_func(move |mb| {
                let Some(badge_c) = badge_w.upgrade() else {
                    return;
                };
                let pop = build_custom_env_popover(
                    mb,
                    &app_owned,
                    &prof_map,
                    &rt_c,
                    &badge_c,
                    &coord_done,
                    loc,
                );
                mb.set_popover(Some(&pop));
            });
        }

        {
            let app_owned = app.clone();
            let app_title = disp_title.to_string();
            let prefs_c = Rc::clone(ctx.gpu_prefs);
            let cpu_prefs_c = Rc::clone(ctx.cpu_prefs);
            let prof_map = Rc::clone(ctx.launch_profiles);
            let rt_c = ctx.rt.clone();
            let coord_done = ctx.coord.clone();

            launch_btn.connect_clicked(move |_| {
                if rt_c.read_only_mode {
                    return;
                }
                let gpu_mode = prefs_c
                    .borrow()
                    .get(&app_owned.desktop_id)
                    .copied()
                    .unwrap_or(GpuLaunchMode::Auto);
                let cpu_aff = cpu_prefs_c.borrow().get(&app_owned.desktop_id).cloned();
                let prof = prof_map
                    .borrow()
                    .get(&app_owned.desktop_id)
                    .cloned()
                    .unwrap_or_default();
                let entry_bg = app_owned.clone();
                let name_done = app_title.clone();
                let coord_fin = coord_done.clone();

                coord_done.spawn_scoped(
                    &rt_c,
                    async move {
                        tokio::task::spawn_blocking(move || {
                            launch_desktop_app_with_profile(
                                &entry_bg,
                                gpu_mode,
                                cpu_aff.as_deref(),
                                &prof,
                            )
                            .map_err(|e| e.to_string())
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    },
                    move |res| match res {
                        Ok(_pid) => coord_fin.toast(&match loc {
                            UiLocale::ZhCn => format!("已按启动配方启动：{name_done}"),
                            UiLocale::EnUs => format!("Launched {name_done} with recipe"),
                        }),
                        Err(err) => coord_fin.toast(&match loc {
                            UiLocale::ZhCn => format!("启动 {name_done} 失败：{err}"),
                            UiLocale::EnUs => format!("Failed launching {name_done}: {err}"),
                        }),
                    },
                );
            });
        }
    }

    for w in [
        gm_btn.upcast_ref::<gtk4::Widget>(),
        mh_btn.upcast_ref::<gtk4::Widget>(),
        wl_btn.upcast_ref::<gtk4::Widget>(),
        env_menu_btn.upcast_ref::<gtk4::Widget>(),
    ] {
        recipe_flow.insert(w, -1);
        if let Some(child) = recipe_flow.last_child() {
            child.set_focusable(false);
        }
    }
    launch_btn.set_valign(gtk4::Align::Center);
    recipe_row.append(&recipe_flow);
    recipe_row.append(&launch_btn);
    recipe_row
}
