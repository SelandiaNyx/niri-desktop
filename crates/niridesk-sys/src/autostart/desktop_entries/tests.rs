//! Focused unit tests for `autostart::desktop_entries` covering strict XDG/ID validation,
//! Bidi/control/NUL sanitization, bounded non-blocking reads, INI parsing/rendering/upsertion,
//! symlink-write rejection, and scan/override precedence.

use std::collections::{BTreeSet, HashMap};
use std::env;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::MAX_AUTOSTART_FILE_BYTES;
use super::ini_codec::{
    fields_enabled_state, parse_desktop_entry_fields, render_new_autostart_desktop_file,
    resolve_localized_field, upsert_desktop_autostart_flags,
};
use super::io_and_paths::{
    atomic_write_file, collect_autostart_desktop_ids, default_system_autostart_dir,
    default_user_autostart_dir, read_bounded_desktop_file, sanitize_desktop_value,
    validate_desktop_id,
};
use super::manager::{scan_autostart_entries_for_locale_in, set_app_autostart_in};
use crate::apps_and_store::DesktopAppEntry;
use crate::system_ops::{SystemOpsError, current_unix_ms};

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

const ALL_17_BIDI_CHARS: [char; 17] = [
    '\u{061C}', '\u{200B}', '\u{200C}', '\u{200D}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}',
    '\u{202C}', '\u{202D}', '\u{202E}', '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
    '\u{FEFF}',
];

#[test]
fn validate_desktop_id_covers_all_17_bidi_c1_unicode_ws_and_valid_edge_cases() {
    for ok in [
        ".hidden.desktop",
        "app.desktop.desktop",
        "桌面应用.desktop",
        "a+b_1.2.desktop",
    ] {
        assert!(validate_desktop_id(ok).is_ok(), "expected valid id: {ok:?}");
    }

    for ch in ALL_17_BIDI_CHARS {
        let stem = format!("app{ch}x.desktop");
        let prefix = format!("{ch}app.desktop");
        assert!(
            matches!(validate_desktop_id(&stem), Err(SystemOpsError::Validation(_))),
            "expected Bidi char in stem rejected: {ch:?}"
        );
        assert!(
            matches!(
                validate_desktop_id(&prefix),
                Err(SystemOpsError::Validation(_))
            ),
            "expected Bidi char in prefix rejected: {ch:?}"
        );
    }

    for bad in [
        "\u{00A0}app.desktop",
        "app.desktop\u{3000}",
        "\u{2003}app.desktop",
        "app.desktop\t",
        "\napp.desktop",
        "app\r.desktop",
        "app\x7f.desktop",
        "app\u{0085}.desktop",
        "app\u{009F}.desktop",
        "app.DESKTOP",
        "app.Desktop",
        "..desktop",
        "a..b.desktop",
        "app.desktop/",
    ] {
        assert!(
            matches!(validate_desktop_id(bad), Err(SystemOpsError::Validation(_))),
            "expected invalid id rejected: {bad:?}"
        );
    }
}

#[test]
fn sanitize_desktop_value_handles_unicode_ws_and_all_17_bidi_without_collapsing() {
    // `strip_bidi_and_controls` drops CR/LF/TAB without inserting spaces, then `.trim()` trims
    // leading/trailing Unicode whitespace while leaving interior spaces untouched.
    assert_eq!(sanitize_desktop_value("  a\nb\tc\rd  "), "abcd");
    assert_eq!(sanitize_desktop_value("  a  b  "), "a  b");
    assert_eq!(
        sanitize_desktop_value("\u{00A0}hi\u{200B}there\u{3000}"),
        "hithere"
    );
    assert_eq!(sanitize_desktop_value("a\u{00A0}b\u{3000}c"), "a\u{00A0}b\u{3000}c");
    assert_eq!(sanitize_desktop_value("\u{00A0}\u{3000}\u{200B}\x07\u{0085}"), "");

    let mut dirty = String::from("  alpha");
    dirty.extend(ALL_17_BIDI_CHARS);
    dirty.push_str("\x00\x1f\x7f\u{0085}\u{009F}beta  ");
    assert_eq!(sanitize_desktop_value(&dirty), "alphabeta");
}

