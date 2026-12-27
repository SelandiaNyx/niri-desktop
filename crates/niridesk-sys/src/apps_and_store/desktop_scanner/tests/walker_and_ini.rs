//! Unit tests for `desktop_scanner` directory walking, XDG shadowing, symlink-loop isolation,
//! depth capping, semantic/localized deduplication, and INI section/visibility parsing.
//!
//! - **What this file owns**: Tests for `scan_desktop_apps_in`, INI visibility/section rules,
//!   and localized name/comment fallbacks.
//! - **Explicitly does NOT own**: `Exec=` tokenization, Bidi/control sanitization, `TryExec`,
//!   or bounded file reader limits (`exec_and_security.rs`).

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::{TempDir, parse_virtual, write_exec_stub, write_file};
use super::super::{DesktopAppEntry, scan_desktop_apps_in};

#[test]
fn localized_name_and_comment_fallbacks() {
    let entry = DesktopAppEntry {
        desktop_id: "sample.desktop".into(),
        desktop_path: PathBuf::from("/apps/sample.desktop"),
        name_en: "Sample".into(),
        name_zh: Some("示例".into()),
        generic_name: Some("Utility".into()),
        comment_en: Some("English desc".into()),
        comment_zh: Some("中文描述".into()),
        icon: None,
        exec_raw: "sample".into(),
        exec_argv: vec!["sample".into()],
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    };
    assert_eq!(entry.localized_name("zh_CN"), "示例");
    assert_eq!(entry.localized_name("zh"), "示例");
    assert_eq!(entry.localized_name("zh_TW"), "示例");
    assert_eq!(entry.localized_name("en_US"), "Sample");
    assert_eq!(entry.localized_name(""), "Sample");
    assert_eq!(entry.localized_comment("zh_CN"), Some("中文描述"));
    assert_eq!(entry.localized_comment("en_US"), Some("English desc"));

    let fallback = DesktopAppEntry {
        name_zh: Some(String::new()),
        comment_zh: Some(String::new()),
        comment_en: None,
        ..entry
    };
    assert_eq!(fallback.localized_name("zh_CN"), "Sample");
    assert_eq!(fallback.localized_comment("zh_CN"), Some("Utility"));
    assert_eq!(fallback.localized_comment("en_US"), Some("Utility"));

    let bare = DesktopAppEntry {
        generic_name: None,
        ..fallback
    };
    assert_eq!(bare.localized_comment("en_US"), None);
    assert_eq!(bare.localized_comment("zh_CN"), None);
}

