//! Focused unit tests for `apps_and_store::desktop_scanner` covering INI filtering,
//! `TryExec` resolution, localization/keywords, `Exec=` tokenization, bounded file reads,
//! symlink-loop protection, depth capping, XDG shadowing, and semantic deduplication.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::walker_and_dedup::read_bounded_desktop_file;
use super::{
    DesktopAppEntry, MAX_DESKTOP_FILE_BYTES, MAX_DESKTOP_FILES_PER_ROOT, MAX_DESKTOP_SCAN_DEPTH,
    MAX_VISITED_DIRS, parse_desktop_entry_str, parse_desktop_entry_with_path, parse_xdg_exec_argv,
    scan_desktop_apps_in,
};

type ExecCase = (&'static str, &'static [&'static str]);

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "niridesk_desk_scan_{label}_{}_{stamp}_{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dir");
    }
    fs::write(path, content).expect("write file");
}

fn write_exec_stub(path: &Path) {
    write_file(path, "#!/bin/sh\n");
    let mut perms = fs::metadata(path).expect("stat stub").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).expect("chmod stub");
}

fn parse_virtual(id: &str, content: &str) -> Option<DesktopAppEntry> {
    parse_desktop_entry_with_path(id, Path::new("/apps/virtual.desktop"), content, None)
}

#[test]
fn desktop_parser_sanitizes_bidi_display_fields_and_ignores_relative_working_dir() {
    let content = "\
[Desktop Entry]
Type=Application
Name=My\u{202E}App\u{0007}
Name[zh_CN]=\u{2066}测试应用\u{2069}
Comment=Clean\u{200F}Desc
Icon=my\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}-icon\u{0007}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}
StartupWMClass=My\u{202E}\u{2066}Class\u{0000}\u{001B}\u{FEFF}
Keywords=alpha\u{202E};beta\u{0007};
Categories=Utility\u{202A};
Path=relative/subdir
Exec=myapp --flag
";
    let entry = parse_desktop_entry_str(
        "myapp.desktop",
        Path::new("/usr/share/applications/myapp.desktop"),
        content,
    )
    .expect("valid entry");
    assert_eq!(entry.name_en, "MyApp");
    assert_eq!(entry.name_zh.as_deref(), Some("测试应用"));
    assert_eq!(entry.comment_en.as_deref(), Some("CleanDesc"));
    assert_eq!(entry.icon.as_deref(), Some("my-icon"));
    assert_eq!(entry.startup_wm_class.as_deref(), Some("MyClass"));
    assert_eq!(entry.categories, vec!["Utility".to_string()]);
    assert_eq!(entry.keywords, vec!["alpha".to_string(), "beta".to_string()]);
    assert_eq!(entry.working_dir, None);

    // Icon / StartupWMClass consisting solely of control/Bidi chars collapse to None.
    let bidi_meta = "\
[Desktop Entry]
Type=Application
Name=Clean
Icon=\u{202E}\u{200B}\u{FEFF}\u{0007}
StartupWMClass=\u{061C}\u{2066}\u{2069}\u{001B}
Exec=myapp
";
    let parsed_meta =
        parse_desktop_entry_str("meta.desktop", Path::new("/tmp/meta.desktop"), bidi_meta)
            .expect("valid entry");
    assert_eq!(parsed_meta.icon, None);
    assert_eq!(parsed_meta.startup_wm_class, None);

    // Name consisting solely of control/Bidi chars is rejected.
    let bidi_name = "[Desktop Entry]\nType=Application\nName=\u{202E}\u{0007}\nExec=myapp\n";
    assert!(parse_desktop_entry_str("bad.desktop", Path::new("/tmp/bad.desktop"), bidi_name).is_none());
}

#[test]
fn bounded_reader_skips_directories_and_exec_rejects_nul_bytes() {
    const {
        assert!(MAX_DESKTOP_SCAN_DEPTH == 4);
        assert!(MAX_DESKTOP_FILE_BYTES == 256 * 1024);
        assert!(MAX_DESKTOP_FILES_PER_ROOT == 4096);
        assert!(MAX_VISITED_DIRS == 512);
    }
    assert!(parse_xdg_exec_argv("myapp --arg\0evil").is_empty());
    assert_eq!(
        parse_xdg_exec_argv("myapp \"a b\" %% %U"),
        vec!["myapp".to_string(), "a b".to_string(), "%".to_string()]
    );

    let tmp = TempDir::new("bounded_basic");
    assert!(read_bounded_desktop_file(tmp.path()).is_none());

    let big = tmp.path().join("huge.desktop");
    fs::write(&big, vec![b'a'; MAX_DESKTOP_FILE_BYTES + 16]).expect("write oversized file");
    assert!(read_bounded_desktop_file(&big).is_none());
}

