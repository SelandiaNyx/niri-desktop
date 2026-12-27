//! Unit test suite hub for `apps_and_store` (XDG `.desktop` scanning, bilingual fuzzy +
//! frecency ranking, multi-vendor GPU/CPU-pinned detached launching, Omni-Ray math/unit/CSS
//! color evaluation, and read-only `$XDG_STATE_HOME` / SQLite WAL roundtrips).
//!
//! - **What this file owns**: Shared isolated `TempTestDir` RAII fixture and submodule test
//!   declarations (`gpu_routing`, `launch_spec`, `omniray_and_colors`, `scanner_and_state`).
//! - **Explicitly does NOT own**: Production application indexing, evaluation, or launch logic.

mod gpu_routing;
mod launch_spec;
mod omniray_and_colors;
mod scanner_and_state;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) struct TempTestDir(pub(super) PathBuf);

impl TempTestDir {
    pub(super) fn new(prefix: &str) -> Self {
        static TEST_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir = env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(super) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::{PermissionsExt, symlink};

use crate::db::AppFrecency;
use crate::device_tree::AppLaunchProfile;
use crate::hardware::GpuDeviceInfo;

use super::desktop_scanner::{
    DesktopAppEntry, MAX_DESKTOP_FILE_BYTES, parse_desktop_entry_with_path, parse_xdg_exec_argv,
    scan_desktop_apps_in,
};
use super::frecency_rank::rank_desktop_apps;
use super::launch_spec::{
    GpuLaunchMode, build_app_launch_spec_with_gpus, build_app_launch_spec_with_gpus_and_profile,
};
use super::{AppsStoreError, executable_in_path, is_executable_regular_file};

const CANONICAL_17_BIDI: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

fn sample_app(id: &str, name_en: &str, argv: Vec<&str>) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: id.to_string(),
        desktop_path: PathBuf::from(format!("/usr/share/applications/{id}")),
        name_en: name_en.to_string(),
        name_zh: None,
        generic_name: None,
        comment_en: None,
        comment_zh: None,
        icon: None,
        exec_raw: argv.join(" "),
        exec_argv: argv.into_iter().map(str::to_string).collect(),
        working_dir: None,
        terminal: false,
        categories: Vec::new(),
        keywords: Vec::new(),
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

fn write_mode(path: &Path, content: &str, mode: u32) {
    fs::write(path, content).expect("write fixture file");
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set fixture mode");
}

#[test]
fn executable_in_path_rejects_traversal_nul_and_relative_segments() {
    let tmp = TempTestDir::new("niridesk-exec-lookup");
    let dir = tmp.path();
    let bin = dir.join("my-tool");
    write_mode(&bin, "#!/bin/sh\nexit 0\n", 0o755);

    let non_exec = dir.join("plain-file");
    write_mode(&non_exec, "not executable", 0o644);

    let subdir = dir.join("exec-dir");
    fs::create_dir_all(&subdir).expect("create exec dir");
    fs::set_permissions(&subdir, fs::Permissions::from_mode(0o755)).expect("chmod dir");

    assert!(is_executable_regular_file(&bin));
    for mode in [0o100, 0o010, 0o001] {
        let m_bin = dir.join(format!("mode-{mode:o}"));
        write_mode(&m_bin, "", mode);
        assert!(is_executable_regular_file(&m_bin));
    }
    assert!(!is_executable_regular_file(&non_exec));
    assert!(!is_executable_regular_file(&subdir));
    assert!(!is_executable_regular_file(&dir.join("missing")));

    let search = format!(":relative/dir:{}", dir.to_string_lossy());
    assert!(executable_in_path("my-tool", Some(&search)));
    assert!(!executable_in_path("plain-file", Some(&search)));
    assert!(!executable_in_path("exec-dir", Some(&search)));
    assert!(!executable_in_path("my-tool", None));
    assert!(!executable_in_path("my-tool", Some("relative/dir:.")));
    for bad in ["", ".", "..", "sub/my-tool", "/bin/sh", "my-tool\0"] {
        assert!(!executable_in_path(bad, Some(&search)), "should reject {bad:?}");
    }
}

#[test]
fn desktop_entry_parser_section_boundaries_types_and_localized_fallbacks() {
    let tmp = TempTestDir::new("niridesk-desktop-sections");
    let ok_bin = tmp.path().join("probe-bin");
    write_mode(&ok_bin, "#!/bin/sh\nexit 0\n", 0o755);
    let noexec_bin = tmp.path().join("noexec-bin");
    write_mode(&noexec_bin, "data", 0o644);
    let path_env = tmp.path().to_string_lossy().into_owned();
    let dpath = Path::new("/usr/share/applications/edge.desktop");

    // Keys outside `[Desktop Entry]` and inside `[Desktop Action ...]` are ignored.
    let sectioned = format!(
        "\
Name=IgnoredBeforeSection
Exec=ignored-before

# leading comment
[Desktop Entry]
Type = Application
Hidden = false
NoDisplay = false
Name = Edge App
Name[zh_SG] = 边缘应用
GenericName[zh_CN] = 通用工具
GenericName = Tool
Comment = English description
Comment[zh] = 通用中文描述
Keywords = alpha, beta; alpha; 效率
Keywords[zh_CN] = beta;工具
OnlyShowIn = ;
X-KDE-RunOnDiscreteGpu = true
TryExec = {}
Exec = edge-app --go %U

[Desktop Action Extra]
Name = OverwriteAttempt
Exec = evil-overwrite
",
        ok_bin.display()
    );
    let entry = parse_desktop_entry_with_path("edge.desktop", dpath, &sectioned, Some(&path_env))
        .expect("parse valid sectioned entry");
    assert_eq!(entry.name_en, "Edge App");
    assert_eq!(entry.name_zh.as_deref(), Some("边缘应用"));
    assert_eq!(entry.localized_name("zh_CN"), "边缘应用");
    assert_eq!(entry.localized_name("zh"), "边缘应用");
    assert_eq!(entry.localized_name("en_US"), "Edge App");
    assert_eq!(entry.generic_name.as_deref(), Some("通用工具"));
    assert_eq!(entry.localized_comment("zh_CN"), Some("通用中文描述"));
    assert_eq!(entry.localized_comment("en_US"), Some("English description"));
    assert_eq!(entry.exec_argv, vec!["edge-app", "--go"]);
    assert!(entry.prefers_dgpu);
    assert_eq!(entry.keywords, vec!["alpha", "beta", "效率", "工具", "Tool"]);

    // Name[zh] fallback, case-insensitive OnlyShowIn/NotShowIn, and TryExec variants.
    let zh_fallback = "\
[Desktop Entry]
Type=Application
Name=Fallback
Name[zh]=回退名
OnlyShowIn=NIRI;
Exec=fb
";
    let fb = parse_desktop_entry_with_path("fb.desktop", dpath, zh_fallback, Some(&path_env))
        .expect("parse zh fallback");
    assert_eq!(fb.name_zh.as_deref(), Some("回退名"));

    for rejected in [
        "[Desktop Entry]\nType=Link\nName=L\nURL=https://example.com\nExec=x\n",
        "[Desktop Entry]\nType=Directory\nName=D\nExec=x\n",
        "[Desktop Entry]\nName=NoType\nExec=x\n",
        "[Desktop Entry]\nType=Application\nHidden=true\nName=H\nExec=x\n",
        "[Desktop Entry]\nType=Application\nNoDisplay=true\nName=N\nExec=x\n",
        "[Desktop Entry]\nType=Application\nName=   \nExec=x\n",
        "[Desktop Entry]\nType=Application\nName=NoExec\n",
        "[Desktop Entry]\nType=Application\nName=OnlyField\nExec=%U\n",
        "[Desktop Entry]\nType=Application\nName=NulExec\nExec=app\0evil\n",
        "[Desktop Entry]\nType=Application\nName=NotWl\nNotShowIn=WLROOTS;\nExec=x\n",
        "[Desktop Entry]\nType=Application\nName=NoPath\nTryExec=probe-bin\nExec=x\n",
    ] {
        assert!(
            parse_desktop_entry_with_path("rej.desktop", dpath, rejected, None).is_none(),
            "expected rejection for:\n{rejected}"
        );
    }

    let abs_noexec = format!(
        "[Desktop Entry]\nType=Application\nName=X\nTryExec={}\nExec=x\n",
        noexec_bin.display()
    );
    assert!(parse_desktop_entry_with_path("noexec.desktop", dpath, &abs_noexec, None).is_none());
}

#[test]
fn desktop_entry_parser_strips_all_17_bidi_and_controls_and_guards_working_dir() {
    let mut bidi_blob = String::new();
    bidi_blob.extend(CANONICAL_17_BIDI);
    let dpath = Path::new("/usr/share/applications/clean.desktop");
    let content = format!(
        "\
[Desktop Entry]
Type=Application
Name=A{bidi_blob}\x07\x1b\x7f\u{0085}B
Name[zh_CN]={bidi_blob}中\x07文
GenericName=Gen{bidi_blob}eric
Comment=Co{bidi_blob}\x07mm
Comment[zh_CN]=注{bidi_blob}释
Categories=Util{bidi_blob};Net\x07;
Keywords=one{bidi_blob};{bidi_blob}\x07;two\x1b;
Path=/usr/local/bin
Exec=clean-app
"
    );
    let entry = parse_desktop_entry_with_path("clean.desktop", dpath, &content, None)
        .expect("parse sanitized entry");
    assert_eq!(entry.name_en, "A B");
    assert_eq!(entry.name_zh.as_deref(), Some("中文"));
    assert_eq!(entry.generic_name.as_deref(), Some("Generic"));
    assert_eq!(entry.comment_en.as_deref(), Some("Comm"));
    assert_eq!(entry.comment_zh.as_deref(), Some("注释"));
    assert_eq!(entry.categories, vec!["Util", "Net"]);
    assert_eq!(entry.keywords, vec!["one", "two", "Generic"]);
    assert_eq!(entry.working_dir, Some(PathBuf::from("/usr/local/bin")));

    for bad_path in [
        "",
        "   ",
        "relative/dir",
        "/tmp/bad\0dir",
        "/tmp/bad\x07dir",
        "/tmp/bad\x1bdir",
        "/tmp/bad\u{202E}dir",
        "/tmp/bad\u{FEFF}dir",
    ] {
        let cfg = format!(
            "[Desktop Entry]\nType=Application\nName=Ok\nPath={bad_path}\nExec=ok\n"
        );
        let parsed = parse_desktop_entry_with_path("p.desktop", dpath, &cfg, None)
            .expect("entry itself remains valid");
        assert_eq!(parsed.working_dir, None, "bad Path= should drop: {bad_path:?}");
    }
}

#[test]
fn parse_xdg_exec_argv_quote_escape_and_field_code_boundaries() {
    assert!(parse_xdg_exec_argv("").is_empty());
    assert!(parse_xdg_exec_argv("   \t  ").is_empty());
    assert!(parse_xdg_exec_argv("\"\"").is_empty());
    assert!(parse_xdg_exec_argv("\0app").is_empty());
    assert!(parse_xdg_exec_argv("app \"a\0b\"").is_empty());
    assert!(parse_xdg_exec_argv("app \\\0").is_empty());

    assert_eq!(
        parse_xdg_exec_argv(r#"app "he\"llo" "a\\b" two\ words \"lit\" trailing\"#),
        vec!["app", r#"he"llo"#, r"a\b", "two words", r#""lit""#, "trailing"]
    );
    assert_eq!(parse_xdg_exec_argv(r#"app "unclosed\"#), vec!["app", "unclosed"]);
    assert_eq!(parse_xdg_exec_argv(r#"app "unclosed arg"#), vec!["app", "unclosed arg"]);

    // Standalone 2-char `%<alpha>` is dropped; non-alpha `%1`, inline `%%` -> `%`, and `%<alpha>` stripped.
    assert_eq!(
        parse_xdg_exec_argv("app %f %F %u %U %i %c %k %d %1 %% %%U --url=%u 100%% a%1 x% foo%bar"),
        vec!["app", "%1", "%", "%U", "--url=", "100%", "a%1", "x%", "fooar"]
    );
}

#[test]
fn desktop_scanner_empty_nonexistent_subdir_id_invalid_utf8_and_size_boundary() {
    assert!(scan_desktop_apps_in(&[]).is_empty());
    let missing = TempTestDir::new("niridesk-missing-scan").path().join("nope");
    assert!(scan_desktop_apps_in(&[missing]).is_empty());

    let tmp = TempTestDir::new("niridesk-scan-bounds");
    let root = tmp.path().join("apps");
    let ext = tmp.path().join("external");
    let deep = root.join("sub/deep");
    fs::create_dir_all(&deep).expect("create deep dir");
    fs::create_dir_all(&ext).expect("create external dir");

    fs::write(
        deep.join("nested.desktop"),
        "[Desktop Entry]\nType=Application\nName=Nested\nExec=/bin/sh\n",
    )
    .expect("write nested desktop");
    fs::write(root.join("notes.txt"), "not a desktop entry").expect("write txt");
    fs::write(root.join("old.desktop.bak"), "backup").expect("write bak");
    fs::write(root.join("badutf8.desktop"), [0xFF, 0xFE, 0xFD]).expect("write invalid utf8");

    let target = ext.join("linked.desktop");
    fs::write(
        &target,
        "[Desktop Entry]\nType=Application\nName=Linked\nExec=/bin/sh\n",
    )
    .expect("write target");
    symlink(&target, root.join("linked.desktop")).expect("create file symlink");

    // Exact MAX_DESKTOP_FILE_BYTES is accepted; +1 byte is rejected.
    let prefix = "[Desktop Entry]\nType=Application\nName=ExactMax\nExec=/bin/sh\n#";
    let mut exact = prefix.as_bytes().to_vec();
    exact.resize(MAX_DESKTOP_FILE_BYTES, b'x');
    fs::write(root.join("exact.desktop"), &exact).expect("write exact max");
    exact.push(b'x');
    fs::write(root.join("over.desktop"), &exact).expect("write over max");

    let apps = scan_desktop_apps_in(&[root]);
    let ids: Vec<&str> = apps.iter().map(|a| a.desktop_id.as_str()).collect();
    assert_eq!(ids, vec!["exact.desktop", "linked.desktop", "sub-deep-nested.desktop"]);
}

#[test]
fn desktop_scanner_dedup_canonicalizes_symlink_exec_and_preserves_terminal_or_cwd_diffs() {
    let tmp = TempTestDir::new("niridesk-scan-dedup-edges");
    let user_root = tmp.path().join("user");
    let sys_root = tmp.path().join("sys");
    let bin_dir = tmp.path().join("bin");
    for d in [&user_root, &sys_root, &bin_dir] {
        fs::create_dir_all(d).expect("create dir");
    }

    let real_bin = bin_dir.join("sample-bin");
    write_mode(&real_bin, "#!/bin/sh\nexit 0\n", 0o755);
    let sym_bin = bin_dir.join("sample-link");
    symlink(&real_bin, &sym_bin).expect("symlink binary");

    // Same app across symlinked binary path: user root wins even when system entry is richer.
    fs::write(
        user_root.join("u-minimal.desktop"),
        format!("[Desktop Entry]\nType=Application\nName=DupApp\nExec={}\n", sym_bin.display()),
    )
    .expect("write user dup");
    fs::write(
        sys_root.join("s-rich.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=DupApp\nComment=Rich\nIcon=dup\nCategories=Utility;\nStartupWMClass=Dup\nExec={}\n",
            real_bin.display()
        ),
    )
    .expect("write sys dup");

    // Same root richness tie-break.
    fs::write(
        sys_root.join("tie-bare.desktop"),
        "[Desktop Entry]\nType=Application\nName=TieApp\nExec=/usr/bin/tie\n",
    )
    .expect("write bare");
    fs::write(
        sys_root.join("tie-rich.desktop"),
        "[Desktop Entry]\nType=Application\nName=TieApp\nIcon=tie\nComment=Rich\nCategories=Game;\nExec=/usr/bin/tie\n",
    )
    .expect("write rich");

    // Distinct `Terminal=` or `Path=` remain separate entries.
    fs::write(
        sys_root.join("term-false.desktop"),
        "[Desktop Entry]\nType=Application\nName=ModeApp\nTerminal=false\nExec=/usr/bin/mode\n",
    )
    .expect("write term false");
    fs::write(
        sys_root.join("term-true.desktop"),
        "[Desktop Entry]\nType=Application\nName=ModeApp\nTerminal=true\nExec=/usr/bin/mode\n",
    )
    .expect("write term true");
    fs::write(
        sys_root.join("cwd-a.desktop"),
        "[Desktop Entry]\nType=Application\nName=CwdApp\nPath=/tmp\nExec=/usr/bin/cwd\n",
    )
    .expect("write cwd a");
    fs::write(
        sys_root.join("cwd-b.desktop"),
        "[Desktop Entry]\nType=Application\nName=CwdApp\nPath=/var\nExec=/usr/bin/cwd\n",
    )
    .expect("write cwd b");

    let apps = scan_desktop_apps_in(&[user_root, sys_root]);
    let names: Vec<&str> = apps.iter().map(|a| a.name_en.as_str()).collect();
    assert_eq!(names, vec!["CwdApp", "CwdApp", "DupApp", "ModeApp", "ModeApp", "TieApp"]);

    let dup = apps.iter().find(|a| a.name_en == "DupApp").expect("DupApp");
    assert_eq!(dup.desktop_id, "u-minimal.desktop");
    let tie = apps.iter().find(|a| a.name_en == "TieApp").expect("TieApp");
    assert_eq!(tie.desktop_id, "tie-rich.desktop");
}

#[test]
fn frecency_rank_scoring_tiers_decay_buckets_and_limit_boundaries() {
    const HOUR_MS: i64 = 3_600_000;
    let now = 1_000 * HOUR_MS;
    let f = |count: u64, age_ms: i64| AppFrecency {
        launch_count: count,
        last_launched_ms: now - age_ms,
    };
    let ln_base = (10_f64).ln_1p() * 25.0;
    assert_eq!(f(0, 0).score(now), 0.0);
    assert!((f(10, 0).score(now) - ln_base * 4.0).abs() < 1e-9);
    assert!((f(10, 4 * HOUR_MS).score(now) - ln_base * 4.0).abs() < 1e-9);
    assert!((f(10, 4 * HOUR_MS + 1).score(now) - ln_base * 2.5).abs() < 1e-9);
    assert!((f(10, 24 * HOUR_MS).score(now) - ln_base * 2.5).abs() < 1e-9);
    assert!((f(10, 24 * HOUR_MS + 1).score(now) - ln_base * 1.5).abs() < 1e-9);
    assert!((f(10, 168 * HOUR_MS).score(now) - ln_base * 1.5).abs() < 1e-9);
    assert!((f(10, 168 * HOUR_MS + 1).score(now) - ln_base * 0.8).abs() < 1e-9);
    // Future timestamps clamp to highest recency bucket; extreme bounds never panic.
    assert!((f(10, -HOUR_MS).score(now) - ln_base * 4.0).abs() < 1e-9);
    assert!(AppFrecency { launch_count: 5, last_launched_ms: i64::MIN }.score(i64::MAX).is_finite());

    let mut exact_zh = sample_app("zh.desktop", "Zeta", vec!["/usr/bin/zeta"]);
    exact_zh.name_zh = Some("term".into());
    let exact_en = sample_app("en.desktop", "Term", vec!["/usr/bin/other"]);
    let prefix_en = sample_app("pre.desktop", "Terminal", vec!["/usr/bin/other"]);
    let word_sub = sample_app("wb.desktop", "My Term", vec!["/usr/bin/other"]);
    let mid_sub = sample_app("mid.desktop", "XtermApp", vec!["/usr/bin/other"]);
    let subseq = sample_app("seq.desktop", "T_e_r_m", vec!["/usr/bin/other"]);
    let bin_only = sample_app("bin.desktop", "Sheller", vec!["/usr/local/bin/term"]);
    let apps = vec![subseq, mid_sub, word_sub, prefix_en, exact_en, exact_zh, bin_only];

    let empty_frec = HashMap::new();
    assert!(rank_desktop_apps(&[], "term", &empty_frec, now, 10).is_empty());
    assert!(rank_desktop_apps(&apps, "term", &empty_frec, now, 0).is_empty());
    assert_eq!(rank_desktop_apps(&apps, "  TERM  ", &empty_frec, now, 1).len(), 1);

    let ranked = rank_desktop_apps(&apps, "  TERM  ", &empty_frec, now, 10);
    let order: Vec<&str> = ranked.iter().map(|s| s.app.desktop_id.as_str()).collect();
    assert_eq!(
        order,
        vec![
            "zh.desktop",
            "en.desktop",
            "bin.desktop",
            "pre.desktop",
            "wb.desktop",
            "mid.desktop",
            "seq.desktop",
        ]
    );

    // Non-matching query returns empty even with huge frecency boost.
    let mut huge_frec = HashMap::new();
    huge_frec.insert("en.desktop".to_string(), f(1_000_000, 0));
    assert!(rank_desktop_apps(&apps, "zzzz-no-match", &huge_frec, now, 10).is_empty());

    // Blank query lists all apps sorted by `10.0 + frec_boost`, then `name_en` ascending.
    let blank = rank_desktop_apps(&apps, "   ", &huge_frec, now, 10);
    assert_eq!(blank.len(), apps.len());
    assert_eq!(blank[0].app.desktop_id, "en.desktop");
    assert_eq!(blank[1].app.name_en, "My Term");
}

#[test]
fn launch_spec_argv_limits_env_cap_gpu_override_and_terminal_fallback_order() {
    let tmp = TempTestDir::new("niridesk-launch-limits");
    let big_arg_128k = "a".repeat(131_072);
    let over_arg_128k = "a".repeat(131_073);

    let at_1024 = sample_app("ok1024.desktop", "Ok", vec!["app"; 1024]);
    assert!(build_app_launch_spec_with_gpus(&at_1024, GpuLaunchMode::Auto, None, false, &[]).is_ok());

    let over_1024 = sample_app("bad1025.desktop", "Bad", vec!["app"; 1025]);
    assert!(matches!(
        build_app_launch_spec_with_gpus(&over_1024, GpuLaunchMode::Auto, None, false, &[]),
        Err(AppsStoreError::InvalidExec(_))
    ));

    let at_total = sample_app("tot-ok.desktop", "Ok", vec![&big_arg_128k, &big_arg_128k]);
    assert!(build_app_launch_spec_with_gpus(&at_total, GpuLaunchMode::Auto, None, false, &[]).is_ok());

    let over_total = sample_app("tot-bad.desktop", "Bad", vec![&big_arg_128k, &big_arg_128k, "x"]);
    assert!(matches!(
        build_app_launch_spec_with_gpus(&over_total, GpuLaunchMode::Auto, None, false, &[]),
        Err(AppsStoreError::InvalidExec(_))
    ));

    let single_over = sample_app("arg-bad.desktop", "Bad", vec![&over_arg_128k]);
    assert!(matches!(
        build_app_launch_spec_with_gpus(&single_over, GpuLaunchMode::Auto, None, false, &[]),
        Err(AppsStoreError::InvalidExec(_))
    ));

    for bad_first in ["app\x07", "app\n", "\x1bapp"] {
        let app = sample_app("ctrl.desktop", "Bad", vec![bad_first]);
        assert!(matches!(
            build_app_launch_spec_with_gpus(&app, GpuLaunchMode::Auto, None, false, &[]),
            Err(AppsStoreError::InvalidExec(_))
        ));
    }

    // Custom env: reject protected/invalid keys and control values (tested before hitting 128 cap).
    let mut filtered_env = BTreeMap::from([("VALID_OK".to_string(), "1".to_string())]);
    for (k, v) in [
        ("LD_PRELOAD", "/tmp/evil.so"),
        ("LD_CUSTOM_FOO", "1"),
        ("PATH", "/tmp"),
        ("HOME", "/tmp"),
        ("IFS", ":"),
        ("NIRI_SOCKET", "/tmp/sock"),
        ("lower_key", "1"),
        ("1BAD", "1"),
        ("", "1"),
        ("NL_VAL", "a\nb"),
        ("DEL_VAL", "a\x7fb"),
        ("TAB_VAL", "a\tb"),
    ] {
        filtered_env.insert(k.to_string(), v.to_string());
    }
    filtered_env.insert("A".repeat(129), "1".to_string());
    filtered_env.insert("HUGE_VAL".to_string(), "v".repeat(4097));

    let filter_profile = AppLaunchProfile {
        gamemode: false,
        mangohud: false,
        force_wayland: true,
        custom_env: filtered_env,
    };
    let mut app = sample_app("env.desktop", "EnvApp", vec!["/usr/bin/envapp"]);
    app.prefers_dgpu = true;
    let igpu = GpuDeviceInfo {
        card_name: "card0".into(),
        sysfs_card_path: tmp.path().join("card0"),
        sysfs_device_path: tmp.path().join("card0/device"),
        render_node: None,
        pci_bdf: "0000:00:02.0".into(),
        vendor_id: "8086".into(),
        device_id: "7d67".into(),
        driver: "i915".into(),
        model_name: "iGPU".into(),
        has_connected_display: true,
    };
    let dgpu = GpuDeviceInfo {
        card_name: "card1".into(),
        sysfs_card_path: tmp.path().join("card1"),
        sysfs_device_path: tmp.path().join("card1/device"),
        render_node: None,
        pci_bdf: "0000:03:00.0".into(),
        vendor_id: "1002".into(),
        device_id: "744c".into(),
        driver: "amdgpu".into(),
        model_name: "dGPU".into(),
        has_connected_display: false,
    };
    let gpus = [igpu, dgpu];

    // Explicit `Igpu` overrides `prefers_dgpu = true`, and `use_systemd_scope` is false without `systemd-run`.
    let spec = build_app_launch_spec_with_gpus_and_profile(
        &app,
        GpuLaunchMode::Igpu,
        Some(&tmp.path().to_string_lossy()),
        true,
        &gpus,
        &filter_profile,
    )
    .expect("build spec");
    assert!(!spec.use_systemd_scope);
    assert_eq!(spec.custom_env_overrides, vec![("VALID_OK".to_string(), "1".to_string())]);
    assert!(spec.env_overrides.contains(&("DRI_PRIME", "pci-0000_00_02_0".to_string())));
    assert!(spec.env_overrides.contains(&("PROTON_ENABLE_WAYLAND", "1".to_string())));
    assert!(spec.env_overrides.contains(&("SDL_VIDEODRIVER", "wayland".to_string())));
    assert!(spec.env_overrides.contains(&("ELECTRON_OZONE_PLATFORM_HINT", "wayland".to_string())));

    // Custom env cap at MAX_CUSTOM_ENV_OVERRIDES (128).
    let cap_profile = AppLaunchProfile {
        custom_env: (0..135).map(|i| (format!("APP_VAR_{i:03}"), "ok".to_string())).collect(),
        ..AppLaunchProfile::default()
    };
    let cap_spec = build_app_launch_spec_with_gpus_and_profile(
        &app, GpuLaunchMode::Auto, None, false, &[], &cap_profile,
    )
    .expect("build capped spec");
    assert_eq!(cap_spec.custom_env_overrides.len(), 128);
    assert!(cap_spec.custom_env_overrides.iter().all(|(k, _)| k.starts_with("APP_VAR_")));

    // `GpuLaunchMode::from_legacy_str` normalization.
    for (raw, expected) in [
        ("igpu", GpuLaunchMode::Igpu),
        (" INTEGRATED ", GpuLaunchMode::Igpu),
        ("dgpu", GpuLaunchMode::Dgpu),
        ("discrete", GpuLaunchMode::Dgpu),
        ("arc", GpuLaunchMode::Dgpu),
        ("xe", GpuLaunchMode::Dgpu),
        ("auto", GpuLaunchMode::Auto),
        ("", GpuLaunchMode::Auto),
        ("unknown", GpuLaunchMode::Auto),
    ] {
        assert_eq!(GpuLaunchMode::from_legacy_str(raw), expected, "legacy={raw:?}");
    }

    // Terminal fallback order (`kitty` -> `--`, `wezterm` -> `start --`, none -> `alacritty -e`).
    let mut term_app = sample_app("term.desktop", "Tui", vec!["htop"]);
    term_app.terminal = true;
    let none_spec = build_app_launch_spec_with_gpus(&term_app, GpuLaunchMode::Auto, None, false, &[])
        .expect("default terminal fallback");
    assert_eq!(none_spec.program, "alacritty");
    assert_eq!(none_spec.args, vec!["-e", "htop"]);

    let wez_dir = tmp.path().join("wez");
    fs::create_dir_all(&wez_dir).expect("mkdir wez");
    write_mode(&wez_dir.join("wezterm"), "#!/bin/sh\nexit 0\n", 0o755);
    let wez_spec = build_app_launch_spec_with_gpus(
        &term_app,
        GpuLaunchMode::Auto,
        Some(&wez_dir.to_string_lossy()),
        false,
        &[],
    )
    .expect("wezterm fallback");
    assert_eq!(wez_spec.program, "wezterm");
    assert_eq!(wez_spec.args, vec!["start", "--", "htop"]);
}
