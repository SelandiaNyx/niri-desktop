//! Unit tests for `desktop_scanner` security sanitization (Bidi/control stripping, absolute
//! `Path=` validation), `Exec=` tokenization/NUL rejection, `TryExec` resolution, and bounded
//! desktop file reading.
//!
//! - **What this file owns**: Tests for `parse_xdg_exec_argv`, `read_bounded_desktop_file`,
//!   `TryExec`, and Bidi/control/working-dir validation.
//! - **Explicitly does NOT own**: Directory walking, shadowing, or deduplication
//!   (`walker_and_ini.rs`).

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use super::{TempDir, parse_virtual, write_exec_stub, write_file};
use super::super::walker_and_dedup::read_bounded_desktop_file;
use super::super::{
    MAX_DESKTOP_FILE_BYTES, MAX_DESKTOP_FILES_PER_ROOT, MAX_DESKTOP_SCAN_DEPTH, MAX_VISITED_DIRS,
    parse_desktop_entry_str, parse_desktop_entry_with_path, parse_xdg_exec_argv,
};

type ExecCase = (&'static str, &'static [&'static str]);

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
