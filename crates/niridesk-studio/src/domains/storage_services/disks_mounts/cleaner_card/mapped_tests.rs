//! Real mapped GTK interactions with the disposable home and bind mount
//! prepared by tools/check-studio-cleanup.sh. Never use a session cache.

use super::build_cleaner_card;
use crate::{domains::DomainCoordinator, runtime::StudioRuntime};
use libadwaita::prelude::*;
use niridesk_design::tr;
use niridesk_ipc::{StudioTab, UiLocale};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const INFO: &str = "[Trash Info]\nPath=/private/original\nDeletionDate=2024-01-02T12:34:56\n";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfixture";

fn fixture() -> PathBuf {
    let home = PathBuf::from("/run/fixture");
    assert_eq!(env::var("NIRIDESK_STUDIO_FIXTURE").unwrap(), "cleanup");
    assert_eq!(env::var("GDK_BACKEND").unwrap(), "broadway");
    assert_eq!(env::current_dir().unwrap(), home);
    assert_eq!(home.canonicalize().unwrap(), home);
    for (key, expected) in [
        ("HOME", home.clone()),
        ("XDG_CACHE_HOME", home.join(".cache")),
        ("XDG_DATA_HOME", home.join(".local/share")),
    ] {
        assert_eq!(PathBuf::from(env::var_os(key).unwrap()), expected);
        assert_eq!(expected.canonicalize().unwrap(), expected);
    }
    assert_ne!(
        env::var_os("OUTER_NET").unwrap(),
        fs::read_link("/proc/self/ns/net").unwrap().as_os_str()
    );
    let trash = home.join(".local/share/Trash");
    assert_eq!(fs::read_dir(trash.join("files")).unwrap().count(), 1);
    assert_eq!(fs::read_dir(trash.join("info")).unwrap().count(), 0);
    assert_eq!(
        fs::read(trash.join("files/mounted/sentinel")).unwrap(),
        b"synthetic\n"
    );
    assert!(
        fs::read_to_string("/proc/self/mountinfo")
            .unwrap()
            .contains(" /run/fixture/.local/share/Trash/files/mounted ")
    );
    assert!(!home.join(".cache/thumbnails").exists());
    home
}

fn widgets(root: &impl IsA<gtk4::Widget>) -> Vec<gtk4::Widget> {
    let mut result = Vec::new();
    let mut it = root.first_child();
    while let Some(item) = it {
        it = item.next_sibling();
        result.extend(widgets(&item));
        result.push(item);
    }
    result
}

fn button(root: &impl IsA<gtk4::Widget>, label: &str) -> gtk4::Button {
    widgets(root)
        .into_iter()
        .filter_map(|item| item.downcast::<gtk4::Button>().ok())
        .find(|btn| {
            btn.label().as_deref() == Some(label) || btn.tooltip_text().as_deref() == Some(label)
        })
        .expect("missing button")
}

fn checks(dialog: &libadwaita::AlertDialog) -> Vec<gtk4::CheckButton> {
    widgets(&dialog.extra_child().unwrap())
        .into_iter()
        .filter_map(|w| w.downcast::<gtk4::CheckButton>().ok())
        .collect()
}

