//! Mapped controls in tools/check-studio-rail.sh's disposable Broadway
//! session only. No live daemon or login state may be accessed by this test.

use super::*;
use libadwaita::prelude::*;
use niridesk_ipc::StudioTab;
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

fn until(tag: &str, test: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !test() {
        assert!(Instant::now() < end, "timed out waiting for {tag}");
        let _ = glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn find<T: IsA<gtk4::Widget>>(
    widget: &impl IsA<gtk4::Widget>,
    check: &impl Fn(&T) -> bool,
) -> Option<T> {
    let mut it = widget.first_child();
    while let Some(item) = it {
        it = item.next_sibling();
        if let Ok(found) = item.clone().downcast::<T>()
            && check(&found)
        {
            return Some(found);
        }
        if let Some(found) = find(&item, check) {
            return Some(found);
        }
    }
    None
}

fn selected(root: &Path) -> Choice {
    niridesk_sys::RailPlacementDocument::open_in(root)
        .unwrap()
        .value()
        .clone()
}

fn run_locale(root: &Path, loc: UiLocale) {
    let path = root.join("rail-placement.json");
    let original =
        "{\n \"placement\": {\"output\":\"unplugged-monitor\"}, \"custom\": [ 0, true ]\n}\n";
    fs::write(&path, original).unwrap();
    let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
    assert!(!rt.socket_path.exists());
    let host = gtk4::Overlay::new();
    let toast = libadwaita::ToastOverlay::new();
    let coord = DomainCoordinator::new(toast.clone(), host.clone(), StudioTab::Appearance);
    let preview = build(&rt, &coord, loc);
    assert!(
        !find::<gtk4::DropDown>(&preview, &|_| true)
            .unwrap()
            .is_sensitive()
    );
    rt.read_only_mode = false;
    let card = build(&rt, &coord, loc);
    let picker = find::<gtk4::DropDown>(&card, &|_| true).unwrap();
    let button = |label: &str| {
        find::<gtk4::Button>(&card, &|b| b.label().as_deref() == Some(label)).unwrap()
    };
    let undo = button(tr(loc, "撤销", "Undo"));
    let refresh = button(tr(loc, "刷新", "Refresh"));
    let retry = button(tr(loc, "重新应用", "Reapply"));
    let window = libadwaita::Window::new();
    window.set_default_size(540, 380);
    window.set_content(Some(&host));
    host.set_child(Some(&toast));
    toast.set_child(Some(&card));
    window.present();
    until("mapped picker", || {
        picker.is_mapped() && picker.is_sensitive()
    });
    assert!(card.measure(gtk4::Orientation::Horizontal, -1).0 <= 540);
    assert!(picker.has_css_class("nd-user-content"));
    assert!(picker.selected() >= 3);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    // A missing Shell cannot be reported as successful presentation.
    assert!(retry.is_visible());
    picker.set_selected(2);
    assert!(!picker.is_sensitive());
    until("save", || picker.is_sensitive());
    assert_eq!(selected(root), Choice::All);
    assert!(fs::read_to_string(&path).unwrap().contains("[ 0, true ]"));
    let inode = std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap());
    retry.emit_clicked();
    until("retry", || picker.is_sensitive());
    assert_eq!(
        inode,
        std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap())
    );
    assert!(undo.is_sensitive());
    undo.emit_clicked();
    until("undo", || picker.is_sensitive());
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let external = r#"{"placement":"focused","custom":[1]}"#;
    fs::write(&path, external).unwrap();
    picker.set_selected(2);
    until("conflict", || refresh.is_sensitive());
    assert!(!picker.is_sensitive());
    assert_eq!(fs::read_to_string(&path).unwrap(), external);
    refresh.emit_clicked();
    until("refresh", || picker.is_sensitive());
    assert_eq!(picker.selected(), 1);
    card.set_visible(false);
    until("unmap", || !picker.is_mapped());
    fs::write(&path, original).unwrap();
    card.set_visible(true);
    until("reopen", || {
        picker.is_mapped() && picker.is_sensitive() && picker.selected() >= 3
    });
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    window.close();
    until("closed", || !picker.is_mapped());
}

