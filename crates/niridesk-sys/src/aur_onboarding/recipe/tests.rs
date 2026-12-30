//! Synthetic helper trees only. Never fetch or execute a PKGBUILD in the tests.

use super::*;

fn fixture() -> TempStageDir {
    let tree = create_unique_stage_dir("recipe-fixture").unwrap();
    std::fs::write(
        tree.0.join("PKGBUILD"),
        "pkgname=paru-bin\n# $HOME ' % & \\\n",
    )
    .unwrap();
    std::fs::write(tree.0.join(".SRCINFO"), "\tpkgname = paru-bin\n").unwrap();
    std::fs::create_dir(tree.0.join(".git")).unwrap();
    tree
}

#[test]
fn exactly_the_reviewed_bytes_are_staged_and_git_metadata_never_is() {
    let input = fixture();
    let recipe = inspect(&input.0, AurHelperChoice::ParuBin).unwrap();
    assert_eq!(recipe.files().len(), 2);
    assert_eq!(recipe.files().next().unwrap().0, "PKGBUILD");
    let visible: Vec<_> = recipe
        .files()
        .map(|(a, b)| (a.to_owned(), b.to_owned()))
        .collect();
    std::fs::write(input.0.join("PKGBUILD"), "changed").unwrap();
    drop(input);
    let staged = recipe.stage().unwrap();
    assert!(!staged.0.join(".git").exists());
    for (name, body) in visible {
        assert_eq!(std::fs::read_to_string(staged.0.join(name)).unwrap(), body);
    }
    let path = staged.0.clone();
    drop(staged);
    assert!(!path.exists());
}

#[test]
fn mismatched_names_links_control_sequences_and_hidden_contents_are_not_accepted() {
    let input = fixture();
    assert!(inspect(&input.0, AurHelperChoice::YayBin).is_err());
    let ignored = input.0.join("extra");
    std::os::unix::fs::symlink("PKGBUILD", &ignored).unwrap();
    assert!(inspect(&input.0, AurHelperChoice::ParuBin).is_err());
    std::fs::remove_file(&ignored).unwrap();
    std::fs::create_dir(&ignored).unwrap();
    assert!(inspect(&input.0, AurHelperChoice::ParuBin).is_err());
    std::fs::remove_dir(&ignored).unwrap();
    for contents in [
        "abc\u{202e}",
        "bad\rtext",
        "bad\x1b[1m",
        "bad\0text",
        &"x".repeat(MAX_RECIPE_BYTES + 1),
    ] {
        std::fs::write(&ignored, contents).unwrap();
        assert!(inspect(&input.0, AurHelperChoice::ParuBin).is_err());
    }
}

#[test]
fn git_fetch_is_fixed_and_interactive_install_is_not_part_of_download() {
    for choice in [AurHelperChoice::ParuBin, AurHelperChoice::YayBin] {
        let argv = clone_args(choice);
        assert!(argv.ends_with(&["--", choice.aur_git_url(), "source"]));
        assert!(argv.contains(&"core.hooksPath=/dev/null"));
        assert!(argv.contains(&"http.followRedirects=false"));
        assert!(argv.contains(&"--no-recurse-submodules"));
        assert!(
            argv.iter()
                .all(|a| !a.contains("makepkg") && !a.contains("sudo") && !a.contains("-Sy"))
        );
    }
}

#[test]
fn downloaded_checkout_is_inspected_on_a_pinned_output_directory() {
    let stage = create_unique_stage_dir("review-root").unwrap();
    let source = stage.0.join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("PKGBUILD"), "pkgname=paru-bin\n").unwrap();
    std::fs::write(source.join(".SRCINFO"), "pkgname = paru-bin\n").unwrap();
    let pin = stage.output_directory("source").unwrap();
    std::fs::rename(&source, stage.0.join("old")).unwrap();
    std::os::unix::fs::symlink("old", &source).unwrap();
    assert!(stage.output_directory("source").is_err());
    let root = PathBuf::from(format!("/proc/self/fd/{}", pin.as_raw_fd()));
    assert_eq!(
        inspect(&root, AurHelperChoice::ParuBin)
            .unwrap()
            .files()
            .len(),
        2
    );
}