#[test]
fn exec_argv_handles_non_ascii_whitespace_and_multibyte_percent_tokens() {
    assert_eq!(
        parse_xdg_exec_argv("myapp\u{3000}--flag\u{00A0}val"),
        vec!["myapp".to_string(), "--flag".to_string(), "val".to_string()]
    );
    assert_eq!(
        parse_xdg_exec_argv("myapp %🦀"),
        vec!["myapp".to_string(), "%🦀".to_string()]
    );
    assert_eq!(
        parse_xdg_exec_argv("myapp \"a\u{3000}b\""),
        vec!["myapp".to_string(), "a\u{3000}b".to_string()]
    );
}

#[test]
fn exec_argv_quotes_escapes_and_field_code_edge_cases() {
    let cases: [ExecCase; 16] = [
        ("", &[]),
        ("   \t\n  ", &[]),
        ("myapp \"a\0b\"", &[]),
        ("myapp \"hello \\\"world\\\"\" a\\ b", &["myapp", "hello \"world\"", "a b"]),
        ("myapp \"a\\\\b\" \\\\c", &["myapp", "a\\b", "\\c"]),
        ("myapp \"unclosed arg", &["myapp", "unclosed arg"]),
        ("myapp trailing\\", &["myapp", "trailing"]),
        ("myapp \"\" ok", &["myapp", "ok"]),
        ("myapp %f %F %u %U %i %c %k", &["myapp"]),
        ("myapp %% %%%% %", &["myapp", "%", "%%", "%"]),
        ("myapp --url=%u foo%fbar %a%b", &["myapp", "--url=", "foobar"]),
        ("myapp %a", &["myapp"]),
        ("myapp %Z", &["myapp"]),
        // Standalone non-alpha `%<ch>` tokens pass through like `replace_exec_field_codes`.
        ("myapp %1 %$ a%1", &["myapp", "%1", "%$", "a%1"]),
        ("env FOO=bar myapp --x=1", &["env", "FOO=bar", "myapp", "--x=1"]),
        ("   \"/opt/my app/bin\"   \"--flag=val\"  ", &["/opt/my app/bin", "--flag=val"]),
    ];
    for (input, expected) in cases {
        let got = parse_xdg_exec_argv(input);
        let want: Vec<String> = expected.iter().map(|s| (*s).to_string()).collect();
        assert_eq!(got, want, "input={input:?}");
    }
}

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
fn ini_parser_try_exec_validates_absolute_and_path_entries_without_env_mutation() {
    let tmp = TempDir::new("try_exec");
    let bin_dir = tmp.path().join("bin");
    let ok_bin = bin_dir.join("mytool");
    write_exec_stub(&ok_bin);

    let non_exec = bin_dir.join("noexec");
    write_file(&non_exec, "not executable");

    let sub_dir = bin_dir.join("adir");
    fs::create_dir_all(&sub_dir).expect("create subdir");

    let desktop_with = |try_exec: &str| {
        format!("[Desktop Entry]\nType=Application\nName=Tool\nExec=mytool\nTryExec={try_exec}\n")
    };

    let path_str = bin_dir.to_string_lossy();
    let abs_ok = desktop_with(&ok_bin.to_string_lossy());
    assert!(parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &abs_ok, None).is_some());

    let abs_noexec = desktop_with(&non_exec.to_string_lossy());
    assert!(parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &abs_noexec, None).is_none());

    let abs_dir = desktop_with(&sub_dir.to_string_lossy());
    assert!(parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &abs_dir, None).is_none());

    let abs_missing = desktop_with(&tmp.path().join("missing").to_string_lossy());
    assert!(parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &abs_missing, None).is_none());

    let rel_ok = desktop_with("mytool");
    assert!(
        parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &rel_ok, Some(&path_str))
            .is_some()
    );
    assert!(
        parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &rel_ok, None)
            .is_none()
    );
    assert!(
        parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &rel_ok, Some("relative/bin"))
            .is_none()
    );
    assert!(
        parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &desktop_with("noexec"), Some(&path_str))
            .is_none()
    );
    assert!(
        parse_desktop_entry_with_path("t.desktop", Path::new("/apps/t.desktop"), &desktop_with("   "), None)
            .is_some()
    );
    for invalid_rel in [".", "..", "sub/mytool"] {
        assert!(
            parse_desktop_entry_with_path(
                "t.desktop",
                Path::new("/apps/t.desktop"),
                &desktop_with(invalid_rel),
                Some(&path_str)
            )
            .is_none(),
            "invalid TryExec={invalid_rel:?}"
        );
    }
}

