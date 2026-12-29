//! Unit tests for `config_manager::catalog` static inventory, metadata, symlink-escape guards,
//! deduplication, filtering, and deterministic per-directory capping.
//!
//! Uses isolated per-test RAII temp directories (zero hardcoded host paths, zero `env::set_var`).

use std::collections::HashSet;
use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::system_etc::{
    BoundedDropinTopK, MAX_DYNAMIC_ETC_ENTRIES_PER_DIR, MAX_DYNAMIC_ETC_SCAN_ITEMS,
};
use crate::system_ops::config_manager::{
    ConfigCatalogEntry, ConfigCategory, ConfigFilesManager, ConfigSyntaxKind,
};
use crate::system_ops::current_unix_ms;

type DynamicExpect<'a> = (&'a str, &'a str, ConfigSyntaxKind, &'a str, &'a str);

static FIXTURE_SEQ: AtomicU64 = AtomicU64::new(1);

const EXPECTED_NIRI_STATIC_COUNT: usize = 14;
const EXPECTED_APP_STATIC_COUNT: usize = 18;
const EXPECTED_ETC_STATIC_COUNT: usize = 17;
const EXPECTED_TOTAL_STATIC_COUNT: usize =
    EXPECTED_NIRI_STATIC_COUNT + EXPECTED_APP_STATIC_COUNT + EXPECTED_ETC_STATIC_COUNT;

const _: () = {
    assert!(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR > 0);
    assert!(MAX_DYNAMIC_ETC_SCAN_ITEMS >= MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert!(EXPECTED_TOTAL_STATIC_COUNT == 49);
};

struct TempCatalogFixture {
    root: PathBuf,
    niri_dir: PathBuf,
    xdg_dir: PathBuf,
    home_dir: PathBuf,
    bak_dir: PathBuf,
    etc_dir: PathBuf,
}

impl TempCatalogFixture {
    fn new(label: &str) -> Self {
        let seq = FIXTURE_SEQ.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "niridesk-cfg-cat-{label}-{}-{}-{seq}",
            std::process::id(),
            current_unix_ms()
        ));
        let _ = fs::remove_dir_all(&root);
        let niri_dir = root.join("niri");
        let xdg_dir = root.join("xdg");
        let home_dir = root.join("home");
        let bak_dir = root.join("backups");
        let etc_dir = root.join("etc");

        fs::create_dir_all(&niri_dir).unwrap();
        fs::create_dir_all(&xdg_dir).unwrap();
        fs::create_dir_all(&home_dir).unwrap();

        Self {
            root,
            niri_dir,
            xdg_dir,
            home_dir,
            bak_dir,
            etc_dir,
        }
    }

    fn manager(&self) -> ConfigFilesManager {
        ConfigFilesManager::new(&self.niri_dir, &self.xdg_dir, &self.bak_dir)
            .with_home_dir(&self.home_dir)
            .with_etc_root(&self.etc_dir)
    }

    fn write_file(&self, path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }
}

impl Drop for TempCatalogFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn find_entry<'a>(cat: &'a [ConfigCatalogEntry], id: &str) -> Option<&'a ConfigCatalogEntry> {
    cat.iter().find(|e| e.id == id)
}

