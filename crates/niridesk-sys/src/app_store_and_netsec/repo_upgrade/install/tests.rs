//! Hermetic pacman plans. No host database, network, package writes or Polkit prompts.
//! Inputs match the five literal tab-separated fields of the read-only print format.

use super::*;

const FIRST: &str = "extra\tmyapp\t1:2.0-3\t19963\taaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n";
const SECOND: &str =
    "core\tlibdep\t1.1-2\t15\tbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\n";

fn selection() -> Selection {
    Selection::new(Some("extra"), &["myapp".to_owned()]).unwrap()
}

fn plan(records: &str) -> Result<InstallPlan, PackageError> {
    parse_plan(selection(), "/usr/bin/pacman".into(), "base\n", records)
}

#[test]
fn explicit_targets_are_pinned_and_dependencies_stay_automatic() {
    let preview = plan(&format!("{SECOND}{FIRST}")).unwrap();
    let reordered = plan(&format!("{FIRST}{SECOND}")).unwrap();
    assert_eq!(preview.targets().len(), 2);
    assert_eq!(preview.archive_bytes(), 19978);
    assert!(preview.targets()[0].requested);
    assert!(!preview.targets()[1].requested);
    assert_eq!(selection().arguments(), ["extra/myapp"]);
    assert_eq!(
        preview.confirmed_args(&reordered).unwrap(),
        [
            "/usr/bin/pacman",
            "-S",
            "--needed",
            "--noconfirm",
            "--",
            "extra/myapp=1:2.0-3"
        ]
    );
    assert!(SIMULATE.contains(&"-Sp"));
    assert!(UPGRADES.contains(&"-Sup"));
    assert_eq!(SIMULATE.last(), Some(&"--"));
    assert_eq!(INSTALLED.last(), Some(&"--"));
}

#[test]
fn curated_selections_deduplicate_and_pin_each_requested_package() {
    let selection =
        Selection::new(None, &["myapp".into(), "libdep".into(), "myapp".into()]).unwrap();
    assert_eq!(selection.arguments(), ["libdep", "myapp"]);
    let preview = parse_plan(
        selection,
        "/usr/bin/pacman".into(),
        "base\n",
        &format!("{FIRST}{SECOND}"),
    )
    .unwrap();
    assert_eq!(
        &preview.confirmed_args(&preview).unwrap()[5..],
        ["core/libdep=1.1-2", "extra/myapp=1:2.0-3"]
    );
}

#[test]
fn recheck_catches_archive_source_version_size_and_dependency_drift() {
    let records = format!("{FIRST}{SECOND}");
    let preview = plan(&records).unwrap();
    for text in [
        FIRST.to_owned(),
        records.replace("core", "testing"),
        records.replace("aaaa", "bbbb"),
        records.replace("19963", "19960"),
        records.replace("1:2", "1:3"),
        records.replace("libdep", "libdep-git"),
    ] {
        assert_eq!(
            preview.confirmed_args(&plan(&text).unwrap()),
            Err(PackageError::Changed)
        );
    }
    let mut switched = preview.clone();
    switched.executable = "/bin/pacman".into();
    assert_eq!(
        preview.confirmed_args(&switched),
        Err(PackageError::Changed)
    );
}

#[test]
fn provider_group_reinstallation_and_implicit_upgrades_are_blocked() {
    for text in [
        "",
        SECOND,
        &FIRST.replace("extra", "other"),
        &FIRST.replace("myapp", "provider"),
    ] {
        assert_eq!(plan(text), Err(PackageError::Changed));
    }
    assert_eq!(
        selection().check_installed("base\nmyapp\n"),
        Err(PackageError::AlreadyInstalled)
    );
    assert_eq!(selection().check_installed(""), Err(PackageError::Blocked));
    assert_eq!(selection().check_installed("myapp-git\n"), Ok(()));
    assert_eq!(
        parse_plan(
            selection(),
            "/usr/bin/pacman".into(),
            "base\nlibdep\n",
            &format!("{FIRST}{SECOND}")
        ),
        Err(PackageError::NeedsUpgrade)
    );
}

