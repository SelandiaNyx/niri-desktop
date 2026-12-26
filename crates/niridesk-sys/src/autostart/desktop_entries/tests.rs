//! Focused unit tests for `autostart::desktop_entries` covering strict XDG/ID validation,
//! Bidi/control/NUL sanitization, bounded non-blocking reads, INI parsing/rendering/upsertion,
//! symlink-write rejection, and scan/override precedence.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::MAX_AUTOSTART_FILE_BYTES;
use super::ini_codec::{
    fields_enabled_state, parse_desktop_entry_fields, render_new_autostart_desktop_file,
    resolve_localized_field, upsert_desktop_autostart_flags,
};
use super::io_and_paths::{
    atomic_write_file, default_system_autostart_dir, default_user_autostart_dir,
    read_bounded_desktop_file, sanitize_desktop_value, validate_desktop_id,
};
use super::manager::{scan_autostart_entries_for_locale_in, set_app_autostart_in};
use crate::apps_and_store::DesktopAppEntry;
use crate::system_ops::current_unix_ms;

struct TempDir {
    root: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "niridesk-desktop-entries-test-{label}-{}-{}-{seq}",
            std::process::id(),
            current_unix_ms()
        ));
        fs::create_dir_all(&root).unwrap();
        Self { root }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn sample_app(name_en: &str, exec_raw: &str) -> DesktopAppEntry {
    DesktopAppEntry {
        desktop_id: "sample.desktop".into(),
        desktop_path: PathBuf::from("/usr/share/applications/sample.desktop"),
        name_en: name_en.into(),
        name_zh: Some("示例\u{202E}\n应用".into()),
        generic_name: None,
        comment_en: Some("Demo\x07\u{200B} app".into()),
        comment_zh: Some("说明\0\r\n内容".into()),
        icon: Some("sample-icon\u{2066}".into()),
        exec_raw: exec_raw.into(),
        exec_argv: vec!["sample".into()],
        working_dir: Some(PathBuf::from("/opt/sample\u{202E}")),
        terminal: true,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    }
}

#[test]
fn validate_desktop_id_rejects_bidi_control_nul_and_traversal() {
    assert!(validate_desktop_id("org.example.App.desktop").is_ok());
    assert!(validate_desktop_id("my-app_1.desktop").is_ok());

    for bad in [
        "",
        " ",
        ".desktop",
        "foo..bar.desktop",
        "../evil.desktop",
        "sub/evil.desktop",
        "sub\\evil.desktop",
        "evil\0.desktop",
        "evil\x07.desktop",
        "evil\x1b.desktop",
        "evil\u{202E}potksed.desktop",
        "evil\u{2066}app.desktop",
        "evil\u{061C}app.desktop",
        "evil\u{200B}app.desktop",
        "\u{FEFF}evil.desktop",
    ] {
        assert!(
            validate_desktop_id(bad).is_err(),
            "expected invalid desktop_id to fail: {bad:?}"
        );
    }
}

#[test]
fn default_autostart_dirs_are_absolute() {
    assert_eq!(
        default_system_autostart_dir(),
        PathBuf::from("/etc/xdg/autostart")
    );
    let user_dir = default_user_autostart_dir().unwrap();
    assert!(user_dir.is_absolute());
    assert!(user_dir.ends_with("autostart"));
}

#[test]
fn sanitize_desktop_value_strips_bidi_control_and_nul_preserving_spaces_and_cjk() {
    let dirty = "  Foo\u{202E}\u{0000}\r\n\t\x07\x1B --flag \"a b\" 中文\u{2066}\u{200B}\u{FEFF}  ";
    assert_eq!(sanitize_desktop_value(dirty), "Foo --flag \"a b\" 中文");
    assert_eq!(sanitize_desktop_value("\u{202E}\u{200B}\x07\r\n\0 "), "");
}

#[test]
fn read_bounded_desktop_file_enforces_size_utf8_and_regular_file_checks() {
    let tmp = TempDir::new("bounded");

    let valid = tmp.root.join("ok.desktop");
    fs::write(&valid, "[Desktop Entry]\nType=Application\n").unwrap();
    assert!(read_bounded_desktop_file(&valid).is_some());

    let oversized = tmp.root.join("big.desktop");
    fs::write(&oversized, vec![b'a'; MAX_AUTOSTART_FILE_BYTES + 1]).unwrap();
    assert!(read_bounded_desktop_file(&oversized).is_none());

    let bad_utf8 = tmp.root.join("bin.desktop");
    fs::write(&bad_utf8, [0xFF, 0xFE, 0x00]).unwrap();
    assert!(read_bounded_desktop_file(&bad_utf8).is_none());

    let subdir = tmp.root.join("dir.desktop");
    fs::create_dir(&subdir).unwrap();
    assert!(read_bounded_desktop_file(&subdir).is_none());

    // Refuse overwriting a symlink target during atomic writes.
    let victim = tmp.root.join("victim.desktop");
    fs::write(&victim, "original").unwrap();
    let link = tmp.root.join("link.desktop");
    symlink(&victim, &link).unwrap();
    assert!(atomic_write_file(&link, b"pwned", 0o644).is_err());
    assert_eq!(fs::read_to_string(&victim).unwrap(), "original");
}

