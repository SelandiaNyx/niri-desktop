//! Per-application launch recipe pills and optional tools. All pages launch
//! with the latest committed settings. An unavailable optional tool never
//! blocks the rest of a launch recipe.

use gtk4::prelude::*;
use niridesk_design::tr;
use niridesk_sys::{AppLaunchProfile, app_preferences::AppPreference};
use std::rc::Rc;

use super::custom_env::{build_custom_env_editor, format_custom_env_button_label};
use crate::domains::{app_controls::Controls, make_pill_button, set_pill_active, set_pointer};

#[derive(Clone, Copy)]
pub(crate) struct LaunchTools {
    pub(crate) gamemode: bool,
    pub(crate) mangohud: bool,
}

pub(crate) fn build_recipe_row(
    controls: &Rc<Controls>,
    tools: LaunchTools,
    manage: Option<&gtk4::Button>,
) -> gtk4::Box {
    let LaunchTools { gamemode, mangohud } = tools;
    let loc = controls.loc;
    let cur_profile = controls.record.launch();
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
    controls.describe(
        &gm_btn,
        if gamemode {
            tr(
                loc,
                "启动该应用时自动启用 GameMode 游戏性能守护",
                "Wrap launch with gamemoderun when enabled",
            )
        } else {
            tr(
                loc,
                "安装 GameMode 后生效",
                "Applies once gamemoderun is installed",
            )
        },
    );

    let mh_btn = make_pill_button("MangoHud", cur_profile.mangohud);
    controls.describe(
        &mh_btn,
        if mangohud {
            tr(
                loc,
                "启动该应用时自动注入 MangoHud 性能浮层",
                "Wrap launch with MangoHud overlay when enabled",
            )
        } else {
            tr(
                loc,
                "安装 MangoHud 后生效",
                "Applies once MangoHud is installed",
            )
        },
    );

    let wl_btn = make_pill_button(
        tr(loc, "强制 Wayland", "Force Wayland"),
        cur_profile.force_wayland,
    );
    controls.describe(
        &wl_btn,
        tr(
            loc,
            "优先让游戏和应用使用 Wayland",
            "Prefer Wayland in Proton, SDL and Electron",
        ),
    );

    let bind = |button: &gtk4::Button, field: fn(&mut AppLaunchProfile) -> &mut bool| {
        let controls = controls.clone();
        controls.bind(button, move |button, record| {
            set_pill_active(button, *field(&mut record.launch()));
        });
        controls.enable_when_idle(button);
        button.connect_clicked(move |_| {
            let mut profile = controls.record.launch();
            let value = field(&mut profile);
            *value = !*value;
            controls.save(AppPreference::Launch(profile));
        });
    };
    bind(&gm_btn, |p| &mut p.gamemode);
    bind(&mh_btn, |p| &mut p.mangohud);
    bind(&wl_btn, |p| &mut p.force_wayland);
    let env_menu_btn = gtk4::Button::builder().valign(gtk4::Align::Center).build();
    env_menu_btn.add_css_class("nd-pill-btn");
    set_pointer(&env_menu_btn);
    controls.bind(&env_menu_btn, move |btn, record| {
        let count = record.launch().custom_env.len();
        btn.set_label(&format_custom_env_button_label(count, loc));
        if count == 0 {
            btn.remove_css_class("active");
        } else {
            btn.add_css_class("active");
        }
    });
    env_menu_btn.set_sensitive(!controls.rt.read_only_mode);
    {
        let controls = controls.clone();
        env_menu_btn.connect_clicked(move |anchor| {
            controls.present(
                anchor,
                tr(loc, "环境变量", "Environment"),
                |controls, _| build_custom_env_editor(controls),
            );
        });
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
    recipe_row.append(&recipe_flow);
    if let Some(button) = manage {
        recipe_row.append(button);
        let launch_btn = controls.launch_button();
        launch_btn.set_valign(gtk4::Align::Center);
        recipe_row.append(&launch_btn);
    }
    recipe_row
}
