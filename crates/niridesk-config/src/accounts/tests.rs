//! Local-only fixtures. No system accounts, real NSS lookups, shadows,
//! group management or subprocesses are used in these tests.

use super::*;

const PASSWD: &str =
    "alpha:x:1001:1001::/home/alpha:/bin/zsh\nbeta:x:1002:1002::/home/beta:/bin/sh\n";
const GROUP: &str = "alpha:x:1001:\nbeta:x:1002:\nwheel:x:998:alpha\ndocker:x:999:beta\n";
const NSS: &str = "passwd: files systemd\ngroup: files [SUCCESS=merge] systemd\n";
const SHELLS: &str = "/bin/zsh\n/bin/sh\n/usr/bin/nologin\n/bin/false\n";

fn parse(passwd: &str, group: &str) -> Result<LocalAccounts, AccountError> {
    LocalAccounts::parse(passwd, group, "UID_MIN 1000\nUID_MAX 60000\n", SHELLS, NSS)
}

#[test]
fn dynamic_and_disabled_service_accounts_are_never_human_members() {
    let extra = "daemon:x:984:1001::/home/service:/bin/sh\nhidden:x:1020:1002::/var/lib/tool:/bin/sh\n\
        dynamic:x:61210:1002::/home/dynamic:/bin/sh\nprelogin:x:60600:1002::/home/prelogin:/bin/sh\n\
        disabled:x:1030:1001::/home/disabled:/usr/bin/nologin\ninactive:x:1031:1001::/home/inactive:/bin/false\n\
        unknown:x:1032:1001::/home/unknown:/bin/unknown\nlocked:!:1033:1001::/home/locked:/bin/sh\n";
    let passwd = format!("{extra}{PASSWD}");
    let catalog =
        LocalAccounts::parse(&passwd, GROUP, "UID_MIN 1001\nUID_MAX 70000\n", SHELLS, NSS).unwrap();
    assert_eq!(catalog.users().len(), 2);
    assert_eq!(catalog.users()[0].username, "alpha");
    assert_eq!(catalog.users()[1].username, "beta");
    for name in [
        "daemon", "dynamic", "hidden", "disabled", "inactive", "locked", "unknown",
    ] {
        assert!(catalog.prepare(name, "docker", true).is_err());
    }
    let higher =
        LocalAccounts::parse(&passwd, GROUP, "UID_MIN 1002\nUID_MAX 1002\n", SHELLS, NSS).unwrap();
    assert_eq!(higher.users().len(), 1);
    assert_eq!(higher.users()[0].uid, 1002);
}

#[test]
fn duplicate_identity_nonlocal_or_ambiguous_policy_rejects_the_snapshot() {
    assert!(
        parse(
            &format!("{PASSWD}other:x:1001:1002::/home/other:/bin/sh\n"),
            GROUP
        )
        .is_err()
    );
    assert!(
        parse(
            &format!("{PASSWD}alpha:x:1010:1002::/home/alpha:/bin/sh\n"),
            GROUP
        )
        .is_err()
    );
    for extra in ["wheel:x:1200:\n", "alias:x:998:\n", "unknown:x:no:\n"] {
        assert!(parse(PASSWD, &format!("{GROUP}{extra}")).is_err());
    }
    for defs in [
        "UID_MIN 4000\nUID_MAX 1000",
        "SYS_UID_MAX 1100\nUID_MIN 1000",
        "UID_MIN evil",
        "UID_MIN 0",
        "UID_MIN 1000\nUID_MIN 2000",
    ] {
        assert!(LocalAccounts::parse(PASSWD, GROUP, defs, SHELLS, NSS).is_err());
    }
    for nss in [
        "passwd: ldap files\ngroup: files\n",
        "passwd: files\n",
        "passwd: files\ngroup: files [SUCCESS=continue] ldap\n",
    ] {
        assert!(LocalAccounts::parse(PASSWD, GROUP, "", SHELLS, nss).is_err());
    }
}

#[test]
fn guards_primary_membership_aliases_last_admin_and_missing_groups() {
    let users = parse(PASSWD, GROUP).unwrap();
    assert_eq!(
        users.membership("alpha", "wheel"),
        Ok(Membership::Supplementary)
    );
    assert_eq!(users.membership("beta", "wheel"), Ok(Membership::Absent));
    assert_eq!(
        users.check("alpha", "wheel", false),
        Err(AccountError::LastAdministrator)
    );
    assert_eq!(
        users.check("beta", "wheel", false),
        Err(AccountError::NoChange)
    );
    assert_eq!(
        users.check("alpha", "input", true),
        Err(AccountError::UnknownGroup)
    );
    let primary = parse(&PASSWD.replace("1001:1001", "1001:998"), GROUP).unwrap();
    assert_eq!(
        primary.membership("alpha", "wheel"),
        Ok(Membership::Primary)
    );
    assert_eq!(
        primary.check("alpha", "wheel", false),
        Err(AccountError::PrimaryGroup)
    );
    for user in [
        "-d",
        "root",
        "alpha ",
        "alpha\n",
        "\u{2066}alpha",
        "1001",
        "ALPHA",
    ] {
        assert!(users.prepare(user, "docker", true).is_err());
    }
}