fn modules(root: &Path, loc: UiLocale) {
    use crate::domains::appearance::rail_modules_ui::build_rail_modules_card;

    let path = root.join("rail-layout.json");
    let initial = r#"{ "show_lunar_in_clock":true, "custom":[ 6, 5, 4 ],
       "capsules":[{"id":"cpu","label":"C","probe":{"kind":"sysfs_thermal","flags":123}}] }"#;
    fs::write(&path, initial).unwrap();
    let current = || {
        niridesk_sys::RailLayoutDocument::open_in(root)
            .unwrap()
            .value()
            .clone()
    };
    let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
    assert!(!rt.socket_path.exists());
    rt.read_only_mode = false;
    let host = gtk4::Overlay::new();
    let toast = libadwaita::ToastOverlay::new();
    let coord = DomainCoordinator::new(toast.clone(), host.clone(), StudioTab::Appearance);
    let card = build_rail_modules_card(&rt, &coord, loc);
    let button = |label: &str| {
        find::<gtk4::Button>(&card, &|btn| btn.label().as_deref() == Some(label)).unwrap()
    };
    let refresh = button(tr(loc, "刷新", "Refresh"));
    let retry = button(tr(loc, "重新应用", "Reapply"));
    let reset = button(tr(loc, "恢复默认", "Defaults"));
    let undo = button(tr(loc, "撤销", "Undo"));
    let lunar = find::<gtk4::Switch>(&card, &|_| true).unwrap();
    let window = libadwaita::Window::new();
    window.set_content(Some(&host));
    host.set_child(Some(&toast));
    toast.set_child(Some(&card));
    assert!(!lunar.is_sensitive());
    window.present();
    until("modules mapped", || {
        lunar.is_mapped() && lunar.is_sensitive()
    });
    assert!(lunar.is_active() && !undo.is_sensitive());
    assert!(card.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
    lunar.set_active(false);
    assert!(!reset.is_sensitive());
    until("switch saved", || undo.is_sensitive());
    assert!(!current().show_lunar_in_clock);
    assert!(retry.is_visible());
    let inode = std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap());
    retry.emit_clicked();
    until("retry without save", || undo.is_sensitive());
    assert_eq!(
        inode,
        std::os::unix::fs::MetadataExt::ino(&path.metadata().unwrap())
    );
    undo.emit_clicked();
    until("switch undo", || lunar.is_sensitive() && lunar.is_active());
    assert_eq!(fs::read_to_string(&path).unwrap(), initial);

    let expand = |label: &str| {
        let header = find::<gtk4::Label>(&card, &|l| l.text() == label).unwrap();
        let toggle = header
            .ancestor(gtk4::ToggleButton::static_type())
            .unwrap()
            .downcast::<gtk4::ToggleButton>()
            .unwrap();
        toggle.set_active(true);
    };
    expand(tr(loc, "控制区按钮顺序", "Controls Ordering"));
    let old = find::<gtk4::Button>(&card, &|b| {
        b.icon_name().as_deref() == Some("go-down-symbolic")
    })
    .unwrap();
    until("order visible", || old.is_mapped());
    let mut reordered = current().end_controls_order;
    reordered.swap(0, 1);
    old.emit_clicked();
    until("order saved", || undo.is_sensitive());
    assert_eq!(current().end_controls_order, reordered);
    old.emit_clicked();
    assert!(refresh.is_sensitive());
    reset.emit_clicked();
    until("reset", || refresh.is_sensitive());
    assert_eq!(current().capsules.len(), 1);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains(r#""flags":123"#)
    );
    assert_eq!(
        current().end_controls_order,
        niridesk_sys::RailControlSlot::CANONICAL
    );
    undo.emit_clicked();
    until("reset undone", || refresh.is_sensitive());
    assert_eq!(current().end_controls_order, reordered);

    expand(tr(
        loc,
        "自定义声明式状态胶囊",
        "Declarative Status Capsules",
    ));
    let add = button(tr(loc, "添加", "Add"));
    let entry = |label: &str| {
        find::<gtk4::Entry>(&card, &|e| e.placeholder_text().as_deref() == Some(label)).unwrap()
    };
    let label = entry(tr(loc, "短名", "Label"));
    let target = entry(tr(loc, "端口", "Port"));
    until("add mapped", || add.is_mapped());
    let interval = find::<gtk4::DropDown>(&card, &|menu| menu.is_mapped()).unwrap();
    assert_eq!(interval.selected(), 1);
    interval.set_selected(3);
    until("per-item interval", || refresh.is_sensitive());
    assert_eq!(current().capsules[0].interval_secs, 60);
    let hide = find::<gtk4::CheckButton>(&card, &|b| b.is_mapped()).unwrap();
    hide.set_active(true);
    until("inactive visibility", || refresh.is_sensitive());
    assert!(current().capsules[0].hide_when_inactive);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains(r#""flags":123"#)
    );
    assert!(card.measure(gtk4::Orientation::Horizontal, -1).0 <= 728);
    undo.emit_clicked();
    until("visibility undo", || refresh.is_sensitive());
    assert!(!current().capsules[0].hide_when_inactive);
    assert_eq!(current().capsules[0].interval_secs, 60);
    let user = find::<gtk4::ToggleButton>(&card, &|b| {
        b.label().as_deref() == Some(tr(loc, "用户服务", "User service"))
    })
    .unwrap();
    user.set_active(true);
    label.set_text("Audio");
    target.set_text("pipewire.service");
    add.emit_clicked();
    until("user service", || refresh.is_sensitive());
    assert!(matches!(
        current().capsules[1].probe,
        niridesk_sys::DeclarativeProbeKind::SystemdUnit { user_bus: true, .. }
    ));
    undo.emit_clicked();
    until("user service undo", || refresh.is_sensitive());
    find::<gtk4::ToggleButton>(&card, &|b| {
        b.label().as_deref() == Some(tr(loc, "端口", "Port"))
    })
    .unwrap()
    .set_active(true);
    label.set_text("DNS");
    target.set_text("53");
    let manual = r#"{"custom":"manual"}"#;
    fs::write(&path, manual).unwrap();
    add.emit_clicked();
    until("rejected edit", || refresh.is_sensitive());
    assert!(!add.is_sensitive());
    assert_eq!(label.text(), "DNS");
    assert_eq!(target.text(), "53");
    assert_eq!(fs::read_to_string(&path).unwrap(), manual);
    refresh.emit_clicked();
    until("external reload", || add.is_sensitive());
    add.emit_clicked();
    until("saved draft", || undo.is_sensitive());
    assert!(target.text().is_empty() && label.text().is_empty());
    assert_eq!(current().capsules.len(), 1);
    undo.emit_clicked();
    until("draft undo", || add.is_sensitive());
    assert_eq!(fs::read_to_string(&path).unwrap(), manual);
    fs::write(&path, "broken layout must be left alone").unwrap();
    refresh.emit_clicked();
    until("malformed", || refresh.is_sensitive());
    assert!(!reset.is_sensitive() && !lunar.is_sensitive());
    reset.emit_clicked();
    assert!(refresh.is_sensitive());
    window.close();
    until("modules closed", || !lunar.is_mapped());
}