#[test]
fn ini_parser_section_boundaries_and_visibility_filters() {
    let with_action_and_preamble = "\
# Preamble comment
Name=IgnoredPreamble
Exec=ignored

[Other Section]
Type=Application
Name=WrongSection
Exec=wrong

[Desktop Entry]
# Inline comment
Type=Application
Name=First
Name=Winner
NoEqualsLine
Exec=env FOO=bar myapp --opt=1
Icon=main-icon

[Desktop Action New]
Name=ActionOverride
Exec=action-bin
Icon=action-icon
";
    let entry = parse_virtual("main.desktop", with_action_and_preamble).expect("valid entry");
    assert_eq!(entry.name_en, "Winner");
    assert_eq!(entry.exec_raw, "env FOO=bar myapp --opt=1");
    assert_eq!(entry.exec_argv, vec!["env", "FOO=bar", "myapp", "--opt=1"]);
    assert_eq!(entry.icon.as_deref(), Some("main-icon"));

    for bad_type in ["Link", "Directory", ""] {
        let s = format!("[Desktop Entry]\nType={bad_type}\nName=X\nExec=x\n");
        assert!(parse_virtual("bad.desktop", &s).is_none(), "type={bad_type:?}");
    }
    assert!(parse_virtual("no_type.desktop", "[Desktop Entry]\nName=X\nExec=x\n").is_none());
    assert!(
        parse_virtual(
            "hidden.desktop",
            "[Desktop Entry]\nType=Application\nHidden=true\nName=X\nExec=x\n"
        )
        .is_none()
    );
    assert!(
        parse_virtual(
            "nodisp.desktop",
            "[Desktop Entry]\nType=Application\nNoDisplay=true\nName=X\nExec=x\n"
        )
        .is_none()
    );
    // Non-"true" boolean strings do not hide the entry.
    assert!(
        parse_virtual(
            "shown.desktop",
            "[Desktop Entry]\nType=Application\nHidden=false\nNoDisplay=TRUE\nName=X\nExec=x\n"
        )
        .is_some()
    );

    // OnlyShowIn / NotShowIn matching (case-insensitive Niri / wlroots).
    assert!(
        parse_virtual(
            "only_gnome.desktop",
            "[Desktop Entry]\nType=Application\nOnlyShowIn=GNOME;KDE;\nName=X\nExec=x\n"
        )
        .is_none()
    );
    assert!(
        parse_virtual(
            "only_niri.desktop",
            "[Desktop Entry]\nType=Application\nOnlyShowIn=GNOME; nIrI ;\nName=X\nExec=x\n"
        )
        .is_some()
    );
    assert!(
        parse_virtual(
            "only_wlr.desktop",
            "[Desktop Entry]\nType=Application\nOnlyShowIn=WLROOTS;\nName=X\nExec=x\n"
        )
        .is_some()
    );
    assert!(
        parse_virtual(
            "only_empty.desktop",
            "[Desktop Entry]\nType=Application\nOnlyShowIn=;\nName=X\nExec=x\n"
        )
        .is_some()
    );
    assert!(
        parse_virtual(
            "not_niri.desktop",
            "[Desktop Entry]\nType=Application\nNotShowIn=KDE;niri;\nName=X\nExec=x\n"
        )
        .is_none()
    );
    assert!(
        parse_virtual(
            "not_wlr.desktop",
            "[Desktop Entry]\nType=Application\nNotShowIn=WLROOTS;\nName=X\nExec=x\n"
        )
        .is_none()
    );
    assert!(
        parse_virtual(
            "not_gnome.desktop",
            "[Desktop Entry]\nType=Application\nNotShowIn=GNOME;KDE;\nName=X\nExec=x\n"
        )
        .is_some()
    );

    // Empty Exec or field-code-only Exec rejected.
    assert!(
        parse_virtual(
            "empty_exec.desktop",
            "[Desktop Entry]\nType=Application\nName=X\nExec=%U\n"
        )
        .is_none()
    );
}

