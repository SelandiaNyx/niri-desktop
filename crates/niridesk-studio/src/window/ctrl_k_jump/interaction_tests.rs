//! Real GTK entry, list and nested stack tests on an isolated Broadway
//! display only. All navigation effects are local counters. No desktop
//! catalog, settings, services, processes or configuration are read.

use super::{actions, selection, shortcuts, view};
use crate::domains::DomainCoordinator;
use crate::runtime::ActiveThemeConfig;
use crate::search_jump::{InstalledSection, JumpAction, build_jump_catalog};
use libadwaita::prelude::*;
use niridesk_ipc::{StudioTab, UiLocale};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

fn drain() {
    let context = glib::MainContext::default();
    for _ in 0..256 {
        if !context.iteration(false) {
            break;
        }
    }
}

fn exercise(loc: UiLocale) {
    let host = gtk4::Overlay::new();
    let window = libadwaita::ApplicationWindow::builder()
        .content(&host)
        .default_width(820)
        .default_height(620)
        .build();
    let pages = gtk4::Stack::new();
    host.set_child(Some(&pages));
    let tabs = gtk4::Stack::new();
    pages.add_named(&tabs, Some("active"));
    let hidden = gtk4::SearchEntry::new();
    tabs.add_named(&hidden, Some("hidden"));
    let content = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    let disabled = gtk4::SearchEntry::new();
    disabled.set_sensitive(false);
    content.append(&disabled);
    let local = gtk4::SearchEntry::new();
    content.append(&local);
    let apps = gtk4::Button::new();
    let login = gtk4::Button::new();
    let packages = gtk4::Button::new();
    let section = Rc::new(Cell::new(None));
    for (button, target) in [
        (&apps, InstalledSection::Apps),
        (&login, InstalledSection::Login),
        (&packages, InstalledSection::Packages),
    ] {
        content.append(button);
        let selected = section.clone();
        button.connect_clicked(move |_| selected.set(Some(target)));
    }
    tabs.add_named(&content, Some("shown"));
    tabs.set_visible_child_name("shown");

    let coord = DomainCoordinator::new(
        libadwaita::ToastOverlay::new(),
        host.clone(),
        StudioTab::Home,
    );
    let exact = coord.bind_installed_browser(&apps, &login, &packages, &local);
    let services = gtk4::SearchEntry::new();
    let scroll = gtk4::ScrolledWindow::builder().child(&services).build();
    content.append(&scroll);
    coord.set_building_tab(Some(StudioTab::StorageServices));
    coord.register_card("services-systemd", &scroll, &services);
    coord.set_building_tab(None);
    let applied = Rc::new(Cell::new(false));
    let flag = applied.clone();
    coord
        .apply_preset_hook
        .replace(Some(Rc::new(move |_| flag.set(true))));
    let opened = Rc::new(RefCell::new(Vec::<String>::new()));
    let record = opened.clone();
    let active = coord.active_tab.clone();

    let ui = view::build_overlay_widgets(&host, loc, true);
    let mut config = ActiveThemeConfig::from_files(
        &Default::default(),
        &Default::default(),
        &Default::default(),
        1.0,
    );
    config.locale = loc;
    config.reduced_motion = true;
    let theme = Rc::new(RefCell::new(config));
    let library = Rc::new(crate::runtime::applications::Library::default());
    let state = actions::JumpOverlayState::new(library.clone());
    let catalog = Rc::new(RefCell::new(build_jump_catalog(&[])));
    let populate = view::build_repopulate_fn(&catalog, &ui, &state, &theme);
    let execute = actions::build_execute_hit_fn(
        &ui,
        &state,
        &coord,
        Rc::new(|_| {}),
        Rc::new(move |tab, card, _| {
            active.replace(tab);
            record.borrow_mut().push(card.to_string());
        }),
        Rc::new(|_, _| {}),
        Rc::new(Cell::new(true)),
        Rc::default(),
        Rc::clone(&populate),
    );
    let close = actions::build_close_fn(&ui, &state);
    let toggle = actions::build_toggle_fn(&window, &ui, &state, &theme, &populate, &close);
    let sync = selection::wire_activation_signals(&ui, &state, &populate, &execute);
    shortcuts::install_entry_key_controller(&ui, &state, &close, &sync);
    shortcuts::install_window_key_controller(
        &window,
        &ui,
        coord.active_oobe.clone(),
        &pages,
        &toggle,
        &close,
        Rc::new(|_| {}),
        Rc::new(|| false),
        Rc::new(|| false),
    );
    actions::install_scrim_click_dismiss(&ui, &close);
    window.present();
    drain();
    assert!(!hidden.is_mapped());
    assert_eq!(
        shortcuts::find_visible_search_entry(pages.upcast_ref()),
        Some(local.clone())
    );

    toggle(None);
    drain();
    let entry = &ui.search_entry;
    let list = &ui.results_list;
    for (index, id) in [
        "pkg-browser",
        "services-systemd",
        "perf-processes",
        "configs-editor",
    ]
    .into_iter()
    .enumerate()
    {
        let hits = state.current_hits.borrow();
        let super::applications::Hit::Setting(item) = &hits[index] else {
            panic!("missing setting");
        };
        assert!(matches!(item.action, JumpAction::NavigateCard {card_id, ..} if card_id == id));
    }

    // The old selected row must stop working in the same signal turn.
    // No wait for GTK's delayed search-changed occurs before Enter.
    let previous = list.selected_row().unwrap();
    let query = if loc == UiLocale::ZhCn {
        "重启服务"
    } else {
        "services"
    };
    entry.set_text(query);
    list.emit_by_name::<()>("row-activated", &[&previous]);
    assert!(opened.borrow().is_empty());
    entry.emit_activate();
    assert_eq!(opened.take(), ["services-systemd"]);
    assert!(
        gtk4::prelude::GtkWindowExt::focus(&window)
            .is_some_and(|widget| widget == *services.upcast_ref::<gtk4::Widget>()
                || widget.is_ancestor(&services))
    );
    assert!(services.text().is_empty());
    assert!(!ui.scrim.is_visible());

    let id = niridesk_design::all_presets().first().unwrap().id;
    toggle(Some(id));
    drain();
    let retired = list.selected_row().unwrap();
    entry.insert_text("zzzzzzzzz", &mut (id.len() as i32));
    entry.emit_activate();
    assert!(!applied.get());
    assert!(ui.scrim.is_visible());
    assert!(list.selected_row().is_none());

    for (q, expected) in [
        ("应用", InstalledSection::Apps),
        ("startup apps", InstalledSection::Login),
        ("全部软件包", InstalledSection::Packages),
    ] {
        local.set_text("old query");
        toggle(Some(q));
        drain();
        list.emit_by_name::<()>("row-activated", &[&retired]);
        assert!(opened.borrow().is_empty());
        let current = list.selected_row().unwrap();
        current.emit_activate();
        assert_eq!(opened.take(), ["pkg-browser"]);
        assert_eq!(section.get(), Some(expected));
        assert!(local.text().is_empty());
    }
    assert!(!applied.get());

    toggle(Some("app"));
    entry.insert_text("s", &mut 3);
    entry.emit_activate();
    assert_eq!(opened.take(), ["pkg-browser"]);
    assert_eq!(section.get(), Some(InstalledSection::Apps));
    assert!(!applied.get());
    // Warm cache: an older row must not redirect to a same-ID replacement.
    use super::application_tests::{launcher, publish};
    let app = launcher("org.Fixture.Inkpad.desktop", "Inkpad", "速写本");
    let query = if loc == UiLocale::ZhCn {
        "速写本"
    } else {
        "inkpad"
    };
    publish(&library, 0, vec![app.clone()]);
    toggle(Some(query));
    drain();
    let retired = list.selected_row().unwrap();
    let mut replacement = app;
    replacement.exec_raw = "changed".into();
    publish(&library, 0, vec![replacement]);
    entry.emit_activate();
    assert!(opened.borrow().is_empty() && ui.scrim.is_visible());
    assert!(exact.borrow().is_none());
    list.emit_by_name::<()>("row-activated", &[&retired]);
    assert!(opened.borrow().is_empty());
    list.selected_row().unwrap().emit_activate();
    assert_eq!(opened.take(), ["pkg-browser"]);
    assert_eq!(local.text().as_str(), "org.Fixture.Inkpad.desktop");
    assert!(exact.borrow().as_ref().is_some_and(|app| app.current()));
    local.set_text("another");
    assert!(exact.borrow().is_none());
    assert!(!applied.get());
    coord.prune_tab(StudioTab::PackagesSecurity);
    assert!(!coord.select_installed_section(InstalledSection::Login));
    close();
    window.destroy();
    drain();
    eprintln!("JUMP_GTK_VERIFIED {loc:?}");
}

#[test]
fn keyboard_and_list_respect_text_selection_and_visible_page() {
    crate::run_on_adw_test_thread(|| {
        if gdk4::Display::default()
            .is_some_and(|display| display.type_().name() == "GdkBroadwayDisplay")
        {
            for loc in UiLocale::ALL {
                exercise(loc);
            }
        }
    });
}
