//! Focused unit tests for `apps_and_store::desktop_scanner`.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use super::walker_and_dedup::read_bounded_desktop_file;
use super::{MAX_DESKTOP_FILE_BYTES, parse_desktop_entry_str, parse_xdg_exec_argv};

#[test]
fn desktop_parser_sanitizes_bidi_display_fields_and_ignores_relative_working_dir() {
    let content = "\
[Desktop Entry]
Type=Application
Name=My\u{202E}App\u{0007}
Name[zh_CN]=\u{2066}测试应用\u{2069}
Comment=Clean\u{200F}Desc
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
    assert_eq!(entry.categories, vec!["Utility".to_string()]);
    assert_eq!(entry.keywords, vec!["alpha".to_string(), "beta".to_string()]);
    assert_eq!(entry.working_dir, None);

    // Name consisting solely of control/Bidi chars is rejected.
    let bidi_name = "[Desktop Entry]\nType=Application\nName=\u{202E}\u{0007}\nExec=myapp\n";
    assert!(parse_desktop_entry_str("bad.desktop", Path::new("/tmp/bad.desktop"), bidi_name).is_none());
}

#[test]
fn bounded_reader_skips_directories_and_exec_rejects_nul_bytes() {
    assert!(parse_xdg_exec_argv("myapp --arg\0evil").is_empty());
    assert_eq!(
        parse_xdg_exec_argv("myapp \"a b\" %% %U"),
        vec!["myapp".to_string(), "a b".to_string(), "%".to_string()]
    );

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let base = std::env::temp_dir().join(format!(
        "niridesk_desk_scan_test_{}_{}",
        std::process::id(),
        stamp
    ));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).expect("create temp dir");

    assert!(read_bounded_desktop_file(&base).is_none());

    let big = base.join("huge.desktop");
    fs::write(&big, vec![b'a'; MAX_DESKTOP_FILE_BYTES + 16]).expect("write oversized file");
    assert!(read_bounded_desktop_file(&big).is_none());

    let _ = fs::remove_dir_all(&base);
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
