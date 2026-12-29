//! Exact effect previews for startup fragments. Tests include raw-editor
//! changes that must never appear as a reversible one-line structured edit.

use super::{Edit, Field::*, Group, Issue, startup::preview};

#[test]
fn file_creation_and_removal_are_symmetric() {
    let vm = Group::VirtualMemory;
    let edit = Edit::new(vm, [(MapCount, "262144")]).unwrap();
    let (desired, delta) = preview(vm, None, None, Some(&edit)).unwrap();
    assert_eq!(desired.as_deref(), Some("vm.max_map_count = 262144\n"));
    assert_eq!(delta.len(), 1);
    assert_eq!(delta[0].before, None);
    assert_eq!(delta[0].after.as_deref(), Some("262144"));
    let (absent, delta) = preview(vm, desired.as_deref(), Some(None), None).unwrap();
    assert!(absent.is_none());
    assert_eq!(delta[0].before.as_deref(), Some("262144"));
    assert_eq!(delta[0].after, None);
    let (empty, _) = preview(vm, desired.as_deref(), Some(Some("")), None).unwrap();
    assert_eq!(empty.as_deref(), Some(""));
}

#[test]
fn mixed_custom_values_and_new_rule_remain_explainable() {
    let group = Group::VirtualMemory;
    let old = "# memo\r\nvm.max_map_count = 98765\r\nvm.vfs_cache_pressure=27";
    let edit = Edit::new(group, [(Swappiness, "10"), (MapCount, "65530")]).unwrap();
    let (text, changes) = preview(group, Some(old), None, Some(&edit)).unwrap();
    assert_eq!(
        text.as_deref(),
        Some(
            "# memo\r\nvm.max_map_count = 65530\r\nvm.vfs_cache_pressure=27\r\nvm.swappiness = 10"
        )
    );
    assert_eq!(changes.len(), 2);
    assert_eq!(
        preview(group, text.as_deref(), Some(Some(old)), None)
            .unwrap()
            .0
            .as_deref(),
        Some(old)
    );
    assert_eq!(
        preview(group, text.as_deref(), None, Some(&edit)),
        Err(Issue::NoChange)
    );
}

#[test]
fn raw_edits_with_unreviewed_text_are_kept_in_the_raw_editor() {
    let vm = Group::VirtualMemory;
    let current = Some("vm.swappiness = 10\n");
    for old in [
        Some("# removed\nvm.swappiness = 42\n"),
        Some("vm.swappiness=42\n"),
        Some("vm.swappiness = 10\n# note"),
        Some("kernel.core_pattern=1\n"),
    ] {
        assert_eq!(
            preview(vm, current, Some(old), None),
            Err(Issue::Unsupported)
        );
    }
    assert_eq!(
        preview(
            vm,
            Some("# unknown\nvm.swappiness = 10\n"),
            Some(None),
            None
        ),
        Err(Issue::Unsupported)
    );
    assert_eq!(preview(vm, current, None, None), Err(Issue::NoUndo));
}

#[test]
fn transparent_hugepages_presets_have_two_independent_parameters() {
    for (mode, defrag) in [
        ("madvise", "defer+madvise"),
        ("never", "never"),
        ("always", "madvise"),
    ] {
        let group = Group::HugePages;
        let edit = Edit::new(group, [(Enabled, mode), (Defrag, defrag)]).unwrap();
        let (desired, changes) = preview(group, None, None, Some(&edit)).unwrap();
        let text = desired.unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(
            text,
            format!(
                "w- {} - - - - {mode}\nw- {} - - - - {defrag}\n",
                Enabled.node(),
                Defrag.node()
            )
        );
        assert!(preview(Group::VirtualMemory, None, None, Some(&edit)).is_err());
    }
}

#[test]
fn untrusted_or_unparseable_policies_cannot_be_replaced_by_a_preset() {
    let vm = Group::VirtualMemory;
    let edit = Edit::new(vm, [(Swappiness, "0")]).unwrap();
    for body in [
        "a=b",
        "vm.swappiness=201",
        "vm.swappiness=1\nvm.swappiness=2",
        "vm.swappiness=100\u{202e}",
        "-vm.max_map_count = 65530",
    ] {
        assert_eq!(
            preview(vm, Some(body), None, Some(&edit)),
            Err(Issue::Unsupported)
        );
    }
}
