//! Owner, fallback ordering, mode and symlink regression tests for all three endpoints.
//! Isolate fixtures under the process's private directory. Never edit process-wide XDG variables.

use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> io::Result<Self> {
        let base = crate::private_runtime_or_temp_dir("")?;
        let path = base.join(format!("socket-test-{label}-{}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn socket_dir_privacy_invariants_reject_unsafe_paths_and_modes() -> io::Result<()> {
    let uid = real_uid();
    let tmp = Fixture::new("privacy")?;

    // Path shape checks: reject relative, `/tmp`, `/var/tmp`, and `..` traversal.
    for bad in [
        "relative/dir",
        ".",
        "/tmp",
        "/tmp/custom-xdg",
        "/var/tmp/custom-xdg",
        "/run/user/1000/../1001",
    ] {
        assert!(
            !is_non_tmp_abs_clean(Path::new(bad)),
            "expected reject for {bad}"
        );
    }
    assert!(is_non_tmp_abs_clean(Path::new("/run/user/1000")));
    assert!(is_non_tmp_abs_clean(Path::new("/tmpx/private")));

    // Env resolution rejects unsafe candidates and fails closed when all candidates are invalid.
    let bad = Locations {
        uid,
        runtime: Some("rel/rt".into()),
        run_user: "/tmp/fake-run-user".into(),
        state: Some("/tmp/state".into()),
        home: Some("/var/tmp/home".into()),
    };
    let err = bad.resolve(DEFAULT_SOCKET_NAME, "niridesk-shell", || {
        Some("/run/user/1000/../../tmp/pw".into())
    });
    assert!(matches!(err, Err(e) if e.kind() == io::ErrorKind::NotFound));

    // Directory metadata checks: strict `0700` vs non-writable base `0755`, symlinks, files.
    let d700 = tmp.0.join("d700");
    let d755 = tmp.0.join("d755");
    let d775 = tmp.0.join("d775");
    let d777 = tmp.0.join("d777");
    for (p, mode) in [
        (&d700, 0o700),
        (&d755, 0o755),
        (&d775, 0o775),
        (&d777, 0o777),
    ] {
        fs::create_dir(p)?;
        fs::set_permissions(p, fs::Permissions::from_mode(mode))?;
    }
    let link = tmp.0.join("link-to-700");
    symlink(&d700, &link)?;
    let reg = tmp.0.join("regular");
    fs::write(&reg, b"x")?;
    fs::set_permissions(&reg, fs::Permissions::from_mode(0o700))?;

    assert!(has_safe_dir_metadata(&d700, uid, true));
    assert!(!has_safe_dir_metadata(&d755, uid, true));
    assert!(has_safe_dir_metadata(&d755, uid, false));
    assert!(!has_safe_dir_metadata(&d775, uid, false));
    assert!(!has_safe_dir_metadata(&d777, uid, false));
    assert!(!has_safe_dir_metadata(&link, uid, false));
    assert!(!has_safe_dir_metadata(&reg, uid, true));

    // Nested socket dir check: missing leaf OK, `0700` leaf OK, `0755` leaf or symlink rejected.
    let base = tmp.0.join("state-base");
    fs::create_dir(&base)?;
    fs::set_permissions(&base, fs::Permissions::from_mode(0o755))?;
    assert!(is_safe_nested_socket_dir(
        &base,
        &["niridesk-wallpaperd"],
        uid
    ));

    let leaf = base.join("niridesk-wallpaperd");
    fs::create_dir(&leaf)?;
    fs::set_permissions(&leaf, fs::Permissions::from_mode(0o755))?;
    assert!(!is_safe_nested_socket_dir(
        &base,
        &["niridesk-wallpaperd"],
        uid
    ));
    fs::set_permissions(&leaf, fs::Permissions::from_mode(0o700))?;
    assert!(is_safe_nested_socket_dir(
        &base,
        &["niridesk-wallpaperd"],
        uid
    ));

    let sym_base = tmp.0.join("sym-state");
    fs::create_dir(&sym_base)?;
    fs::set_permissions(&sym_base, fs::Permissions::from_mode(0o700))?;
    symlink(&leaf, sym_base.join("niridesk-wallpaperd"))?;
    assert!(!is_safe_nested_socket_dir(
        &sym_base,
        &["niridesk-wallpaperd"],
        uid
    ));
    Ok(())
}

#[test]
fn every_endpoint_falls_back_only_to_owned_locations() -> io::Result<()> {
    let tmp = Fixture::new("ordering")?;
    let mut paths = Locations {
        uid: real_uid(),
        runtime: Some(tmp.0.join("runtime")),
        run_user: tmp.0.join("run-user"),
        state: Some(tmp.0.join("state")),
        home: Some(tmp.0.join("home")),
    };
    for name in ["runtime", "run-user", "state", "home", "passwd"] {
        crate::ensure_owned_private_dir(&tmp.0.join(name))?;
    }
    let check = |paths: &Locations, base: &str, is_state: bool| {
        for (file, leaf) in [
            (DEFAULT_SOCKET_NAME, "niridesk-shell"),
            (DEFAULT_STAGE_SOCKET_FILENAME, "niridesk-stage"),
            (DEFAULT_WALLPAPER_SOCKET_FILENAME, "niridesk-wallpaperd"),
        ] {
            let mut expected = tmp.0.join(base);
            if is_state {
                expected.push(leaf);
            }
            let actual = paths
                .resolve(file, leaf, || {
                    assert!(base.starts_with("passwd/"), "unexpected NSS lookup");
                    Some(tmp.0.join("passwd"))
                })
                .unwrap();
            assert_eq!(actual, expected.join(file));
        }
    };
    check(&paths, "runtime", false);
    for bad in [
        "relative/dir",
        "/run/user/../tmp",
        "/run/user/1000\n",
        "/tmp",
        "/var/tmp",
        "/",
    ] {
        paths.runtime = Some(bad.into());
        check(&paths, "run-user", false);
    }
    paths.runtime = Some(tmp.0.join("runtime"));
    fs::set_permissions(tmp.0.join("runtime"), fs::Permissions::from_mode(0o755))?;
    check(&paths, "run-user", false);
    fs::set_permissions(&paths.run_user, fs::Permissions::from_mode(0o777))?;
    check(&paths, "state", true);
    paths.state = None;
    check(&paths, "home/.local/state", true);
    paths.home = None;
    check(&paths, "passwd/.local/state", true);
    paths.uid = paths.uid.wrapping_add(1);
    assert!(
        paths
            .resolve(DEFAULT_STAGE_SOCKET_FILENAME, "niridesk-stage", || None)
            .is_err()
    );
    assert!(!default_stage_socket_path().starts_with("/tmp"));
    Ok(())
}