#[test]
#[ignore = "isolated Studio session with a private XDG state root only"]
fn preferences_can_be_retried_and_undone_without_replacing_a_concurrent_edit() {
    assert_eq!(env::var("NIRIDESK_STUDIO_FIXTURE").unwrap(), "rail");
    assert_eq!(env::var("GDK_BACKEND").unwrap(), "broadway");
    assert_ne!(
        env::var("OUTER_NET").unwrap(),
        fs::read_link("/proc/self/ns/net")
            .unwrap()
            .to_string_lossy()
    );
    let root = PathBuf::from("/run/fixture/.local/state/niridesk");
    assert_eq!(env::current_dir().unwrap(), Path::new("/run/fixture"));
    assert_eq!(niridesk_sys::state_root_dir(), root);
    fs::create_dir_all(&root).unwrap();
    assert_eq!(root.canonicalize().unwrap(), root);
    let layout = root.join("rail-layout.json");
    fs::write(&layout, "broken layout must be left alone").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::run_on_adw_test_thread(move || {
        for loc in UiLocale::ALL {
            run_locale(&root, loc);
            modules(&root, loc);
        }
        tx.send(()).unwrap();
    });
    rx.try_recv().expect("GTK not initialized");
    assert_eq!(
        fs::read_to_string(layout).unwrap(),
        "broken layout must be left alone"
    );
    println!("RAIL_MODULES_VERIFIED");
    println!("RAIL_PLACEMENT_VERIFIED");
}
