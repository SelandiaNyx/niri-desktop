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
const EXPECTED_ETC_STATIC_COUNT: usize = 12;
const EXPECTED_TOTAL_STATIC_COUNT: usize =
    EXPECTED_NIRI_STATIC_COUNT + EXPECTED_APP_STATIC_COUNT + EXPECTED_ETC_STATIC_COUNT;

const _: () = {
    assert!(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR > 0);
    assert!(MAX_DYNAMIC_ETC_SCAN_ITEMS >= MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert!(EXPECTED_TOTAL_STATIC_COUNT == 44);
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
        assert!(EXPECTED_ETC_STATIC_COUNT == 12);
    }

    let fx = TempCatalogFixture::new("static");
    let cat = fx.manager().catalog();

    assert_eq!(cat.len(), EXPECTED_TOTAL_STATIC_COUNT);

    let mut seen_ids = HashSet::with_capacity(cat.len());
    let mut seen_paths = HashSet::with_capacity(cat.len());
    let mut niri_count = 0usize;
    let mut app_count = 0usize;
    let mut etc_count = 0usize;

    for entry in &cat {
        assert!(seen_ids.insert(entry.id.as_str()), "duplicate id: {}", entry.id);
        assert!(
            seen_paths.insert(entry.path.as_path()),
            "duplicate path: {:?}",
            entry.path
        );
        assert!(!entry.exists, "expected missing file for {}", entry.id);
        assert!(!entry.title_zh.trim().is_empty(), "empty title_zh: {}", entry.id);
        assert!(!entry.title_en.trim().is_empty(), "empty title_en: {}", entry.id);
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
                if entry.id == "etc.fstab" {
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
    assert!(!xe.read_only);
    assert!(xe.requires_polkit);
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

#[test]
fn catalog_discovers_all_four_dynamic_etc_dirs_and_deduplicates_static_entries() {
    let fx = TempCatalogFixture::new("four-dirs");
    let specs: [DynamicExpect<'_>; 4] = [
        (
            "sysctl.d/50-tuning.conf",
            "etc.sysctl.50-tuning.conf",
            ConfigSyntaxKind::IniOrConf,
            "内核参数 50-tuning.conf",
            "Sysctl Config: 50-tuning.conf",
        ),
        (
            "tmpfiles.d/50-app@1.conf",
            "etc.tmpfiles.50-app@1.conf",
            ConfigSyntaxKind::IniOrConf,
            "临时文件规则 50-app@1.conf",
            "Tmpfiles Rule: 50-app@1.conf",
        ),
        (
            "modprobe.d/50-driver.conf",
            "etc.modprobe.50-driver.conf",
            ConfigSyntaxKind::IniOrConf,
            "内核模块配置 50-driver.conf",
            "Modprobe Config: 50-driver.conf",
        ),
        (
            "udev/rules.d/60-seat@1.rules",
            "etc.udev.60-seat@1.rules",
            ConfigSyntaxKind::PlainText,
            "设备规则 60-seat@1.rules",
            "Udev Rule: 60-seat@1.rules",
        ),
    ];
    for (rel, _, _, _, _) in specs {
        fx.write_file(&fx.etc_dir.join(rel), "# ok\n");
    }
    // Static collisions must flip `exists = true` without adding duplicate dynamic entries.
    fx.write_file(&fx.etc_dir.join("sysctl.d/99-niridesk-studio.conf"), "k=1\n");
    fx.write_file(&fx.etc_dir.join("tmpfiles.d/99-niridesk-thp-madvise.conf"), "k=1\n");
    fx.write_file(&fx.etc_dir.join("modprobe.d/99-niridesk-blacklist.conf"), "k=1\n");

    let cat = fx.manager().catalog();

    for (_, id, syntax, title_zh, title_en) in specs {
        let entry = find_entry(&cat, id).unwrap_or_else(|| panic!("missing dynamic {id}"));
        assert_eq!(entry.category, ConfigCategory::ReadOnlySystemEtc);
        assert_eq!(entry.syntax, syntax);
        assert!(!entry.read_only);
        assert!(entry.requires_polkit);
        assert!(entry.exists);
        assert_eq!(entry.title_zh, title_zh);
        assert_eq!(entry.title_en, title_en);
    }

    assert!(find_entry(&cat, "etc.sysctl_studio").unwrap().exists);
    assert!(find_entry(&cat, "etc.sysctl.99-niridesk-studio.conf").is_none());
    assert!(find_entry(&cat, "etc.thp_madvise").unwrap().exists);
    assert!(find_entry(&cat, "etc.tmpfiles.99-niridesk-thp-madvise.conf").is_none());
    assert!(find_entry(&cat, "etc.modprobe_blacklist_niridesk").unwrap().exists);
    assert!(find_entry(&cat, "etc.modprobe.99-niridesk-blacklist.conf").is_none());
}

#[test]
fn catalog_filters_bad_extensions_unsafe_names_non_utf8_sensitive_and_dirs() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let fx = TempCatalogFixture::new("filter");
    let sysctl = fx.etc_dir.join("sysctl.d");
    let udev = fx.etc_dir.join("udev/rules.d");
    fs::create_dir_all(&sysctl).unwrap();
    fs::create_dir_all(&udev).unwrap();

    for bad in [
        "a.txt",
        "b.conf.bak",
        "c.conf.pacnew",
        "d.rules",
        "f.CONF",
        ".hidden.conf",
        "has space.conf",
        "bad$name.conf",
        "semi;colon.conf",
        "doas.conf",
        "wpa_supplicant.conf",
        "wpa_supplicant-wlan0.conf",
        "id_rsa.conf",
    ] {
        fs::write(sysctl.join(bad), "k = 1\n").unwrap();
    }
    fs::write(udev.join("wrong.conf"), "k = 1\n").unwrap();
    fs::write(udev.join("upper.RULES"), "k = 1\n").unwrap();
    fs::create_dir_all(sysctl.join("subdir.conf")).unwrap();
    symlink(sysctl.join("missing.conf"), sysctl.join("dangling.conf")).unwrap();
    fs::write(sysctl.join(OsString::from_vec(b"bad-\xff.conf".to_vec())), "k = 1\n").unwrap();

    // Control entry with every allowed filename character class (`alnum`, `-`, `_`, `.`, `@`).
    fs::write(sysctl.join("10-a_b-c@d.conf"), "k = 1\n").unwrap();

    let dynamic_ids: Vec<String> = fx
        .manager()
        .catalog()
        .into_iter()
        .filter(|e| e.id.starts_with("etc.sysctl.") || e.id.starts_with("etc.udev."))
        .map(|e| e.id)
        .collect();

    assert_eq!(dynamic_ids, vec!["etc.sysctl.10-a_b-c@d.conf"]);
}

#[test]
fn catalog_rejects_sibling_prefix_escape_and_deduplicates_in_etc_aliases() {
    let fx = TempCatalogFixture::new("prefix-alias");
    let etc_sibling = fx.root.join("etc2");
    let sysctl = fx.etc_dir.join("sysctl.d");
    let udev = fx.etc_dir.join("udev/rules.d");
    let systemd_sys = fx.etc_dir.join("systemd/system");

    fx.write_file(&etc_sibling.join("escape.conf"), "k = 1\n");
    fx.write_file(&fx.etc_dir.join("shadow"), "secret\n");
    fx.write_file(&systemd_sys.join("foo.conf"), "unit\n");
    let static_sysctl = sysctl.join("99-niridesk-studio.conf");
    let real_sysctl = sysctl.join("10-real.conf");
    fx.write_file(&static_sysctl, "vm.swappiness=10\n");
    fx.write_file(&real_sysctl, "vm.vfs_cache_pressure=50\n");
    fs::create_dir_all(&udev).unwrap();

    // Component-wise `starts_with` must reject `/.../etc2/escape.conf` even though it shares prefix `/.../etc`.
    symlink(etc_sibling.join("escape.conf"), sysctl.join("10-prefix-escape.conf")).unwrap();
    symlink(&static_sysctl, sysctl.join("20-static-alias.conf")).unwrap();
    symlink(fx.etc_dir.join("shadow"), sysctl.join("30-sensitive.conf")).unwrap();
    symlink(systemd_sys.join("foo.conf"), sysctl.join("40-systemd.conf")).unwrap();
    // Cross-subdir symlink pointing to an already-discovered canonical file must be deduplicated.
    symlink(&real_sysctl, udev.join("50-cross-alias.rules")).unwrap();
    // Drop-in dir symlinked to `systemd/system` must be skipped entirely.
    symlink(&systemd_sys, fx.etc_dir.join("modprobe.d")).unwrap();

    let cat = fx.manager().catalog();
    let dynamic_ids: Vec<&str> = cat
        .iter()
        .filter(|e| {
            e.id.starts_with("etc.sysctl.")
                || e.id.starts_with("etc.udev.")
                || e.id.starts_with("etc.modprobe.")
        })
        .map(|e| e.id.as_str())
        .collect();

    assert_eq!(dynamic_ids, vec!["etc.sysctl.10-real.conf"]);
}

#[test]
fn catalog_caps_independently_per_directory_and_bounds_oversized_scan() {
    let fx = TempCatalogFixture::new("multi-cap");
    let sysctl = fx.etc_dir.join("sysctl.d");
    let udev = fx.etc_dir.join("udev/rules.d");
    fs::create_dir_all(&sysctl).unwrap();
    fs::create_dir_all(&udev).unwrap();

    // Write in reverse lexicographic order above `MAX_DYNAMIC_ETC_SCAN_ITEMS` for sysctl.d.
    for idx in (0..(MAX_DYNAMIC_ETC_SCAN_ITEMS + 10)).rev() {
        fs::write(sysctl.join(format!("{idx:04}-rule.conf")), "k = 1\n").unwrap();
    }
    for idx in (0..(MAX_DYNAMIC_ETC_ENTRIES_PER_DIR + 4)).rev() {
        fs::write(udev.join(format!("{idx:03}-dev.rules")), "k = 1\n").unwrap();
    }

    let cat = fx.manager().catalog();
    let sysctl_ids: Vec<&str> = cat
        .iter()
        .filter(|e| e.id.starts_with("etc.sysctl."))
        .map(|e| e.id.as_str())
        .collect();
    let udev_ids: Vec<&str> = cat
        .iter()
        .filter(|e| e.id.starts_with("etc.udev."))
        .map(|e| e.id.as_str())
        .collect();

    assert_eq!(sysctl_ids.len(), MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert!(sysctl_ids.windows(2).all(|w| w[0] < w[1]));

    assert_eq!(udev_ids.len(), MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert_eq!(udev_ids.first().copied(), Some("etc.udev.000-dev.rules"));
    assert_eq!(udev_ids.last().copied(), Some("etc.udev.127-dev.rules"));
}

#[test]
fn catalog_deduplicates_intra_dir_aliases_deterministically_before_cap() {
    let fx = TempCatalogFixture::new("intra-alias");
    let sysctl = fx.etc_dir.join("sysctl.d");
    fs::create_dir_all(&sysctl).unwrap();

    // Real target sorts last; two aliases sort first and must collapse to `000-alias-a.conf`
    // without consuming an extra slot out of `MAX_DYNAMIC_ETC_ENTRIES_PER_DIR`.
    let real_target = sysctl.join("199-real.conf");
    fs::write(&real_target, "vm.swappiness = 10\n").unwrap();
    for idx in (2..=MAX_DYNAMIC_ETC_ENTRIES_PER_DIR).rev() {
        fs::write(sysctl.join(format!("{idx:03}-rule.conf")), "k = 1\n").unwrap();
    }
    symlink(&real_target, sysctl.join("001-alias-b.conf")).unwrap();
    symlink(&real_target, sysctl.join("000-alias-a.conf")).unwrap();
    fs::write(sysctl.join("198-overflow.conf"), "k = 1\n").unwrap();

    let sysctl_ids: Vec<String> = fx
        .manager()
        .catalog()
        .into_iter()
        .filter(|e| e.id.starts_with("etc.sysctl."))
        .map(|e| e.id)
        .collect();

    assert_eq!(sysctl_ids.len(), MAX_DYNAMIC_ETC_ENTRIES_PER_DIR);
    assert!(sysctl_ids.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(
        sysctl_ids.first().map(String::as_str),
        Some("etc.sysctl.000-alias-a.conf")
    );
    assert_eq!(
        sysctl_ids.last().map(String::as_str),
        Some("etc.sysctl.128-rule.conf")
    );
    assert!(!sysctl_ids.iter().any(|id| id == "etc.sysctl.001-alias-b.conf"));
    assert!(!sysctl_ids.iter().any(|id| id == "etc.sysctl.199-real.conf"));
    assert!(!sysctl_ids.iter().any(|id| id == "etc.sysctl.198-overflow.conf"));
}

#[test]
fn bounded_dropin_top_k_handles_eviction_reentry_and_limit_zero() {
    let mut zero = BoundedDropinTopK::new(0);
    assert!(!zero.can_accept("00.conf"));
    zero.insert("00.conf".into(), PathBuf::from("00.conf"), PathBuf::from("c0"));
    assert_eq!(zero.into_sorted().count(), 0);

    let mut top = BoundedDropinTopK::new(2);
    // Initial insert and eviction of canon `x` by `b`.
    top.insert("c.conf".into(), PathBuf::from("p-c"), PathBuf::from("canon-x"));
    top.insert("a.conf".into(), PathBuf::from("p-a"), PathBuf::from("canon-y"));
    top.insert("b.conf".into(), PathBuf::from("p-b"), PathBuf::from("canon-z"));
    // Larger alias for already-tracked canon `y` and duplicate fname must be ignored.
    top.insert("d.conf".into(), PathBuf::from("p-d"), PathBuf::from("canon-y"));
    top.insert("a.conf".into(), PathBuf::from("p-a2"), PathBuf::from("canon-w"));
    // Smaller alias for previously evicted canon `x` re-enters and evicts `b`.
    top.insert("0.conf".into(), PathBuf::from("p-0"), PathBuf::from("canon-x"));
    // Smaller alias for already-tracked canon `y` replaces `a` in place.
    top.insert("1.conf".into(), PathBuf::from("p-1"), PathBuf::from("canon-y"));
    // Rejected candidate after full replacement.
    assert!(!top.can_accept("2.conf"));
    top.insert("2.conf".into(), PathBuf::from("p-2"), PathBuf::from("canon-z"));

    // ASCII order: "0.conf" < "1.conf" < "a.conf" < "b.conf" < "c.conf".
    let got: Vec<(String, PathBuf, PathBuf)> = top.into_sorted().collect();
    assert_eq!(
        got,
        vec![
            ("0.conf".into(), PathBuf::from("p-0"), PathBuf::from("canon-x")),
            ("1.conf".into(), PathBuf::from("p-1"), PathBuf::from("canon-y")),
        ]
    );
}