#[test]
fn untrusted_selections_and_invalid_print_format_never_become_argv() {
    for repo in [
        "",
        "bad/repo",
        "-Sy",
        ".",
        "extra\n",
        "extra=",
        "a b",
        "a\u{202e}",
    ] {
        assert_eq!(
            Selection::new(Some(repo), &["myapp".into()]),
            Err(PackageError::Invalid)
        );
    }
    for name in [
        "-Sy",
        "foo<2",
        "bad\n",
        "../path",
        "extra/myapp",
        "x\u{200b}",
    ] {
        assert_eq!(
            Selection::new(None, &[name.into()]),
            Err(PackageError::Invalid)
        );
    }
    for text in [
        format!("{FIRST}{FIRST}"),
        FIRST.replace("extra", "--"),
        FIRST.replace("extra", "x/y"),
        FIRST.replace("1:2", "x>2"),
        FIRST.replace("1:2", "\u{200b}"),
        FIRST.replace("1:2", "a b"),
        FIRST.replace("1:2", "x/2"),
        FIRST.replace("myapp", "-x"),
        FIRST.replace("19963", "+1"),
        FIRST.replace("aaaa", "zzz1"),
        FIRST.replace("aaaa", ""),
        FIRST.replace("aaaa", "aa\tb"),
        format!("{}{SECOND}", FIRST.replace("19963", &u64::MAX.to_string())),
    ] {
        assert_eq!(plan(&text), Err(PackageError::Blocked));
    }
    assert!(transaction::complete_records(FIRST.as_bytes().to_vec(), FIRST.len()).is_err());
    assert!(transaction::complete_records(b"valid prefix".to_vec(), MAX_OUTPUT).is_err());
    assert!(transaction::complete_records(vec![0xff, b'\n'], MAX_OUTPUT).is_err());
}

#[test]
fn unbounded_dependencies_are_rejected_even_when_all_rows_are_valid() {
    let mut records = FIRST.to_owned();
    for n in 0..MAX_TARGETS {
        records.push_str(&SECOND.replace("libdep", &format!("libdep{n}")));
    }
    assert_eq!(plan(&records), Err(PackageError::Blocked));
}

#[test]
fn bundles_install_only_missing_members_and_recompute_the_full_set_on_confirmation() {
    let mut selection = Selection::new(None, &["myapp".into(), "libdep".into()]).unwrap();
    selection.bundle = Some(selection.names.clone());
    selection.select_missing("libdep\n").unwrap();
    assert_eq!(selection.arguments(), ["myapp"]);
    let first = parse_plan(
        selection.clone(),
        "/usr/bin/pacman".into(),
        "libdep\n",
        FIRST,
    )
    .unwrap();
    assert_eq!(
        &first.confirmed_args(&first).unwrap()[5..],
        ["extra/myapp=1:2.0-3"]
    );

    // A previously satisfied member vanished during review. Even if it
    // reappears as an implicit dependency it must not be approved silently.
    selection.select_missing("base\n").unwrap();
    assert_eq!(selection.arguments(), ["libdep", "myapp"]);
    let changed = parse_plan(
        selection.clone(),
        "/usr/bin/pacman".into(),
        "base\n",
        &format!("{FIRST}{SECOND}"),
    )
    .unwrap();
    assert_eq!(first.confirmed_args(&changed), Err(PackageError::Changed));
    assert_eq!(
        selection.select_missing("libdep\nmyapp\n"),
        Err(PackageError::AlreadyInstalled)
    );
    for malformed in ["", "a b\n", "libdep\nlibdep\n", "base\n\n"] {
        assert_eq!(
            selection.select_missing(malformed),
            Err(PackageError::Blocked)
        );
    }
}