#[test]
fn catalog_rejects_escaped_etc_subdir_symlink_and_escaped_xe_psr_symlink() {
    let fx = TempCatalogFixture::new("esc");
    let outside_dir = fx.root.join("outside_sysctl");
    let outside_xe = fx.root.join("outside_xe.conf");

    fs::create_dir_all(fx.etc_dir.join("modprobe.d")).unwrap();
    fs::create_dir_all(&outside_dir).unwrap();
    fs::write(outside_dir.join("99-escaped.conf"), "vm.swappiness = 10\n").unwrap();
    fs::write(&outside_xe, "options xe enable_psr=0\n").unwrap();

    symlink(&outside_dir, fx.etc_dir.join("sysctl.d")).unwrap();
    symlink(
        &outside_xe,
        fx.etc_dir.join("modprobe.d/xe-display-stability.conf"),
    )
    .unwrap();

    let mgr = fx.manager();
    let cat = mgr.catalog();

    assert!(find_entry(&cat, "etc.xe_psr").is_none());
    assert!(find_entry(&cat, "etc.sysctl.99-escaped.conf").is_none());

    // A symlinked drop-in dir pointing into a sensitive subdir inside `etc_dir` must also be skipped.
    let sens_dir = fx.etc_dir.join("sudoers.d");
    fx.write_file(&sens_dir.join("99-rule.conf"), "k = 1\n");
    symlink(&sens_dir, fx.etc_dir.join("tmpfiles.d")).unwrap();
    let cat2 = mgr.catalog();
    assert!(find_entry(&cat2, "etc.tmpfiles.99-rule.conf").is_none());
}

