//! Deterministic pacman transaction simulations. These tests never call a package manager
//! or disarm a dependency guard. Kernel metadata is read from a private fixture.

use super::*;
use crate::fs_safe::transaction::PrivateStage;
use crate::polkit::PkexecError;

fn plan(text: &str) -> Result<RemovalPlan, PackageError> {
    parse_preview(
        &["alpha".into(), "beta".into()],
        RemovalScope::Selected,
        PathBuf::from("/usr/bin/pacman"),
        text,
    )
}

const PREVIEW_OK: &str = "beta\t1:2.0-3\t777\nalpha\t1-1\t100\n";

#[test]
fn only_matching_plan_builds_non_recursive_backup_preserving_args() {
    let p = plan(PREVIEW_OK).unwrap();
    assert_eq!(p.installed_bytes(), 877);
    assert_eq!(p.targets()[0].name, "alpha");
    let same = plan("alpha\t1-1\t100\nbeta\t1:2.0-3\t777\n").unwrap();
    assert_eq!(
        p.confirmed_args(&same).unwrap(),
        [
            "/usr/bin/pacman",
            "-R",
            "--noconfirm",
            "--",
            "alpha",
            "beta"
        ]
    );
    for change in [
        PREVIEW_OK.replace("1-1", "1-2"),
        PREVIEW_OK.replace("777", "778"),
    ] {
        assert_eq!(
            p.confirmed_args(&plan(&change).unwrap()),
            Err(PackageError::Changed)
        );
    }
    let mut different = same;
    different.scope = RemovalScope::Orphans;
    assert_eq!(p.confirmed_args(&different), Err(PackageError::Changed));
    different.scope = RemovalScope::Selected;
    different.executable = PathBuf::from("/usr/bin/other");
    assert_eq!(p.confirmed_args(&different), Err(PackageError::Changed));
}

#[test]
fn no_expansion_duplicates_truncation_or_invalid_display_data() {
    for text in [
        "".to_owned(),
        "beta\t1\t1\n".to_owned(),
        PREVIEW_OK.replace("alpha", "beta"),
        PREVIEW_OK.replace("alpha", "other"),
        format!("{PREVIEW_OK}extra\t1\t1\n"),
        PREVIEW_OK.replace("777", "0\tsneaky"),
        PREVIEW_OK.replace("777", "-1"),
        PREVIEW_OK.replace("777", "18446744073709551615"),
        PREVIEW_OK.replace("1-1", "\u{202e}"),
        PREVIEW_OK.replace("1-1", ""),
        PREVIEW_OK.replace("1-1", "version\ninjected"),
        PREVIEW_OK.replace("1-1", "\x1b[0m"),
        PREVIEW_OK.replace("1-1", &"v".repeat(257)),
    ] {
        assert!(plan(&text).is_err(), "{text:?}");
    }
    let mut full = vec![b'x'; MAX_PREVIEW_BYTES];
    *full.last_mut().unwrap() = b'\n';
    assert!(decode_preview(full).is_err());
    assert!(decode_preview(b"alpha\t1\t7".to_vec()).is_err());
    assert!(decode_preview(vec![255, b'\n']).is_err());
    assert_eq!(
        decode_preview(PREVIEW_OK.as_bytes().to_vec()).unwrap(),
        PREVIEW_OK
    );
}

#[test]
fn orphan_filter_requires_every_selected_name() {
    let names = guarded_names(&["beta".into(), "alpha".into(), "beta".into()]).unwrap();
    assert_eq!(names, ["alpha", "beta"]);
    check_orphans(&names, "beta\nalpha\n").unwrap();
    for invalid in ["", "alpha\n", "alpha\nalpha\n", "alpha\nbeta\nextra\n"] {
        assert_eq!(check_orphans(&names, invalid), Err(PackageError::Changed));
    }
    assert_eq!(
        guarded_names(&["systemd".into()]),
        Err(PackageError::Protected)
    );
    assert_eq!(
        guarded_names(&["--nodeps".into()]),
        Err(PackageError::Invalid)
    );
    assert_eq!(guarded_names(&[]), Err(PackageError::Invalid));
    let too_many: Vec<_> = (0..129).map(|i| format!("pkg{i}")).collect();
    assert_eq!(guarded_names(&too_many), Err(PackageError::Invalid));
    assert!(guarded_names(&too_many[..128]).is_ok());
}