#[test]
fn scan_desktop_apps_in_handles_shadowing_symlinks_depth_and_dedup() {
    let tmp = TempDir::new("scan_full");
    let root_user = tmp.path().join("user_apps");
    let root_sys = tmp.path().join("sys_apps");
    let missing = tmp.path().join("does_not_exist");
    fs::create_dir_all(&root_user).expect("mkdir user");
    fs::create_dir_all(&root_sys).expect("mkdir sys");

    // Shared executable + symlink to prove canonicalization folds them into one entry.
    let bin_real = tmp.path().join("bins/alpha-real");
    write_exec_stub(&bin_real);
    let bin_link = tmp.path().join("bins/alpha-link");
    symlink(&bin_real, &bin_link).expect("symlink bin");

    // Root 0 hides `hidden.desktop` from Root 1 (XDG shadowing).
    write_file(
        &root_user.join("hidden.desktop"),
        "[Desktop Entry]\nType=Application\nHidden=true\nName=HiddenApp\nExec=hidden\n",
    );
    write_file(
        &root_sys.join("hidden.desktop"),
        "[Desktop Entry]\nType=Application\nName=HiddenApp\nExec=hidden\n",
    );

    // Subdirectory path becomes `-` in desktop_id; depth 4 included, depth 5 skipped.
    write_file(
        &root_sys.join("sub/nested.desktop"),
        "[Desktop Entry]\nType=Application\nName=Nested\nExec=nested\n",
    );
    write_file(
        &root_sys.join("d1/d2/d3/d4/ok_depth.desktop"),
        "[Desktop Entry]\nType=Application\nName=DepthFour\nExec=d4\n",
    );
    write_file(
        &root_sys.join("d1/d2/d3/d4/d5/too_deep.desktop"),
        "[Desktop Entry]\nType=Application\nName=DepthFive\nExec=d5\n",
    );

    // Non-desktop file, dangling symlink, directory named `*.desktop`, and symlink cycle.
    write_file(&root_sys.join("ignore.txt"), "text");
    write_file(&root_sys.join("ignore.desktop.bak"), "bak");
    fs::create_dir_all(root_sys.join("dir.desktop")).expect("mkdir dir.desktop");
    symlink(tmp.path().join("missing.desktop"), root_sys.join("broken.desktop"))
        .expect("dangling symlink");
    symlink(&root_sys, root_sys.join("loop")).expect("create dir symlink loop");

    // Exact-exec semantic dedup across distinct desktop_ids (user sparse vs sys rich, user wins).
    // Note: `ExactExecDupKey` omits `name_zh` so sparse user overrides still fold onto system entries.
    write_file(
        &root_user.join("alpha-user.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Alpha\nName[zh_CN]=阿尔法\nExec={}\n",
            bin_link.display()
        ),
    );
    write_file(
        &root_sys.join("alpha-sys.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Alpha\nName[zh_CN]=阿尔法\nIcon=alpha\nComment=Rich\nCategories=Utility;\nExec={}\n",
            bin_real.display()
        ),
    );

    // Renamed-shadow dedup: same (name, exec_bin, icon, wm_class) with different flags folds;
    // richer entry wins within same root.
    write_file(
        &root_sys.join("beta-a.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Beta\nIcon=beta\nStartupWMClass=Beta\nExec={} --flag-a\n",
            bin_real.display()
        ),
    );
    write_file(
        &root_sys.join("beta-b.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Beta\nIcon=beta\nStartupWMClass=Beta\nComment=Detailed\nCategories=System;\nExec={} --flag-b\n",
            bin_real.display()
        ),
    );

    // Distinct app sharing exec_bin/name/icon but different StartupWMClass stays separate.
    write_file(
        &root_sys.join("beta-distinct.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Beta\nIcon=beta\nStartupWMClass=BetaOther\nExec={} --flag-c\n",
            bin_real.display()
        ),
    );

    let apps = scan_desktop_apps_in(&[root_user, missing, root_sys]);
    let names: Vec<&str> = apps.iter().map(|a| a.name_en.as_str()).collect();
    assert_eq!(names, vec!["Alpha", "Beta", "Beta", "DepthFour", "Nested"]);

    let alpha = apps.iter().find(|a| a.name_en == "Alpha").expect("alpha");
    assert_eq!(alpha.desktop_id, "alpha-user.desktop");

    let nested = apps.iter().find(|a| a.name_en == "Nested").expect("nested");
    assert_eq!(nested.desktop_id, "sub-nested.desktop");

    let betas: Vec<&str> = apps
        .iter()
        .filter(|a| a.name_en == "Beta")
        .map(|a| a.desktop_id.as_str())
        .collect();
    assert!(betas.contains(&"beta-b.desktop"), "richer beta-b should win: {betas:?}");
    assert!(
        betas.contains(&"beta-distinct.desktop"),
        "distinct StartupWMClass must stay separate: {betas:?}"
    );
}