#[test]
fn parse_desktop_entry_fields_handles_crlf_duplicates_equals_bom_and_sections()
-> Result<(), Box<dyn std::error::Error>> {
    assert!(parse_desktop_entry_fields("").is_none());
    assert!(parse_desktop_entry_fields("# comment only\n# second\n").is_none());
    // `.trim()` does not strip U+FEFF, so a leading BOM prevents matching `[Desktop Entry]`.
    assert!(parse_desktop_entry_fields("\u{FEFF}[Desktop Entry]\nName=Bom\n").is_none());

    let empty_section = parse_desktop_entry_fields("  [Desktop Entry]  \r\n")
        .ok_or("expected empty Desktop Entry map")?;
    assert!(empty_section.is_empty());

    let raw = "\
# leading comment\r
\r
[Ignored]\r
Name=Wrong\r
  [Desktop Entry]  \r
Name = First \r
Name=Second\r
Exec=env FOO=1 /usr/bin/app --flag=2\r
Comment=\r
bare-line-without-equals\r
OnlyShowIn=GNOME;KDE;\r
NotShowIn=Niri;\r
[Desktop Action Open]\r
Name=ActionName\r
OnlyShowIn=XFCE;\r
[Desktop Entry]\r
Name=SecondHeaderIgnored\r
";
    let parsed = parse_desktop_entry_fields(raw).ok_or("expected parsed Desktop Entry")?;
    assert_eq!(parsed.get("Name").map(String::as_str), Some("Second"));
    assert_eq!(
        parsed.get("Exec").map(String::as_str),
        Some("env FOO=1 /usr/bin/app --flag=2")
    );
    assert_eq!(parsed.get("Comment").map(String::as_str), Some(""));
    assert_eq!(
        parsed.get("OnlyShowIn").map(String::as_str),
        Some("GNOME;KDE;")
    );
    assert_eq!(parsed.get("NotShowIn").map(String::as_str), Some("Niri;"));
    assert!(!parsed.contains_key("bare-line-without-equals"));
    Ok(())
}

#[test]
fn resolve_localized_field_and_enabled_state_cover_full_fallback_chains() {
    let mut name_fields = HashMap::new();
    name_fields.insert("Name[zh_CN]".to_string(), "\u{202E}\u{200B} ".to_string());
    name_fields.insert("Name[zh_CN.UTF-8]".to_string(), "简体UTF8".to_string());
    assert_eq!(
        resolve_localized_field(&name_fields, "Name", true).as_deref(),
        Some("简体UTF8")
    );
    name_fields.remove("Name[zh_CN.UTF-8]");
    name_fields.insert("Name[zh_SG]".to_string(), "新加坡".to_string());
    assert_eq!(
        resolve_localized_field(&name_fields, "Name", true).as_deref(),
        Some("新加坡")
    );
    name_fields.remove("Name[zh_SG]");
    name_fields.insert("Name[zh_Hans]".to_string(), "简体".to_string());
    assert_eq!(
        resolve_localized_field(&name_fields, "Name", true).as_deref(),
        Some("简体")
    );
    name_fields.remove("Name[zh_Hans]");
    name_fields.insert("Name[zh]".to_string(), "通用中文".to_string());
    assert_eq!(
        resolve_localized_field(&name_fields, "Name", true).as_deref(),
        Some("通用中文")
    );
    name_fields.remove("Name[zh]");
    name_fields.insert("Name".to_string(), "FallbackEn".to_string());
    assert_eq!(
        resolve_localized_field(&name_fields, "Name", true).as_deref(),
        Some("FallbackEn")
    );

    let mut en_name = HashMap::new();
    en_name.insert("Name[zh_CN]".to_string(), "仅中文".to_string());
    assert_eq!(
        resolve_localized_field(&en_name, "Name", false).as_deref(),
        Some("仅中文")
    );
    en_name.insert("Name[en_US]".to_string(), "English US".to_string());
    assert_eq!(
        resolve_localized_field(&en_name, "Name", false).as_deref(),
        Some("English US")
    );
    en_name.insert("Name".to_string(), "Base".to_string());
    assert_eq!(
        resolve_localized_field(&en_name, "Name", false).as_deref(),
        Some("Base")
    );

    let mut comment_fields = HashMap::new();
    comment_fields.insert("GenericName".to_string(), "GenericDesc".to_string());
    assert_eq!(
        resolve_localized_field(&comment_fields, "Comment", true).as_deref(),
        Some("GenericDesc")
    );
    assert_eq!(
        resolve_localized_field(&comment_fields, "Comment", false).as_deref(),
        Some("GenericDesc")
    );
    comment_fields.insert("GenericName[zh_CN]".to_string(), "通用说明".to_string());
    assert_eq!(
        resolve_localized_field(&comment_fields, "Comment", true).as_deref(),
        Some("通用说明")
    );
    comment_fields.insert("Comment[zh_CN]".to_string(), "中文注释".to_string());
    assert_eq!(
        resolve_localized_field(&comment_fields, "Comment", false).as_deref(),
        Some("GenericDesc")
    );
    assert_eq!(
        resolve_localized_field(&comment_fields, "GenericName", true).as_deref(),
        Some("GenericDesc")
    );
    assert_eq!(
        resolve_localized_field(&HashMap::new(), "UnknownKey", true),
        None
    );

    let empty = HashMap::new();
    assert!(fields_enabled_state(&empty));

    let mut hidden_wins = HashMap::new();
    hidden_wins.insert("Hidden".to_string(), "  TrUe  ".to_string());
    hidden_wins.insert("X-GNOME-Autostart-enabled".to_string(), "true".to_string());
    assert!(!fields_enabled_state(&hidden_wins));

    let mut gnome_false = HashMap::new();
    gnome_false.insert("Hidden".to_string(), "false".to_string());
    gnome_false.insert(
        "X-GNOME-Autostart-enabled".to_string(),
        "  FaLsE ".to_string(),
    );
    assert!(!fields_enabled_state(&gnome_false));

    let mut non_bool = HashMap::new();
    non_bool.insert("Hidden".to_string(), "1".to_string());
    non_bool.insert("X-GNOME-Autostart-enabled".to_string(), "no".to_string());
    assert!(fields_enabled_state(&non_bool));
    non_bool.insert("Hidden".to_string(), "yes".to_string());
    non_bool.insert("X-GNOME-Autostart-enabled".to_string(), String::new());
    assert!(fields_enabled_state(&non_bool));
}

