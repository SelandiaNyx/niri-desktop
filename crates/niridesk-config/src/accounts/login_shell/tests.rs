//! Synthetic public account data only. Exercise identity, superseded
//! confirmations, same-path executable swaps and one verified inverse.

use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const PASSWD: &str = "service:x:220:999::/var/lib/app:/usr/bin/nologin\n\
    alex:x:2012:2030:Alex:/home/alex:/bin/sh\n\
    casey:x:2013:2030::/home/casey:/usr/bin/fish\n";
const GROUPS: &str = "local:x:2030:\nwheel:x:998:alex\nshadow:x:991:\n";
const SHELLS: &str = "/bin/sh\n/bin/sh\n/usr/bin/fish\n/usr/bin/bash\n/usr/bin/false\n\
    /usr/bin/nologin\n/usr/bin/python\n/usr/bin/pwsh\n/bin/sh -x\n/etc/bash\n";
const NSS: &str = "passwd: files systemd\ngroup: files [SUCCESS=merge] systemd\n";

fn catalog(passwd: &str) -> LoginShellCatalog {
    LoginShellCatalog::parse(2012, passwd, GROUPS, "", SHELLS, NSS).unwrap()
}

#[test]
fn only_a_registered_interactive_local_user_can_prepare_a_change() {
    let local = catalog(PASSWD);
    assert_eq!(local.account().username, "alex");
    assert_eq!(local.private_group_id(), Some(991));
    assert_eq!(
        local.shells().collect::<Vec<_>>(),
        ["/bin/sh", "/usr/bin/bash", "/usr/bin/fish", "/usr/bin/pwsh"]
    );
    for path in [
        "",
        "/bin/sh",
        "/bin/fish",
        "/bin/sh -x",
        "/usr/bin/python",
        "/usr/bin/nologin",
        "/usr/bin/false",
        "/tmp/bash",
        "/bin/../usr/bin/bash",
        "/bin//bash",
        "/bin/rbash",
        "/etc/bash",
        "/bin/\u{2066}fish",
        "--help",
    ] {
        assert!(local.prepare(path).is_err(), "{path}");
    }
    for uid in [0, 1, 220, 1000, 2030, u32::MAX] {
        assert!(LoginShellCatalog::parse(uid, PASSWD, GROUPS, "", SHELLS, NSS).is_err());
    }
    for passwd in [
        PASSWD.replace("/bin/sh", "/usr/bin/false"),
        PASSWD.replace("/bin/sh", "/usr/bin/python"),
        PASSWD.replace("2013:", "2012:"),
        PASSWD.replace("service:x:", "service:legacy:"),
    ] {
        assert!(LoginShellCatalog::parse(2012, &passwd, GROUPS, "", SHELLS, NSS).is_err());
    }
}

#[test]
fn request_rejects_unknown_operations_target_identity_and_extra_arguments() {
    let local = catalog(PASSWD);
    let req = local.prepare("/usr/bin/fish").unwrap();
    let wire = req.arguments();
    let parsed = LoginShellRequest::parse(&wire).unwrap();
    assert_eq!(parsed.validate(&local), Ok(()));
    assert!(LoginShellRequest::parse(&wire[..6]).is_none());
    let mut extra = wire.to_vec();
    extra.push("--help".into());
    assert!(LoginShellRequest::parse(&extra).is_none());
    for (index, value) in [
        (0, "membership-v1"),
        (1, "root"),
        (1, "casey"),
        (1, "-evil"),
        (2, "0"),
        (2, "02012"),
        (2, "2013"),
        (3, "0"),
        (3, "2077"),
        (4, "/bin/bash"),
        (5, "/bin/sh"),
        (5, "/usr/bin/bash"),
        (5, "/bin/false"),
        (6, "invalid"),
    ] {
        let mut tampered = wire.clone();
        tampered[index] = value.into();
        if let Some(parsed) = LoginShellRequest::parse(&tampered) {
            assert!(parsed.validate(&local).is_err(), "{value}");
        }
    }
}

#[test]
fn only_an_exact_shell_delta_permits_a_fresh_inverse() {
    let before = catalog(PASSWD);
    let request = before.prepare("/usr/bin/fish").unwrap();
    let changed = PASSWD.replace("/bin/sh", "/usr/bin/fish");
    let after = catalog(&changed);
    assert_eq!(request.verify(&before, &after), Ok(()));
    assert!(request.verify(&before, &before).is_err());
    assert!(request.validate(&after).is_err());
    let inverse = after.prepare(request.previous()).unwrap();
    assert_eq!(inverse.verify(&after, &before), Ok(()));
    for unrelated in [
        changed.replace("Alex", "Alexandra"),
        changed.replace("/home/alex", "/home/new"),
        changed.replace("2013:", "2014:"),
        changed.replace("service:", "other:"),
        changed.replace("alex:", "alexander:"),
        changed.replace("/var/lib/app", "/var/lib/new"),
    ] {
        let changed = catalog(&unrelated);
        assert!(request.verify(&before, &changed).is_err());
        assert!(inverse.validate(&changed).is_err());
    }
}

#[test]
fn trusted_file_versions_and_both_programs_are_rechecked() {
    let base = std::env::temp_dir().join(format!("nd-local-{}", proof::new_nonce().unwrap()));
    fs::create_dir(&base).unwrap();
    fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
    let dir = Directory::open(&base, niridesk_fs::effective_uid()).unwrap();
    let read = |change: &str| {
        LoginShellCatalog::read_from(&dir, 2012, |s| {
            Some(if s == change {
                "changed".into()
            } else {
                "native".into()
            })
        })
        .unwrap()
    };
    for (name, content) in [
        ("passwd", PASSWD),
        ("group", GROUPS),
        ("login.defs", ""),
        ("shells", SHELLS),
        ("nsswitch.conf", NSS),
    ] {
        fs::write(base.join(name), content).unwrap();
    }
    let before = read("");
    let request = before.prepare("/usr/bin/fish").unwrap();
    assert!(request.validate(&read("")).is_ok());
    for path in ["/bin/sh", "/usr/bin/fish"] {
        assert!(request.validate(&read(path)).is_err());
    }
    assert!(
        catalog(PASSWD)
            .prepare("/usr/bin/fish")
            .unwrap()
            .validate(&before)
            .is_err()
    );
    fs::write(
        base.join("passwd"),
        PASSWD.replace("/bin/sh", "/usr/bin/fish"),
    )
    .unwrap();
    let after = read("");
    assert!(request.verify(&before, &after).is_ok());
    let inverse = after.prepare("/bin/sh").unwrap();
    fs::write(base.join("replacement"), SHELLS).unwrap();
    fs::rename(base.join("replacement"), base.join("shells")).unwrap();
    assert!(inverse.validate(&read("")).is_err());
    assert!(request.verify(&before, &read("")).is_err());
    fs::remove_dir_all(base).unwrap();
}
