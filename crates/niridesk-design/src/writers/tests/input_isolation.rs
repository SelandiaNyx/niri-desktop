//! Theme publication owns assets only. Tests confine all I/O to fixtures,
//! never loading Fcitx5, editor state, or a session bus.

use super::super::*;
use crate::tokens::EyeCareMode;
use std::os::unix::fs::{MetadataExt, symlink};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn fixture(tag: &str) -> (Sandbox, ThemeTargetPaths) {
    let path = std::env::temp_dir().join(format!("nd-fcitx-assets-{}-{tag}", std::process::id()));
    fs::create_dir(&path).unwrap();
    let targets = ThemeTargetPaths::under_roots(path.join("config"), path.join("data"));
    (Sandbox(path), targets)
}

fn write(targets: &ThemeTargetPaths, mode: ColorMode) {
    let theme = default_preset().resolve(mode, EyeCareMode::Comfort, false);
    let paths = write_cross_app_themes(&theme, targets, 1.0).unwrap();
    assert_eq!(paths.len(), 30);
    assert!(paths.contains(&targets.fcitx5_theme_dir.join("theme.conf")));
    assert!(!paths.contains(&targets.fcitx5_classicui_conf));
}

#[test]
fn inactive_input_never_initializes_user_settings_or_follows_a_symlink() {
    let (_sandbox, targets) = fixture("untouched");
    write(&targets, ColorMode::Dark);
    let path = &targets.fcitx5_classicui_conf;
    let folder = path.parent().unwrap();
    assert!(!folder.exists());
    fs::create_dir_all(folder).unwrap();
    let decoy = folder.join("mine");
    fs::write(&decoy, "The choice belongs to the user").unwrap();
    symlink(&decoy, path).unwrap();
    write(&targets, ColorMode::Light);
    assert!(path.is_symlink());
    assert_eq!(
        fs::read_to_string(&decoy).unwrap(),
        "The choice belongs to the user"
    );
}

#[test]
fn new_assets_never_change_the_users_choice_font_metadata_or_original_bytes() {
    let (_sandbox, targets) = fixture("custom");
    let path = &targets.fcitx5_classicui_conf;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    for contents in [
        b"Theme=niridesk\nFont=My Font 11\nUseDarkTheme=True\n".to_vec(),
        b"Theme=Mine\r\nTheme=Legacy\r\n[Section]\r\nFont=x\r\n".to_vec(),
        vec![0xff; 300 * 1024],
    ] {
        fs::write(path, &contents).unwrap();
        let inode = fs::metadata(path).unwrap().ino();
        write(&targets, ColorMode::Light);
        let asset = targets.fcitx5_theme_dir.join("theme.conf");
        let first = fs::read(&asset).unwrap();
        write(&targets, ColorMode::Dark);
        assert_ne!(first, fs::read(&asset).unwrap());
        assert_eq!(fs::read(path).unwrap(), contents);
        assert_eq!(fs::metadata(path).unwrap().ino(), inode);
    }
}