#[test]
fn render_and_upsert_handle_optional_omission_duplicates_spacing_and_crlf()
-> Result<(), Box<dyn std::error::Error>> {
    let minimal_app = DesktopAppEntry {
        desktop_id: "minimal.desktop".into(),
        desktop_path: PathBuf::from("/usr/share/applications/minimal.desktop"),
        name_en: "Minimal".into(),
        name_zh: Some("\u{202E}\n\x07".into()),
        generic_name: None,
        comment_en: None,
        comment_zh: Some("\u{200B} ".into()),
        icon: Some("\x00\u{FEFF}".into()),
        exec_raw: "/usr/bin/minimal".into(),
        exec_argv: vec!["minimal".into()],
        working_dir: Some(PathBuf::from("\u{202E}\x07")),
        terminal: false,
        categories: vec![],
        keywords: vec![],
        startup_wm_class: None,
        prefers_dgpu: false,
    };
    let rendered = render_new_autostart_desktop_file(&minimal_app)?;
    assert_eq!(
        rendered,
        "[Desktop Entry]\nType=Application\nName=Minimal\nExec=/usr/bin/minimal\nHidden=false\nX-GNOME-Autostart-enabled=true\n"
    );

    assert_eq!(
        upsert_desktop_autostart_flags("", true, false),
        "[Desktop Entry]\nType=Application\nHidden=true\nX-GNOME-Autostart-enabled=false\n"
    );

    let complex = "\
[Other]\r
Hidden=true\r
[Desktop Entry]\r
  Name=Spaced  \r
Hidden = true\r
Hidden=true\r
hidden=true\r
X-GNOME-Autostart-enabled = false\r
OnlyShowIn=GNOME;\r
NotShowIn=KDE;\r
[Desktop Action Alt]\r
Hidden=true\r
X-GNOME-Autostart-enabled=false\r
";
    let upserted = upsert_desktop_autostart_flags(complex, false, true);
    assert_eq!(
        upserted,
        concat!(
            "[Other]\n",
            "Hidden=true\n",
            "[Desktop Entry]\n",
            "  Name=Spaced  \n",
            "hidden=true\n",
            "OnlyShowIn=GNOME;\n",
            "NotShowIn=KDE;\n",
            "Hidden=false\n",
            "X-GNOME-Autostart-enabled=true\n",
            "[Desktop Action Alt]\n",
            "Hidden=true\n",
            "X-GNOME-Autostart-enabled=false\n",
        )
    );
    Ok(())
}