#[test]
fn request_rejects_trailing_data_wrong_uid_gid_and_changed_target() {
    let before = parse(PASSWD, GROUP).unwrap();
    let request = before.prepare("beta", "wheel", true).unwrap();
    let args = request.arguments();
    assert!(MembershipRequest::parse(&args).is_some());
    for (i, value) in [
        (0, "v2"),
        (1, "delete"),
        (2, "-x"),
        (2, "root"),
        (3, "0"),
        (3, "1001"),
        (4, "1001"),
        (5, "root"),
        (5, "wheel "),
        (6, "0"),
        (6, "1001"),
        (7, "x"),
    ] {
        let mut changed = args.clone();
        changed[i] = value.into();
        if let Some(fake) = MembershipRequest::parse(&changed) {
            assert!(fake.validate(&before).is_err());
        }
    }
    let mut extra = args.to_vec();
    extra.push("--root".into());
    assert!(MembershipRequest::parse(&extra).is_none());
    assert!(MembershipRequest::parse(&args[..7]).is_none());
    let switched = parse(&PASSWD.replace("1002:1002", "1003:1002"), GROUP).unwrap();
    assert!(request.validate(&switched).is_err());
    let switched = parse(PASSWD, &GROUP.replace("998", "997")).unwrap();
    assert!(request.validate(&switched).is_err());
}

#[test]
fn success_requires_the_exact_delta_and_every_inverse_is_rechecked() {
    let before = parse(PASSWD, GROUP).unwrap();
    let change = before.prepare("beta", "wheel", true).unwrap();
    let updated = GROUP.replace("998:alpha", "998:alpha,beta");
    let after = parse(PASSWD, &updated).unwrap();
    assert_eq!(change.verify(&before, &after), Ok(()));
    assert!(change.verify(&before, &before).is_err());
    let side_effect = parse(PASSWD, &updated.replace("999:beta", "999:")).unwrap();
    assert!(change.verify(&before, &side_effect).is_err());
    let undo = after.prepare("beta", "wheel", false).unwrap();
    assert_eq!(undo.verify(&after, &before), Ok(()));
    assert!(undo.validate(&before).is_err());
}

#[test]
fn custom_uid_ranges_do_not_admit_system_or_mapped_service_ids() {
    for uid in [
        42, 998, 999, 60001, 60700, 61184, 65519, 65534, 65535, 524288, 2147352576,
    ] {
        let passwd = format!("service:x:{uid}:1001::/home/service:/bin/sh\n");
        let current = LocalAccounts::parse(
            &passwd,
            GROUP,
            "UID_MIN 100\nUID_MAX 2147483647",
            SHELLS,
            NSS,
        )
        .unwrap();
        assert!(current.users().is_empty(), "{uid}");
    }
    let outside = LocalAccounts::parse(
        "sam:x:74000:1001::/home/sam:/bin/sh\n",
        GROUP,
        "UID_MIN 70000\nUID_MAX 80000",
        SHELLS,
        NSS,
    )
    .unwrap();
    assert_eq!(outside.users().len(), 1);
}

#[test]
fn listed_service_and_non_login_shells_cannot_be_used_for_access() {
    for shell in [
        "/bin/sync",
        "/usr/sbin/nologin",
        "/bin/false",
        "/usr/bin/true",
        "/usr/bin/git-shell",
        "/usr/bin/rssh",
        "/bin/rbash",
        "/bin/scponly",
        "/usr/lib/sftp-server",
        "/usr/bin/../bin/sh",
    ] {
        let passwd = PASSWD.replace("/bin/sh", shell);
        let shells = format!("{SHELLS}{shell}\n");
        let current = LocalAccounts::parse(&passwd, GROUP, "", &shells, NSS).unwrap();
        assert!(current.user("beta").is_err(), "{shell}");
    }
    // A primary group is effective even when the explicit member list
    // omits the user. No add/remove operation is possible in either case.
    let current = parse(&PASSWD.replace("1002:1002", "1002:998"), GROUP).unwrap();
    assert_eq!(current.membership("beta", "wheel"), Ok(Membership::Primary));
    assert!(current.check("alpha", "wheel", false).is_ok());
    for add in [false, true] {
        assert_eq!(
            current.check("beta", "wheel", add),
            Err(AccountError::PrimaryGroup)
        );
    }
}
