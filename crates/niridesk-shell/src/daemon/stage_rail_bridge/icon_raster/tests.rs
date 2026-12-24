//! Security and bounded-decoding tests for `stage_rail_bridge::icon_raster`.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use niridesk_sys::{SniItemCategory, SniItemSnapshot, SniItemStatus};

use super::raster_io::{find_icon_file_in_dir, load_pixbuf_as_centered_rgba8};
use super::resolvers::resolve_sni_tray_icon_rgba8;

fn unique_tmp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "niridesk-stage-icon-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn find_icon_file_in_dir_rejects_traversal_and_relative_theme_dirs() {
    let root = unique_tmp_dir("find");
    let theme_dir = root.join("icons");
    fs::create_dir_all(&theme_dir).unwrap();
    fs::write(root.join("secret.png"), b"nope").unwrap();
    let valid_icon = theme_dir.join("app-ok.png");
    fs::write(&valid_icon, b"ok").unwrap();

    assert_eq!(find_icon_file_in_dir(&theme_dir, "../secret"), None);
    assert_eq!(find_icon_file_in_dir(&theme_dir, "/etc/passwd"), None);
    assert_eq!(find_icon_file_in_dir(&theme_dir, "a/b"), None);
    assert_eq!(find_icon_file_in_dir(&theme_dir, "bad\0name"), None);
    assert_eq!(find_icon_file_in_dir(Path::new("relative/icons"), "app-ok"), None);
    assert_eq!(
        find_icon_file_in_dir(&theme_dir, "app-ok"),
        Some(valid_icon)
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn bounded_icon_loader_rejects_directories_and_corrupt_raster_files() {
    let dir = unique_tmp_dir("decode");
    assert!(load_pixbuf_as_centered_rgba8(&dir, 32).is_none());
    assert!(load_pixbuf_as_centered_rgba8(&dir.join("missing.png"), 32).is_none());

    let corrupt = dir.join("corrupt.png");
    fs::write(&corrupt, b"\x89PNG\r\n\x1a\ntruncated").unwrap();
    assert!(load_pixbuf_as_centered_rgba8(&corrupt, 32).is_none());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn resolve_sni_tray_icon_rejects_relative_and_traversal_direct_paths() {
    let base = SniItemSnapshot {
        registered_id: "org.example.Test".into(),
        bus_name: ":1.99".into(),
        object_path: "/StatusNotifierItem".into(),
        interface_name: "org.kde.StatusNotifierItem".into(),
        id: "test-item".into(),
        title: "Test".into(),
        status: SniItemStatus::Active,
        category: SniItemCategory::ApplicationStatus,
        icon_name: "../nonexistent-niridesk-icon.png".into(),
        icon_theme_path: None,
        icon_pixmap: None,
        label: None,
        overlay_icon_name: None,
        attention_icon_name: None,
        tooltip: None,
        item_is_menu: false,
        menu_path: None,
        owner_pid: None,
        process_name: None,
    };
    assert!(resolve_sni_tray_icon_rgba8(&base, 26).is_none());

    let rel = SniItemSnapshot {
        icon_name: "relative/path/no-such-icon.png".into(),
        ..base
    };
    assert!(resolve_sni_tray_icon_rgba8(&rel, 26).is_none());
}