#[test]
fn discovered_kernel_is_protected_even_on_a_custom_distribution() {
    let dir = PrivateStage::in_runtime("package-kernel").unwrap();
    let path = dir.path().join("kernel-release");
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("pkgbase"), "custom-kernel\n").unwrap();
    assert_eq!(
        protect_kernels(&["custom-kernel".into()], dir.path()),
        Err(PackageError::Protected)
    );
    assert_eq!(
        protect_kernels(&["custom-kernel-docs".into()], dir.path()),
        Ok(())
    );
}

#[test]
fn failures_are_localizable_without_leaking_subprocess_output() {
    let message = ":: removing abc breaks dependency 'abc>=2' required by def";
    assert_eq!(
        blocked_reason(
            message.as_bytes(),
            b"error: failed to prepare transaction\n"
        ),
        PackageError::RequiredBy("def".into())
    );
    assert_eq!(
        blocked_reason(b"", message.as_bytes()),
        PackageError::RequiredBy("def".into())
    );
    assert_eq!(
        blocked_reason(b"", format!("{message}\u{202e}").as_bytes()),
        PackageError::Blocked
    );
    assert_eq!(
        blocked_reason(b"", b"error: missing"),
        PackageError::Blocked
    );
    assert_eq!(
        PackageError::from(PkexecError::from_exit(126, "")),
        PackageError::Cancelled
    );
    assert_eq!(
        PackageError::from(PkexecError::from_exit(127, "dismissed")),
        PackageError::Authorization
    );
    assert_eq!(
        PackageError::from(PkexecError::from_exit(1, "")),
        PackageError::Failed
    );
}

#[test]
fn a_checkbox_can_only_remove_entries_from_the_verified_selection() {
    let initial = plan(PREVIEW_OK).unwrap();
    for bad in [&[][..], &[true], &[false, false], &[true, true, true]] {
        assert_eq!(
            initial.clone().keep_selected(bad),
            Err(PackageError::Invalid)
        );
    }
    let subset = initial.clone().keep_selected(&[false, true]).unwrap();
    assert_eq!(subset.installed_bytes(), 777);
    assert_eq!(subset.targets(), &initial.targets()[1..]);
    assert_eq!(subset.confirmed_args(&initial), Err(PackageError::Changed));
    assert_eq!(
        subset.confirmed_args(&subset).unwrap(),
        ["/usr/bin/pacman", "-R", "--noconfirm", "--", "beta"]
    );
}

#[test]
fn orphan_selections_reject_ambiguous_names_before_probing() {
    for invalid in [
        "   ",
        "\t\n",
        "--noconfirm",
        "-Syu",
        "-r",
        "foo bar",
        "foo/bar",
        "foo\\bar",
        "foo$(id)",
        "foo\0bar",
        "foo\u{202e}bar",
        "foo:bar",
        "foo=1",
        "foo*",
        "包名",
        " pkg",
        "pkg\n",
        "pkg;rm -rf /",
    ] {
        assert_eq!(
            guarded_names(&[invalid.to_owned()]),
            Err(PackageError::Invalid)
        );
    }
    let names = guarded_names(
        &[
            "z-pkg",
            "a-pkg",
            "z-pkg",
            "lib32-gcc-libs",
            "g++",
            "foo_bar.1+git",
        ]
        .map(str::to_owned),
    )
    .unwrap();
    assert_eq!(
        names,
        ["a-pkg", "foo_bar.1+git", "g++", "lib32-gcc-libs", "z-pkg"]
    );
    let argv = build_polkit_uninstall_packages_args(&names).unwrap();
    assert_eq!(&argv[..4], &["pacman", "-R", "--noconfirm", "--"]);
    assert_eq!(&argv[4..], names);
}