#[test]
fn ini_parse_localize_enabled_render_and_upsert_handle_edge_cases() {
    assert!(parse_desktop_entry_fields("Name=NoHeader\nExec=foo\n").is_none());

    let parsed = parse_desktop_entry_fields(
        "# comment\n\n[Other]\nName=Ignored\n[Desktop Entry]\nName=Main\nName[zh_CN]=\u{202E}\x07\nName[zh]=中文名\nHidden=FALSE\nX-GNOME-Autostart-enabled=true\n[Desktop Action Alt]\nName=ActionName\n",
    )
    .unwrap();
    assert_eq!(parsed.get("Name").map(String::as_str), Some("Main"));
    assert_eq!(
        resolve_localized_field(&parsed, "Name", true).as_deref(),
        Some("中文名")
    );
    assert!(fields_enabled_state(&parsed));

    let mut disabled = HashMap::new();
    disabled.insert("Hidden".into(), "TRUE".into());
    assert!(!fields_enabled_state(&disabled));
    disabled.clear();
    disabled.insert("X-GNOME-Autostart-enabled".into(), "FaLsE".into());
    assert!(!fields_enabled_state(&disabled));

    // Reject empty or control/Bidi-only Name or Exec.
    assert!(render_new_autostart_desktop_file(&sample_app("\u{202E}\n\0", "app")).is_err());
    assert!(render_new_autostart_desktop_file(&sample_app("App", "\x07\u{200B}")).is_err());

    let rendered =
        render_new_autostart_desktop_file(&sample_app("My\nApp", "/usr/bin/app\nHidden=true\0"))
            .unwrap();
    assert!(rendered.contains("Name=MyApp\n"));
    assert!(rendered.contains("Name[zh_CN]=示例应用\n"));
    assert!(rendered.contains("Comment=Demo app\n"));
    assert!(rendered.contains("Comment[zh_CN]=说明内容\n"));
    assert!(rendered.contains("Exec=/usr/bin/appHidden=true\n"));
    assert!(rendered.contains("Icon=sample-icon\n"));
    assert!(rendered.contains("Path=/opt/sample\n"));
    assert!(rendered.contains("Terminal=true\n"));
    assert!(rendered.ends_with("Hidden=false\nX-GNOME-Autostart-enabled=true\n"));
    assert!(!rendered.contains('\u{202E}') && !rendered.contains('\0'));

    let upserted_mid = upsert_desktop_autostart_flags(
        "[Desktop Entry]\nType=Application\nHidden=true\nExec=foo\n[Desktop Action A]\nExec=bar\n",
        false,
        true,
    );
    assert_eq!(
        upserted_mid,
        "[Desktop Entry]\nType=Application\nExec=foo\nHidden=false\nX-GNOME-Autostart-enabled=true\n[Desktop Action A]\nExec=bar\n"
    );

    let upserted_fallback = upsert_desktop_autostart_flags("Exec=orphan\n", true, false);
    assert_eq!(
        upserted_fallback,
        "[Desktop Entry]\nType=Application\nHidden=true\nX-GNOME-Autostart-enabled=false\nExec=orphan\n"
    );

    let bidi_all = "\u{061C}\u{200B}\u{200C}\u{200D}\u{200E}\u{200F}\u{202A}\u{202B}\u{202C}\u{202D}\u{202E}\u{2060}\u{2066}\u{2067}\u{2068}\u{2069}\u{FEFF}";
    let upserted_clean = upsert_desktop_autostart_flags(
        &format!("[Desktop Entry]\nName=App{bidi_all}\r\0\x1b\nExec=/usr/bin/app\n"),
        false,
        true,
    );
    assert_eq!(
        upserted_clean,
        "[Desktop Entry]\nName=App\nExec=/usr/bin/app\nHidden=false\nX-GNOME-Autostart-enabled=true\n"
    );
}

#[test]
fn scan_sanitizes_loaded_fields_and_skips_invalid_entries() {
    let tmp = TempDir::new("scan");
    let sys_dir = tmp.root.join("sys");
    let user_dir = tmp.root.join("user");
    fs::create_dir_all(&sys_dir).unwrap();
    fs::create_dir_all(&user_dir).unwrap();

    fs::write(
        sys_dir.join("dirty.desktop"),
        "[Desktop Entry]\nType=Application\nName=App\u{202E}X\nComment=Hi\u{2066}\x07!\nIcon=ic\u{200B}on\nExec=/usr/bin/app\u{202E} --ok\n",
    )
    .unwrap();
    fs::write(
        sys_dir.join("link-type.desktop"),
        "[Desktop Entry]\nType=Link\nName=Link\nExec=/usr/bin/xdg-open\n",
    )
    .unwrap();
    fs::write(
        user_dir.join("empty-exec.desktop"),
        "[Desktop Entry]\nType=Application\nName=Bad\nExec=\u{202E}\x07\n",
    )
    .unwrap();

    let entries = scan_autostart_entries_for_locale_in(&sys_dir, &user_dir, "en_US");
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e.name, "AppX");
    assert_eq!(e.comment, "Hi!");
    assert_eq!(e.icon.as_deref(), Some("icon"));
    assert_eq!(e.exec, "/usr/bin/app --ok");

    // Enabling a Bidi-only desktop_id fails validation before touching disk.
    assert!(
        set_app_autostart_in("bad\u{202E}.desktop", true, None, &sys_dir, &user_dir).is_err()
    );
}