#[test]
fn ini_parser_localization_priority_keywords_dgpu_and_working_dir_validation() {
    let sg_fallback = "\
[Desktop Entry]
Type=Application
Name=App
Name[zh_SG]=新加应用
Name[zh]=泛中文应用
Comment[zh]=泛中文说明
GenericName=Browser
GenericName[zh_CN]=浏览器
Keywords=web,net;fast;web
Keywords[zh_CN]=网页;Browser
Keywords[zh]=浏览器, fast
Path=/opt/myapp
Terminal=true
X-KDE-RunOnDiscreteGpu=true
StartupWMClass=MyAppClass
Icon=myapp-icon
Exec=myapp
";
    let e = parse_virtual("app.desktop", sg_fallback).expect("valid entry");
    assert_eq!(e.name_zh.as_deref(), Some("新加应用"));
    assert_eq!(e.comment_zh.as_deref(), Some("泛中文说明"));
    assert_eq!(e.generic_name.as_deref(), Some("浏览器"));
    assert_eq!(e.working_dir, Some(PathBuf::from("/opt/myapp")));
    assert!(e.terminal);
    assert!(e.prefers_dgpu);
    assert_eq!(e.startup_wm_class.as_deref(), Some("MyAppClass"));
    assert_eq!(e.icon.as_deref(), Some("myapp-icon"));
    assert_eq!(
        e.keywords,
        vec!["web", "net", "fast", "网页", "Browser", "浏览器"]
    );

    let cn_wins = "\
[Desktop Entry]
Type=Application
Name=App
Name[zh_CN]=国标名称
Name[zh_SG]=新加名称
Name[zh]=泛名称
PrefersNonDefaultGPU=true
Exec=myapp
";
    let e2 = parse_virtual("app2.desktop", cn_wins).expect("valid entry");
    assert_eq!(e2.name_zh.as_deref(), Some("国标名称"));
    assert!(e2.prefers_dgpu);

    for bad_dir in ["", "rel/dir", "/opt/a\x07b", "/opt/a\u{202E}b", "/opt/a\u{200B}b"] {
        let s = format!("[Desktop Entry]\nType=Application\nName=A\nExec=a\nPath={bad_dir}\n");
        let parsed = parse_virtual("d.desktop", &s).expect("valid entry");
        assert_eq!(parsed.working_dir, None, "bad working_dir={bad_dir:?}");
    }
}

#[test]
fn bounded_reader_exact_limit_non_utf8_symlinks_and_missing_paths() {
    let tmp = TempDir::new("bounded_edges");
    assert!(read_bounded_desktop_file(&tmp.path().join("nope.desktop")).is_none());

    let exact = tmp.path().join("exact.desktop");
    fs::write(&exact, vec![b'x'; MAX_DESKTOP_FILE_BYTES]).expect("write exact limit");
    assert_eq!(
        read_bounded_desktop_file(&exact).map(|s| s.len()),
        Some(MAX_DESKTOP_FILE_BYTES)
    );

    let over = tmp.path().join("over.desktop");
    fs::write(&over, vec![b'x'; MAX_DESKTOP_FILE_BYTES + 1]).expect("write limit+1");
    assert!(read_bounded_desktop_file(&over).is_none());

    let non_utf8 = tmp.path().join("badutf8.desktop");
    fs::write(&non_utf8, [0xFF, 0xFE, 0xFD]).expect("write invalid utf8");
    assert!(read_bounded_desktop_file(&non_utf8).is_none());

    let target = tmp.path().join("real.desktop");
    write_file(&target, "[Desktop Entry]\nType=Application\nName=Sym\nExec=sym\n");
    let link = tmp.path().join("link.desktop");
    symlink(&target, &link).expect("create file symlink");
    assert!(read_bounded_desktop_file(&link).is_some());

    let dangling = tmp.path().join("dangling.desktop");
    symlink(tmp.path().join("gone.desktop"), &dangling).expect("create dangling symlink");
    assert!(read_bounded_desktop_file(&dangling).is_none());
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