#[test]
fn read_bounded_exact_limit_symlinks_and_collect_desktop_ids_edge_cases()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDir::new("exact-symlink");
    let exact = tmp.root.join("exact.desktop");
    fs::write(&exact, vec![b'x'; MAX_AUTOSTART_FILE_BYTES])?;
    let loaded = read_bounded_desktop_file(&exact).ok_or("exact limit should succeed")?;
    assert_eq!(loaded.len(), MAX_AUTOSTART_FILE_BYTES);

    let over = tmp.root.join("over.desktop");
    fs::write(&over, vec![b'x'; MAX_AUTOSTART_FILE_BYTES + 1])?;
    assert!(read_bounded_desktop_file(&over).is_none());

    let scan_dir = tmp.root.join("scan");
    let target_dir = tmp.root.join("targets");
    fs::create_dir_all(&scan_dir)?;
    fs::create_dir_all(&target_dir)?;

    let real_target = target_dir.join("real.desktop");
    fs::write(&real_target, "[Desktop Entry]\nType=Application\nExec=ok\n")?;
    let good_link = scan_dir.join("linked.desktop");
    symlink(&real_target, &good_link)?;
    let loaded_link =
        read_bounded_desktop_file(&good_link).ok_or("valid symlink should be readable")?;
    assert!(loaded_link.contains("Exec=ok"));

    let dangling_link = scan_dir.join("dangling.desktop");
    symlink(target_dir.join("missing.desktop"), &dangling_link)?;
    assert!(read_bounded_desktop_file(&dangling_link).is_none());

    fs::create_dir(scan_dir.join("subdir.desktop"))?;
    fs::write(scan_dir.join("notes.txt"), "skip")?;
    fs::write(scan_dir.join(".desktop"), "skip")?;
    fs::write(scan_dir.join("bad\u{202E}.desktop"), "skip")?;
    fs::write(scan_dir.join("regular.desktop"), "ok")?;

    let mut ids = BTreeSet::new();
    collect_autostart_desktop_ids(Path::new(""), &mut ids);
    collect_autostart_desktop_ids(&tmp.root.join("does-not-exist"), &mut ids);
    assert!(ids.is_empty());

    collect_autostart_desktop_ids(&scan_dir, &mut ids);
    let expected: BTreeSet<String> = ["linked.desktop", "regular.desktop"]
        .into_iter()
        .map(String::from)
        .collect();
    assert_eq!(ids, expected);
    Ok(())
}

