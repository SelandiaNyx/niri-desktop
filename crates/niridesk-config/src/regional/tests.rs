//! Literal mutation, catalog and resource identity tests in synthetic roots.
//! No host locale, kbd, shell, tty or privileged operation is involved.

use super::{
    Context, Field::*, Issue, SystemTarget::*, inspect, render, resources, validate_change,
};
use crate::proof::{Operation, new_nonce};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::PathBuf,
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("regional-{}", new_nonce().unwrap()));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
    fn put(&self, name: &str) -> PathBuf {
        let path = self.0.join("usr/share/kbd").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"fixture").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        path
    }
    fn console(&self) -> Context {
        Context::observe(
            &self.0,
            niridesk_fs::effective_uid(),
            rustix::process::getegid().as_raw(),
            Console,
        )
        .unwrap()
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn quotes_spacing_comments_and_newline_layout_survive() {
    let start =
        "# 个人偏好\r\nLC_TIME=fr_FR.UTF-8\r\n  LANG='en_GB.UTF-8' \t\r\nX_NOTE=\"keep here\"";
    let out = render(start, Language, Some("zh_CN.UTF-8")).unwrap();
    assert_eq!(out, start.replace("en_GB", "zh_CN"));
    assert_eq!(
        inspect(Locale, &out).unwrap().get(Language),
        Some("zh_CN.UTF-8")
    );
    let removed = render(&out, Language, None).unwrap();
    assert_eq!(
        removed,
        "# 个人偏好\r\nLC_TIME=fr_FR.UTF-8\r\nX_NOTE=\"keep here\""
    );
    let added = render(&removed, Language, Some("C")).unwrap();
    assert_eq!(added, format!("{removed}\r\nLANG=C\r\n"));
    for (before, after) in [(&out, &removed), (&added, &removed)] {
        validate_change(Locale, Some(before), Some(after)).unwrap();
        validate_change(Locale, Some(after), Some(before)).unwrap();
    }
}

#[test]
fn console_leaves_xkb_toggle_maps_and_scale_verbatim() {
    let original = "KEYMAP=us\nKEYMAP_TOGGLE=de\nXKBOPTIONS=grp:alt_shift_toggle,caps:escape\nFONT=\"\"\nFONT_MAP=lat9\nFONT_SCALE=200%";
    assert_eq!(
        render(original, Keymap, Some("uk")).unwrap(),
        original.replacen("=us", "=uk", 1)
    );
    assert_eq!(
        render(original, Font, Some("ter-v16b")).unwrap(),
        original.replace("\"\"", "\"ter-v16b\"")
    );
    assert_eq!(
        inspect(Console, "KEYMAP=@kernel").unwrap().get(Keymap),
        Some("@kernel")
    );
    assert!(render("", Keymap, Some("@kernel")).is_err());
    assert!(render("FONT=lat9", Font, Some("lat9")).is_err());
}

#[test]
fn refuse_substitution_ambiguous_keys_and_unrelated_changes() {
    for text in [
        "LANG=a\nLANG=a",
        "LC_ALL=C",
        "# prefix\u{200b}LANG",
        "OTHER=\u{2060}",
        "#\u{feff}comment",
        "OTHER=prefix\u{202e}LANG",
        "# disguised\u{2028}LANG=fr",
        "LANG=foo;bar",
        "X=$(echo 1)",
        "LANG=\nLANG=C",
        "LANG=../a",
        "LANG=$HOME",
        "LANG=\"unclosed",
        "LANG='\nC'",
        "#x\\\nLANG=C",
        "LANG=a\\\nLC_TIME=C",
        "LANG=\u{2066}foo",
        "\u{feff}LANG=C",
        "LANG =C",
        "LANG=C\rOTHER=3",
        "X=\0",
        "X=`program`",
        "export LANG=C",
        "LANG=--help",
    ] {
        assert!(inspect(Locale, text).is_err(), "{text:?}");
    }
    for text in [
        "KEYMAP=fr\nFONT=abc",
        "KEYMAP=de\n# added",
        "KEYMAP=de\nFONT=abc",
        "KEYMAP=de\nX=1",
        "KEYMAP='de'\n",
        "KEYMAP=de\nKEYMAP_TOGGLE=en",
    ] {
        assert!(
            validate_change(Console, Some("KEYMAP=us\n"), Some(text)).is_err(),
            "{text:?}"
        );
    }
    for s in [
        "",
        "-v",
        "../x",
        "x/y",
        "k..l",
        "@raw",
        ".file",
        "foo/bar",
        "evil\r",
        "x\nY=y",
        "a*b",
        "a%b",
        "\u{202e}a",
    ] {
        assert!(render("FONT=lat9\n", Font, Some(s)).is_err(), "{s:?}");
    }
    assert_eq!(inspect(Console, "X=1\nX=2"), Err(Issue::Duplicate));
}

#[test]
fn locale_aliases_are_closed_and_modifier_preserving() {
    assert_eq!(
        render(
            "LANG=ca_ES.utf8@valencia",
            Language,
            Some("ca_ES.UTF-8@valencia")
        ),
        Err(Issue::Unchanged)
    );
    assert!(!Keymap.is_choice(Some("kbd.utf8"), "kbd.UTF-8"));
    let language = resources::languages(
        "C\nC.utf8\nPOSIX\nca_ES.utf8@valencia\nde_DE.utf8\nde_DE.UTF-8\n../trap\n",
        "tool",
    )
    .unwrap();
    assert_eq!(
        language.names,
        [
            "C",
            "C.UTF-8",
            "POSIX",
            "ca_ES.UTF-8@valencia",
            "de_DE.UTF-8"
        ]
    );
    assert_ne!(
        language.revision,
        resources::languages("C\n", "tool").unwrap().revision
    );
    assert!(resources::languages("de_DE.utf8\n", "tool").is_err());
}

#[test]
fn no_paths_are_supplied_to_a_console_and_each_setting_needs_a_safe_inverse() {
    let dir = Temp::new();
    dir.put("keymaps/pc/us.map.gz");
    dir.put("keymaps/pc/de.map");
    dir.put("keymaps/pc/foo.inc");
    let data = dir.put("consolefonts/ter-v16b.psf.gz");
    dir.put("consolefonts/lat9.psfu");
    dir.put("consolefonts/partialfonts/lat.psf");
    dir.put("consolefonts/readme.txt");
    let ctx = dir.console();
    assert_eq!(ctx.choices(Language), Vec::<String>::new());
    assert_eq!(ctx.choices(Keymap), ["de", "us"]);
    assert_eq!(ctx.choices(Font), ["lat9", "ter-v16b"]);
    let a = Some("KEYMAP='us'\nFONT=ter-v16b\n");
    let b = Some("KEYMAP='de'\nFONT=ter-v16b\n");
    assert_eq!(ctx.check(a, b, Operation::Save), Ok(Keymap));
    assert_eq!(ctx.check(b, a, Operation::Undo), Ok(Keymap));
    let c = Some("FONT=ter-v16b\n");
    assert_eq!(ctx.check(a, c, Operation::Save), Ok(Keymap));
    assert_eq!(ctx.check(c, a, Operation::Save), Err(Issue::Unrelated));
    assert_eq!(ctx.check(c, a, Operation::Undo), Ok(Keymap));
    assert_eq!(
        ctx.check(
            Some("KEYMAP=no-such\n"),
            Some("KEYMAP=us\n"),
            Operation::Save
        ),
        Err(Issue::NotInstalled)
    );
    assert!(
        ctx.check(None, Some("KEYMAP=us\n"), Operation::Save)
            .is_ok()
    );
    assert!(
        ctx.check(Some("KEYMAP=us\n"), None, Operation::Save)
            .is_err()
    );
    assert!(
        ctx.check(Some("KEYMAP=us\n"), None, Operation::Undo)
            .is_ok()
    );
    let old = ctx.version(None);
    fs::rename(&data, dir.0.join("obsolete")).unwrap();
    dir.put("consolefonts/ter-v16b.psf.gz");
    assert_ne!(old, dir.console().version(None));
}

#[test]
fn ambiguous_names_and_missing_domains_are_isolated() {
    let dir = Temp::new();
    let file = dir.put("keymaps/pc/us.map");
    dir.put("keymaps/other/us.map.gz");
    let known = dir.put("keymaps/pc/de.map");
    let link = known.with_file_name("other.map.gz");
    symlink(&file, link).unwrap();
    let ctx = dir.console();
    assert!(ctx.choices(Font).is_empty());
    assert_eq!(ctx.choices(Keymap), ["de"]);
    assert_eq!(ctx.available(Font, None), Err(Issue::Unavailable));
    assert!(
        ctx.check(
            Some("FONT=custom\n"),
            Some("FONT=custom\nKEYMAP=de\n"),
            Operation::Save
        )
        .is_ok()
    );
    fs::set_permissions(known, fs::Permissions::from_mode(0o666)).unwrap();
    assert!(dir.console().choices(Keymap).is_empty());
    symlink(
        dir.0.join("usr/share/kbd/keymaps"),
        dir.0.join("usr/share/kbd/consolefonts"),
    )
    .unwrap();
    assert!(dir.console().choices(Font).is_empty());
}