#[test]
fn scan_desktop_apps_in_scopes_visited_dirs_per_root_and_breaks_intra_root_loops() {
    let tmp = TempDir::new("per_root_visited");
    let root_user = tmp.path().join("user_apps");
    let root_sys = tmp.path().join("sys_apps");
    let shared_dir = tmp.path().join("shared_apps");
    fs::create_dir_all(root_user.join("d1/d2/d3/d4")).expect("mkdir user deep");
    fs::create_dir_all(root_sys.join("inner")).expect("mkdir sys inner");
    fs::create_dir_all(&shared_dir).expect("mkdir shared");

    // Root 0 symlinks directly to Root 1 and hides `shadowed.desktop`.
    symlink(&root_sys, root_user.join("captured")).expect("symlink to sys root");
    write_file(
        &root_user.join("shadowed.desktop"),
        "[Desktop Entry]\nType=Application\nHidden=true\nName=Shadowed\nExec=shadowed\n",
    );
    // Root 0 reaches a shared non-root dir at depth 4 (files at depth 5 exceed cap);
    // Root 1 must still visit it under its own `visited_dirs`.
    symlink(&shared_dir, root_user.join("d1/d2/d3/d4/deep_shared")).expect("symlink deep shared");
    symlink(&shared_dir, root_sys.join("shared")).expect("symlink sys shared");
    write_file(
        &shared_dir.join("shared.desktop"),
        "[Desktop Entry]\nType=Application\nName=SharedApp\nExec=shared-app\n",
    );

    write_file(
        &root_sys.join("plain.desktop"),
        "[Desktop Entry]\nType=Application\nName=Plain\nExec=plain-app\n",
    );
    write_file(
        &root_sys.join("shadowed.desktop"),
        "[Desktop Entry]\nType=Application\nName=Shadowed\nExec=shadowed\n",
    );
    write_file(
        &root_sys.join("inner/inside.desktop"),
        "[Desktop Entry]\nType=Application\nName=Inside\nExec=inside-app\n",
    );
    symlink(root_sys.join("inner"), root_sys.join("inner/cycle")).expect("intra-root loop");

    let apps = scan_desktop_apps_in(&[root_user, root_sys]);
    let ids: Vec<&str> = apps.iter().map(|a| a.desktop_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "inner-inside.desktop",
            "plain.desktop",
            "shared-shared.desktop"
        ]
    );
}

#[test]
fn renamed_shadow_dedup_folds_sparse_name_zh_without_merging_distinct_localized_apps() {
    let tmp = TempDir::new("renamed_zh");
    let root_user = tmp.path().join("user_apps");
    let root_sys = tmp.path().join("sys_apps");
    let wrapper = tmp.path().join("bins/wrapper");
    write_exec_stub(&wrapper);
    let w = wrapper.display();

    // 1. Cross-root sparse user override (no `Name[zh_CN]`, different flags) wins over system.
    write_file(
        &root_user.join("echo-user.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Echo\nIcon=echo\nStartupWMClass=Echo\nExec={w} --user\n"
        ),
    );
    write_file(
        &root_sys.join("echo-sys.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Echo\nName[zh_CN]=回声\nIcon=echo\nStartupWMClass=Echo\nExec={w} --sys\n"
        ),
    );

    // 2. Same-root renamed shadow with equal metadata except `Name[zh_CN]`: richer entry wins.
    write_file(
        &root_sys.join("gamma-a.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Gamma\nIcon=gamma\nStartupWMClass=Gamma\nExec={w} --ga\n"
        ),
    );
    write_file(
        &root_sys.join("gamma-b.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Gamma\nName[zh_CN]=伽马\nIcon=gamma\nStartupWMClass=Gamma\nExec={w} --gb\n"
        ),
    );

    // 3. Distinct localized apps sharing a wrapper `exec_bin` stay separate even with sparse override.
    write_file(
        &root_user.join("wrap-user.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Client\nIcon=client\nStartupWMClass=Client\nExec={w} --cu\n"
        ),
    );
    write_file(
        &root_sys.join("wrap-a.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Client\nName[zh_CN]=客户端甲\nIcon=client\nStartupWMClass=Client\nExec={w} --ca\n"
        ),
    );
    write_file(
        &root_sys.join("wrap-b.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Client\nName[zh_CN]=客户端乙\nIcon=client\nStartupWMClass=Client\nExec={w} --cb\n"
        ),
    );

    // 4. Same-root distinct localized apps sharing a wrapper stay separate (no sparse override).
    write_file(
        &root_sys.join("dual-a.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Dual\nName[zh_CN]=双子甲\nIcon=dual\nStartupWMClass=Dual\nExec={w} --da\n"
        ),
    );
    write_file(
        &root_sys.join("dual-b.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Dual\nName[zh_CN]=双子乙\nIcon=dual\nStartupWMClass=Dual\nExec={w} --db\n"
        ),
    );

    let apps = scan_desktop_apps_in(&[root_user, root_sys]);
    let ids: Vec<&str> = apps.iter().map(|a| a.desktop_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "wrap-user.desktop",
            "wrap-b.desktop",
            "dual-a.desktop",
            "dual-b.desktop",
            "echo-user.desktop",
            "gamma-b.desktop",
        ]
    );
}