#[test]
fn scan_autostart_merge_override_sorting_locale_and_symlink_safety()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = TempDir::new("merge-edge");
    let sys_dir = tmp.root.join("sys");
    let user_dir = tmp.root.join("user");
    let pkg_dir = tmp.root.join("pkg");
    fs::create_dir_all(&sys_dir)?;
    fs::create_dir_all(&user_dir)?;
    fs::create_dir_all(&pkg_dir)?;

    // System entry overridden with custom Exec/Name and empty Icon clears inherited Icon.
    fs::write(
        sys_dir.join("override.desktop"),
        "[Desktop Entry]\nType=Application\nName=SysName\nName[zh_CN]=系统名\nIcon=sys-icon\nExec=/usr/bin/sys\n",
    )?;
    fs::write(
        user_dir.join("override.desktop"),
        "[Desktop Entry]\nName=CustomName\nIcon=\nExec=/usr/bin/custom --x\n",
    )?;

    // User override changing Type=Link or clearing Exec hides the system entry.
    fs::write(
        sys_dir.join("masked-type.desktop"),
        "[Desktop Entry]\nType=Application\nName=MT\nExec=/usr/bin/mt\n",
    )?;
    fs::write(user_dir.join("masked-type.desktop"), "[Desktop Entry]\nType=Link\n")?;
    fs::write(
        sys_dir.join("masked-exec.desktop"),
        "[Desktop Entry]\nType=Application\nName=ME\nExec=/usr/bin/me\n",
    )?;
    fs::write(
        user_dir.join("masked-exec.desktop"),
        "[Desktop Entry]\nExec=\u{202E}\x07\n",
    )?;

    // Omitted Type and trimmed Type= Application are kept; lowercase Type=application is skipped.
    fs::write(
        sys_dir.join("no-type.desktop"),
        "[Desktop Entry]\nName=\u{202E}\nOnlyShowIn=GNOME;\nNotShowIn=Niri;\nExec=/usr/bin/nt\n",
    )?;
    fs::write(
        sys_dir.join("spaced-type.desktop"),
        "[Desktop Entry]\nType= Application \nName=beta\nExec=/usr/bin/b\n",
    )?;
    fs::write(
        sys_dir.join("lower-type.desktop"),
        "[Desktop Entry]\nType=application\nName=Skip\nExec=/usr/bin/skip\n",
    )?;

    // Case-insensitive sort tie-broken by desktop_id, plus valid symlink in system_dir.
    let pkg_link_target = pkg_dir.join("alpha.desktop");
    fs::write(
        &pkg_link_target,
        "[Desktop Entry]\nType=Application\nName=Beta\nExec=/usr/bin/alpha\n",
    )?;
    symlink(&pkg_link_target, sys_dir.join("alpha.desktop"))?;

    let zh_entries = scan_autostart_entries_for_locale_in(&sys_dir, &user_dir, "  ZH_TW.UTF-8 ");
    let ids: Vec<&str> = zh_entries.iter().map(|e| e.desktop_id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "alpha.desktop",
            "spaced-type.desktop",
            "no-type.desktop",
            "override.desktop",
        ]
    );

    let ov = zh_entries
        .iter()
        .find(|e| e.desktop_id == "override.desktop")
        .ok_or("missing override.desktop")?;
    assert_eq!(ov.name, "系统名");
    assert_eq!(ov.exec, "/usr/bin/custom --x");
    assert_eq!(ov.icon, None);
    assert!(ov.is_system_provided);
    assert_eq!(ov.source_path, sys_dir.join("override.desktop"));
    assert_eq!(ov.user_override_path, Some(user_dir.join("override.desktop")));

    let nt = zh_entries
        .iter()
        .find(|e| e.desktop_id == "no-type.desktop")
        .ok_or("missing no-type.desktop")?;
    assert_eq!(nt.name, "no-type");

    // Empty user_dir skips user overrides cleanly.
    let sys_only = scan_autostart_entries_for_locale_in(&sys_dir, Path::new(""), "C");
    assert!(sys_only.iter().any(|e| e.desktop_id == "masked-type.desktop"));
    let sys_ov = sys_only
        .iter()
        .find(|e| e.desktop_id == "override.desktop")
        .ok_or("missing system override.desktop")?;
    assert_eq!(sys_ov.name, "SysName");
    assert_eq!(sys_ov.icon.as_deref(), Some("sys-icon"));
    assert_eq!(sys_ov.user_override_path, None);

    // System entry enabled by default + no user file -> Ok(true) without creating user file.
    assert!(set_app_autostart_in("alpha.desktop", true, None, &sys_dir, &user_dir)?);
    assert!(!user_dir.join("alpha.desktop").exists());

    // System entry enabled by default + custom user Exec -> preserves override and sets enabled flags.
    assert!(set_app_autostart_in("override.desktop", true, None, &sys_dir, &user_dir)?);
    let ov_after = fs::read_to_string(user_dir.join("override.desktop"))?;
    assert!(ov_after.contains("Exec=/usr/bin/custom --x"));
    assert!(ov_after.contains("Hidden=false"));
    assert!(ov_after.contains("X-GNOME-Autostart-enabled=true"));

    // System entry disabled by default -> creates user override with explicit 0o644 mode.
    fs::write(
        sys_dir.join("off.desktop"),
        "[Desktop Entry]\nType=Application\nName=Off\nExec=/usr/bin/off\nHidden=true\n",
    )?;
    assert!(set_app_autostart_in("off.desktop", true, None, &sys_dir, &user_dir)?);
    let off_mode = fs::metadata(user_dir.join("off.desktop"))?.permissions().mode() & 0o777;
    assert_eq!(off_mode, 0o644);

    // Symlink target protection when masking system entry vs deleting user-only symlink.
    let victim = tmp.root.join("victim.desktop");
    fs::write(&victim, "untouched")?;
    let sys_link = user_dir.join("alpha.desktop");
    symlink(&victim, &sys_link)?;
    assert!(set_app_autostart_in("alpha.desktop", false, None, &sys_dir, &user_dir).is_err());
    assert_eq!(fs::read_to_string(&victim)?, "untouched");

    let user_link = user_dir.join("user-only-link.desktop");
    symlink(&victim, &user_link)?;
    assert!(!set_app_autostart_in(
        "user-only-link.desktop",
        false,
        None,
        &sys_dir,
        &user_dir
    )?);
    assert!(fs::symlink_metadata(&user_link).is_err());
    assert_eq!(fs::read_to_string(&victim)?, "untouched");

    // User-only entry with empty/Bidi Exec requires DesktopAppEntry to regenerate.
    fs::write(
        user_dir.join("broken.desktop"),
        "[Desktop Entry]\nType=Application\nName=Broken\nExec=\u{202E}\x07\n",
    )?;
    assert!(matches!(
        set_app_autostart_in("broken.desktop", true, None, &sys_dir, &user_dir),
        Err(SystemOpsError::Validation(_))
    ));
    let app = sample_app("Repaired", "/usr/bin/repaired");
    assert!(set_app_autostart_in(
        "broken.desktop",
        true,
        Some(&app),
        &sys_dir,
        &user_dir
    )?);
    assert!(fs::read_to_string(user_dir.join("broken.desktop"))?.contains("Exec=/usr/bin/repaired"));
    Ok(())
}
