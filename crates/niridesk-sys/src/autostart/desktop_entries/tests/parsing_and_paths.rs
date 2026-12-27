//! Unit tests for `autostart::desktop_entries` covering default XDG paths,
//! value sanitization, INI parsing, localization fallback, rendering, and flag upsertion.

use std::collections::HashMap;
use std::path::PathBuf;

use super::super::ini_codec::{
    fields_enabled_state, parse_desktop_entry_fields, render_new_autostart_desktop_file,
    resolve_localized_field, upsert_desktop_autostart_flags,
};
use super::super::io_and_paths::{
    default_system_autostart_dir, default_user_autostart_dir, sanitize_desktop_value,
};
use super::{ALL_17_BIDI_CHARS, sample_app};
use crate::apps_and_store::DesktopAppEntry;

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