fn until(tag: &str, test: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !test() {
        assert!(Instant::now() < end, "timed out waiting for {tag}");
        let _ = glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn open(window: &libadwaita::Window, btn: &gtk4::Button) -> libadwaita::AlertDialog {
    assert!(btn.is_sensitive());
    btn.emit_clicked();
    assert!(!btn.is_sensitive());
    btn.emit_clicked();
    until("review", || window.visible_dialog().is_some());
    let dialog = window
        .visible_dialog()
        .unwrap()
        .downcast::<libadwaita::AlertDialog>()
        .unwrap();
    assert_eq!(dialog.default_response().as_deref(), Some("cancel"));
    assert_eq!(dialog.close_response().as_str(), "cancel");
    assert_eq!(
        dialog.response_appearance("confirm"),
        libadwaita::ResponseAppearance::Destructive
    );
    assert!(!dialog.body().contains("/private"));
    dialog
}

fn run_locale(home: &Path, loc: UiLocale) {
    let (mut rt, _) = StudioRuntime::initialize_fast(true).unwrap();
    let host = gtk4::Overlay::new();
    let toast = libadwaita::ToastOverlay::new();
    let coord = DomainCoordinator::new(toast.clone(), host.clone(), StudioTab::StorageServices);
    let preview = build_cleaner_card(&rt, &coord, loc);
    let cache_label = tr(loc, "缩略图缓存", "Thumbnail cache");
    let trash_label = tr(loc, "个人回收站", "Home trash");
    assert!(!button(&preview, cache_label).is_sensitive());
    assert!(!button(&preview, trash_label).is_sensitive());
    rt.read_only_mode = false;
    let window = libadwaita::Window::new();
    window.set_default_size(520, 650);
    let card = build_cleaner_card(&rt, &coord, loc);
    let thumb = button(&card, cache_label);
    let trash = button(&card, trash_label);
    window.set_content(Some(&host));
    host.set_child(Some(&toast));
    toast.set_child(Some(&card));
    window.present();
    until("mapped trash", || trash.is_mapped());
    assert!(card.measure(gtk4::Orientation::Horizontal, -1).0 <= 520);
    let files = home.join(".local/share/Trash/files");
    let info = home.join(".local/share/Trash/info");
    let cache = home.join(".cache/thumbnails/normal");
    fs::create_dir_all(&cache).unwrap();
    let png = cache.join("12345678901234567890123456789012.png");
    fs::write(&png, PNG).unwrap();
    for index in 0..8 {
        fs::write(files.join(format!("item{index}")), b"keep").unwrap();
        fs::write(info.join(format!("item{index}.trashinfo")), INFO).unwrap();
    }
    let confirm = tr(loc, "永久删除", "Delete permanently");
    let cancel = tr(loc, "取消", "Cancel");
    let all = tr(loc, "全选", "Select all");
    let settle = |btn: &gtk4::Button| {
        until("worker completion", || {
            window.visible_dialog().is_none() && btn.is_sensitive()
        })
    };
    let dialog = open(&window, &trash);
    assert!(!dialog.is_response_enabled("confirm"));
    assert_eq!(checks(&dialog).len(), 6);
    button(&dialog, all).emit_clicked();
    assert!(dialog.is_response_enabled("confirm"));
    button(&dialog, tr(loc, "取消全选", "Clear selection")).emit_clicked();
    assert!(!dialog.is_response_enabled("confirm"));
    button(&dialog, cancel).emit_clicked();
    settle(&trash);
    assert_eq!(fs::read_dir(&files).unwrap().count(), 9);
    let dialog = open(&window, &trash);
    checks(&dialog)[0].set_active(true);
    fs::write(files.join("later"), b"new").unwrap();
    button(&dialog, confirm).emit_clicked();
    settle(&trash);
    assert_eq!(fs::read_dir(&files).unwrap().count(), 10);
    assert!(files.join("item0").is_file());
    let dialog = open(&window, &trash);
    checks(&dialog)[1].set_active(true);
    button(&dialog, tr(loc, "下一页", "Next page")).emit_clicked();
    assert_eq!(checks(&dialog).len(), 2);
    checks(&dialog)[1].set_active(true);
    button(&dialog, tr(loc, "上一页", "Previous page")).emit_clicked();
    assert!(checks(&dialog)[1].is_active());
    for check in checks(&dialog) {
        assert!(
            widgets(&check)
                .iter()
                .any(|w| w.has_css_class("nd-user-content"))
        );
    }
    button(&dialog, confirm).emit_clicked();
    settle(&trash);
    for index in 0..8 {
        let keep = index != 1 && index != 7;
        assert_eq!(files.join(format!("item{index}")).exists(), keep);
        assert_eq!(info.join(format!("item{index}.trashinfo")).exists(), keep);
    }
    assert!(files.join("later").is_file() && files.join("mounted/sentinel").is_file());
    let dialog = open(&window, &thumb);
    assert!(dialog.is_response_enabled("confirm"));
    thumb.set_visible(false);
    thumb.set_visible(true);
    until("thumbnail remap", || thumb.is_mapped());
    button(&dialog, confirm).emit_clicked();
    settle(&thumb);
    assert!(png.is_file());
    let dialog = open(&window, &thumb);
    button(&dialog, confirm).emit_clicked();
    settle(&thumb);
    assert!(!png.exists() && cache.is_dir());
    let dialog = open(&window, &trash);
    button(&dialog, all).emit_clicked();
    button(&dialog, confirm).emit_clicked();
    settle(&trash);
    assert_eq!(fs::read_dir(&files).unwrap().count(), 2);
    assert!(files.join("later").is_file() && files.join("mounted/sentinel").is_file());
    assert!(info.join("mounted.trashinfo").is_file());
    window.close();
    fs::remove_file(files.join("later")).unwrap();
}

#[test]
#[ignore = "disposable Broadway home and a nested bind mount only"]
fn mapped_trash_selection_and_thumbnail_confirmation() {
    let home = fixture();
    fs::write(home.join(".local/share/Trash/info/mounted.trashinfo"), INFO).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    crate::run_on_adw_test_thread(move || {
        for loc in UiLocale::ALL {
            run_locale(&home, loc);
        }
        tx.send(()).unwrap();
    });
    rx.try_recv().expect("GTK was not initialized");
}
