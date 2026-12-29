//! Generated-menu examples only. Paths are text, never followed. No
//! commands, probing of a real boot filesystem or echoing boot arguments.

use super::*;

const ENTRIES: &str = r#"
menuentry '自定义系统' --class gnu-linux --class os $menuentry_id_option 'linux-main-aabb' {
  linux /vmlinuz-linux root=secret other=private
  initrd /initramfs-linux.img
}
submenu '高级选项' $menuentry_id_option 'advanced-aabb' {
  menuentry '重复标题' --id='linux-lts-aabb' {
      linuxefi /vmlinuz-linux-lts private=secret
  }
  menuentry '重复标题' --id 'linux-zen-aabb' {
      linux /vmlinuz-linux-zen root=secret
  }
}
menuentry 'Other OS' --id other {
  chainloader /EFI/other.efi
}
"#;

fn header(selector: &str) -> String {
    format!(
        "if [ -s $prefix/grubenv ]; then\n  load_env\nfi\nif [ \"$next_entry\" ]; then\n  set default=\"$next_entry\"\nelse\n  set default=\"{selector}\"\nfi\n{ENTRIES}"
    )
}
fn block(text: &str) -> Option<Env> {
    let mut data = format!("# GRUB Environment Block\n{text}\n");
    data.extend(std::iter::repeat_n('#', 1024 - data.len()));
    env(&data)
}

#[test]
fn only_exact_menu_paths_disambiguate_same_title_and_kernel_prefixes() {
    for (literal, expected) in [
        ("0", Some(0)),
        ("1>0", Some(1)),
        ("advanced-aabb>linux-lts-aabb", Some(1)),
        ("高级选项>linux-zen-aabb", Some(2)),
        ("other", Some(3)),
        ("linux-lts-aabb", None),
        ("高级选项>重复标题", None),
        ("linux", None),
        ("1", None),
        ("9", None),
    ] {
        let result = parse(&header(literal), Some(Env::default()));
        assert_eq!(result.entries.len(), 4);
        assert_eq!(
            result.entries.iter().position(|e| e.is_default),
            expected,
            "{literal}"
        );
        assert_eq!(result.entries[1].id, "advanced-aabb>linux-lts-aabb");
        assert_eq!(
            result.entries[1].vmlinuz_path,
            Path::new("/vmlinuz-linux-lts")
        );
        assert!(result.entries[3].vmlinuz_path.as_os_str().is_empty());
        assert!(!format!("{:?}", result.entries).contains("secret"));
    }
}

#[test]
fn next_entry_is_distinct_from_saved_and_unreadable_is_not_absent() {
    let text = header("$saved_entry");
    let result = parse(&text, block("saved_entry=advanced-aabb>linux-zen-aabb"));
    assert_eq!(result.selection, GrubSelection::Saved);
    assert!(result.entries[2].is_default);
    let once = parse(
        &text,
        block("saved_entry=other\nnext_entry=linux-main-aabb"),
    );
    assert_eq!(once.selection, GrubSelection::OneShot);
    assert!(once.entries[0].is_default);
    for bad in [
        "next_entry=unknown",
        "saved_entry=other\nprev_saved_entry=0",
        "saved_entry=other\nsaved_entry=0",
        "saved_entry=1>1\\",
    ] {
        assert_eq!(parse(&text, block(bad)).selection, GrubSelection::Unknown);
    }
    assert!(env("# GRUB Environment Block\nsaved_entry=0").is_none());
    assert_eq!(parse(&header("0"), None).selection, GrubSelection::Unknown);
}

#[test]
fn hostile_or_incomplete_scripts_never_resolve_unknown_selection() {
    for edited in [
        header("0").replace("自定义系统", "a\u{202e}b"),
        header("0").replace("自定义系统", "a\u{1b}b"),
        header("0").replace("menuentry", "menuentry '"),
        header("0").replace("load_env", "load_env -f other"),
        header("$(echo 0)"),
        format!("{}set default=1\n", header("0")),
        format!("{}submenu 'incomplete' {{\n", header("0")),
        header("linux-main-aabb").replace("--id other", "--id linux-main-aabb"),
    ] {
        assert_eq!(
            parse(&edited, Some(Env::default())).selection,
            GrubSelection::Unknown
        );
    }
    assert!(linux_path("/../fake").is_none());
    assert!(linux_path("$custom/vmlinuz").is_none());
}

#[test]
fn generated_guards_and_external_includes_cannot_invent_a_choice() {
    let template = header("0").replace(
        "if [ \"$next_entry\" ]; then",
        r#"if [ "${env_block}" ] ; then
  set env_block="(${root})${env_block}"
  export env_block
  load_env -f "${env_block}"
fi
if [ "${next_entry}" ] ; then"#,
    );
    let valid = parse(&template, block(""));
    assert_eq!(valid.selection, GrubSelection::Menu);
    assert!(valid.entries[0].is_default);
    assert_eq!(
        parse(&template, block("env_block=unknown")).selection,
        GrubSelection::Unknown
    );
    let mut with_custom = template.clone();
    with_custom.push_str("if [ -f ${config_directory}/custom.cfg ]; then\nsource ${config_directory}/custom.cfg\nfi\n");
    assert_eq!(
        parse_in(&with_custom, block(""), true).selection,
        GrubSelection::Menu
    );
    for raw in [
        with_custom,
        template.replace(
            "if [ \"${next_entry}\" ] ; then",
            "if [ \"$unknown\" ] ; then",
        ),
        format!("{template}source /external.conf\n"),
        format!("if [ \"$custom\" ]; then\nset default=0\nfi\n{ENTRIES}"),
        format!("if [ \"$custom\" ]; then set default=0; fi\n{ENTRIES}"),
        format!("set env_block=/other\n{template}"),
        format!("set default=0\nunset default\n{ENTRIES}"),
    ] {
        assert_eq!(parse(&raw, block("")).selection, GrubSelection::Unknown);
    }
}