#[test]
fn catalog_caps_dynamic_etc_dropins_deterministically_per_directory() {
    let fx = TempCatalogFixture::new("cap");
    let sysctl_dir = fx.etc_dir.join("sysctl.d");
    fs::create_dir_all(&sysctl_dir).unwrap();

    for idx in 0..(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR + 15) {
        fs::write(sysctl_dir.join(format!("{idx:03}-rule.conf")), "k = 1\n").unwrap();
    }

    let dynamic_sysctl: Vec<String> = fx
        .manager()
        .catalog()
        .into_iter()
        .filter(|e| e.id.starts_with("etc.sysctl."))
        .map(|e| e.id)
        .collect();

    assert_eq!(dynamic_sysctl.len(), MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert_eq!(
        dynamic_sysctl.first().map(String::as_str),
        Some("etc.sysctl.000-rule.conf")
    );
    assert_eq!(
        dynamic_sysctl.last().map(String::as_str),
        Some("etc.sysctl.127-rule.conf")
    );
}

#[test]
fn catalog_static_entries_have_exact_counts_unique_ids_and_bilingual_fields() {
    const {
        assert!(EXPECTED_NIRI_STATIC_COUNT == 14);
        assert!(EXPECTED_APP_STATIC_COUNT == 18);
        assert!(EXPECTED_ETC_STATIC_COUNT == 17);
    }

    let fx = TempCatalogFixture::new("static");
    let cat = fx.manager().catalog();

    assert_eq!(cat.len(), EXPECTED_TOTAL_STATIC_COUNT);
    for (id, leaf) in [
        ("etc.locale_conf", "locale.conf"),
        ("etc.vconsole", "vconsole.conf"),
    ] {
        let item = find_entry(&cat, id).unwrap();
        assert_eq!(item.path, fx.etc_dir.join(leaf));
        assert!(!item.read_only && item.requires_polkit);
        let target = niridesk_config::SystemTarget::from_id(id).unwrap();
        assert_eq!(target.path(), format!("/etc/{leaf}"));
    }

    let mut seen_ids = HashSet::with_capacity(cat.len());
    let mut seen_paths = HashSet::with_capacity(cat.len());
    let mut niri_count = 0usize;
    let mut app_count = 0usize;
    let mut etc_count = 0usize;

    let manager = fx.manager();
    for entry in &cat {
        assert_eq!(&manager.find_entry(&entry.id).unwrap(), entry);
        assert!(
            seen_ids.insert(entry.id.as_str()),
            "duplicate id: {}",
            entry.id
        );
        assert!(
            seen_paths.insert(entry.path.as_path()),
            "duplicate path: {:?}",
            entry.path
        );
        assert!(!entry.exists, "expected missing file for {}", entry.id);
        assert!(
            !entry.title_zh.trim().is_empty(),
            "empty title_zh: {}",
            entry.id
        );
        assert!(
            !entry.title_en.trim().is_empty(),
            "empty title_en: {}",
            entry.id
        );
        assert!(
            !entry.description_zh.trim().is_empty(),
            "empty description_zh: {}",
            entry.id
        );
        assert!(
            !entry.description_en.trim().is_empty(),
            "empty description_en: {}",
            entry.id
        );
        assert_eq!(entry.title(true), entry.title_zh);
        assert_eq!(entry.title(false), entry.title_en);
        assert_eq!(entry.description(true), entry.description_zh);
        assert_eq!(entry.description(false), entry.description_en);

        match entry.category {
            ConfigCategory::NiriModules => {
                niri_count += 1;
                assert_eq!(entry.syntax, ConfigSyntaxKind::Kdl, "{}", entry.id);
                assert!(!entry.read_only, "{}", entry.id);
                assert!(!entry.requires_polkit, "{}", entry.id);
            }
            ConfigCategory::DesktopApps => {
                app_count += 1;
                assert!(!entry.read_only, "{}", entry.id);
                assert!(!entry.requires_polkit, "{}", entry.id);
            }
            ConfigCategory::ReadOnlySystemEtc => {
                etc_count += 1;
                if niridesk_config::SystemTarget::from_id(&entry.id).is_none() {
                    assert!(entry.read_only);
                    assert!(!entry.requires_polkit);
                } else {
                    assert!(!entry.read_only, "{}", entry.id);
                    assert!(entry.requires_polkit, "{}", entry.id);
                }
            }
        }
    }

    assert_eq!(niri_count, EXPECTED_NIRI_STATIC_COUNT);
    assert_eq!(app_count, EXPECTED_APP_STATIC_COUNT);
    assert_eq!(etc_count, EXPECTED_ETC_STATIC_COUNT);
}

#[test]
fn camera_rule_has_one_typed_target_even_when_the_directory_is_discovered() {
    let fx = TempCatalogFixture::new("camera");
    let path = fx.etc_dir.join("modprobe.d/98-niridesk-camera-block.conf");
    fx.write_file(&path, niridesk_config::camera::BLOCK);
    let catalog = fx.manager().catalog();
    let row = find_entry(&catalog, "etc.camera_uvc_block").unwrap();
    assert_eq!(row.path, path);
    assert!(row.exists && row.requires_polkit && !row.read_only);
    assert_eq!(row.syntax, ConfigSyntaxKind::IniOrConf);
    // Dynamic modprobe discovery must not expose an alternate raw-writer path.
    assert_eq!(catalog.iter().filter(|entry| entry.path == path).count(), 1);
    assert!(
        !catalog
            .iter()
            .any(|entry| entry.id == "etc.modprobe.98-niridesk-camera-block.conf")
    );
}

#[test]
fn catalog_tracks_home_bashrc_and_file_existence_for_dirs_and_symlinks() {
    let fx = TempCatalogFixture::new("exists");
    let bashrc_path = fx.home_dir.join(".bashrc");
    let input_kdl = fx.niri_dir.join("conf/input.kdl");
    let real_layout = fx.root.join("real-layout.kdl");
    let layout_kdl = fx.niri_dir.join("conf/layout.kdl");
    let binds_kdl = fx.niri_dir.join("conf/binds.kdl");
    let alacritty_dir_as_file = fx.xdg_dir.join("alacritty/alacritty.toml");

    fx.write_file(&bashrc_path, "# bash\n");
    fx.write_file(&input_kdl, "input {}\n");
    fx.write_file(&real_layout, "layout {}\n");
    fs::create_dir_all(layout_kdl.parent().unwrap()).unwrap();
    symlink(&real_layout, &layout_kdl).unwrap();
    symlink(fx.root.join("missing.kdl"), &binds_kdl).unwrap();
    fs::create_dir_all(&alacritty_dir_as_file).unwrap();

    let cat = fx.manager().catalog();

    let bashrc = find_entry(&cat, "app.bashrc").expect("app.bashrc missing");
    assert_eq!(bashrc.path, bashrc_path);
    assert!(bashrc.exists);

    assert!(find_entry(&cat, "niri.input").unwrap().exists);
    assert!(find_entry(&cat, "niri.layout").unwrap().exists);
    assert!(!find_entry(&cat, "niri.binds").unwrap().exists);
    assert!(!find_entry(&cat, "app.alacritty").unwrap().exists);
}

#[test]
fn catalog_xe_psr_accepts_safe_targets_and_rejects_dir_dangling_and_sensitive() {
    // 1. Regular file inside etc_dir -> included as etc.xe_psr and not duplicated dynamically.
    let fx_file = TempCatalogFixture::new("xe-file");
    fx_file.write_file(
        &fx_file.etc_dir.join("modprobe.d/xe-display-stability.conf"),
        "options xe enable_psr=0\n",
    );
    let cat_file = fx_file.manager().catalog();
    let xe = find_entry(&cat_file, "etc.xe_psr").expect("etc.xe_psr must be included");
    assert!(xe.exists);
    assert!(xe.read_only);
    assert!(!xe.requires_polkit);
    assert_eq!(xe.syntax, ConfigSyntaxKind::IniOrConf);
    assert!(find_entry(&cat_file, "etc.modprobe.xe-display-stability.conf").is_none());

    // 2. Symlink to safe sibling file inside etc_dir -> included and deduplicates target.
    let fx_link = TempCatalogFixture::new("xe-link");
    let real_xe = fx_link.etc_dir.join("modprobe.d/00-real-xe.conf");
    fx_link.write_file(&real_xe, "options xe enable_psr=0\n");
    symlink(
        &real_xe,
        fx_link.etc_dir.join("modprobe.d/xe-display-stability.conf"),
    )
    .unwrap();
    let cat_link = fx_link.manager().catalog();
    assert!(find_entry(&cat_link, "etc.xe_psr").is_some());
    assert!(find_entry(&cat_link, "etc.modprobe.00-real-xe.conf").is_none());

    // 3. Directory at xe-display-stability.conf -> rejected.
    let fx_dir = TempCatalogFixture::new("xe-dir");
    fs::create_dir_all(fx_dir.etc_dir.join("modprobe.d/xe-display-stability.conf")).unwrap();
    let cat_dir = fx_dir.manager().catalog();
    assert!(find_entry(&cat_dir, "etc.xe_psr").is_none());
    assert!(find_entry(&cat_dir, "etc.modprobe.xe-display-stability.conf").is_none());

    // 4. Dangling symlink -> rejected.
    let fx_dang = TempCatalogFixture::new("xe-dangling");
    fs::create_dir_all(fx_dang.etc_dir.join("modprobe.d")).unwrap();
    symlink(
        fx_dang.etc_dir.join("modprobe.d/nope.conf"),
        fx_dang.etc_dir.join("modprobe.d/xe-display-stability.conf"),
    )
    .unwrap();
    let cat_dang = fx_dang.manager().catalog();
    assert!(find_entry(&cat_dang, "etc.xe_psr").is_none());

    // 5. Symlink to sensitive file inside etc_dir -> rejected.
    let fx_sens = TempCatalogFixture::new("xe-sens");
    let shadow = fx_sens.etc_dir.join("shadow");
    fx_sens.write_file(&shadow, "root:!:0:0:99999:7:::\n");
    fs::create_dir_all(fx_sens.etc_dir.join("modprobe.d")).unwrap();
    symlink(
        &shadow,
        fx_sens.etc_dir.join("modprobe.d/xe-display-stability.conf"),
    )
    .unwrap();
    let cat_sens = fx_sens.manager().catalog();
    assert!(find_entry(&cat_sens, "etc.xe_psr").is_none());
    assert!(find_entry(&cat_sens, "etc.modprobe.xe-display-stability.conf").is_none());
}

mod dynamic;
