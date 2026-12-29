//! Private, synthetic environment.d files. Never read a real user profile,
//! manager environment, password store, DNS server or proxy endpoint.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
};

fn fixture(raw: Option<&str>) -> (SocketWorkspace, PathBuf) {
    let home = SocketWorkspace::new().unwrap();
    let path = home.join("60-niridesk-proxy.conf");
    if let Some(text) = raw {
        fs::write(&path, text).unwrap()
    }
    (home, path)
}

#[test]
fn saved_proxy_probe_distinguishes_absent_empty_denied_and_conflicting_files() {
    let home = SocketWorkspace::new().unwrap();
    let dir = home.join("environment.d");
    let file = dir.join("60-niridesk-proxy.conf");
    let read = || ProxyProfile::read_saved_at(home.path());
    assert!(read().unwrap().is_none());
    assert!(!dir.exists());
    fs::create_dir(&dir).unwrap();
    assert!(read().unwrap().is_none());
    fs::write(&file, "").unwrap();
    assert!(!read().unwrap().unwrap().enabled);
    fs::write(&file, "http_proxy=http://example.invalid:8000\n").unwrap();
    assert!(read().unwrap().unwrap().enabled);
    fs::write(
        &file,
        "http_proxy=http://example.invalid:8000\nHTTP_PROXY=\n",
    )
    .unwrap();
    assert!(matches!(read(), Err(SystemOpsError::Validation(_))));
    fs::write(&file, "no assignment here\n").unwrap();
    assert!(matches!(read(), Err(SystemOpsError::Validation(_))));
    fs::write(
        &file,
        vec![b'#'; crate::net_advanced::environment_file::LIMIT + 1],
    )
    .unwrap();
    assert!(read().is_err());
    let saved = home.join("unrelated");
    fs::rename(&file, &saved).unwrap();
    std::os::unix::fs::symlink(&saved, &file).unwrap();
    assert!(matches!(read(), Err(SystemOpsError::PermissionDenied(_))));
    assert!(file.is_symlink());
    assert!(!dir.join(".niridesk-history").exists());
}

#[test]
fn bypass_only_change_never_activates_missing_http_alias_or_edits_other_values() {
    let raw = "# local\r\nHTTP_PROXY = 'HTTP://proxy.invalid:0080/'\r\nhttps_proxy=\nOTHER=keep\nno_proxy=localhost, 127.0.0.1";
    let (_home, path) = fixture(Some(raw));
    let source = ProxyProfile::at(&path).unwrap();
    assert!(source.has_single_alias());
    let mut cfg = source.config().clone();
    cfg.no_proxy = "localhost,192.0.2.1".into();
    let review = source.review(&cfg).unwrap();
    assert_eq!(review.changed(), &["no_proxy"]);
    assert!(review.added().is_empty() && review.removed().is_empty());
    assert!(review.has_single_alias());
    let next = review.commit().unwrap();
    let expected = raw.replace("localhost, 127.0.0.1", "localhost,192.0.2.1");
    assert_eq!(fs::read_to_string(&path).unwrap(), expected);
    assert_eq!(next.review_undo().unwrap().changed(), &["no_proxy"]);
    next.undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
}

#[test]
fn editing_one_sided_keys_preserves_the_selected_scope_and_updates_both_only_if_present() {
    for key in MANAGED {
        let bypass = key.eq_ignore_ascii_case("no_proxy");
        let old = if bypass {
            "localhost"
        } else {
            "http://before.invalid:8000"
        };
        let mut raw = format!("{key}={old}\n");
        if bypass {
            raw.push_str("all_proxy=socks5://before.invalid:8000\n")
        }
        let (_home, path) = fixture(Some(&raw));
        let source = ProxyProfile::at(&path).unwrap();
        let mut cfg = source.config().clone();
        let field = match key.to_ascii_lowercase().as_str() {
            "http_proxy" => &mut cfg.http_proxy,
            "https_proxy" => &mut cfg.https_proxy,
            "all_proxy" => &mut cfg.all_proxy,
            "no_proxy" => &mut cfg.no_proxy,
            _ => unreachable!(),
        };
        let new = if bypass {
            "192.0.2.8"
        } else {
            "https://after.invalid:9443"
        };
        *field = new.into();
        let plan = source.review(&cfg).unwrap();
        assert_eq!(plan.changed(), &[*key]);
        assert!(plan.added().is_empty() && plan.removed().is_empty());
        plan.commit().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), raw.replace(old, new));
    }
    let (_home, path) = fixture(Some(
        "ALL_PROXY=http://p.invalid:88\nall_proxy=http://p.invalid:88\n",
    ));
    let source = ProxyProfile::at(&path).unwrap();
    let mut cfg = source.config().clone();
    cfg.all_proxy = "http://new.invalid:99".into();
    let plan = source.review(&cfg).unwrap();
    assert_eq!(plan.changed(), &["ALL_PROXY", "all_proxy"]);
    assert!(!plan.has_single_alias());
    plan.commit().unwrap();
}

#[test]
fn first_creation_reports_the_exact_scope_and_undo_deletes_only_the_new_file() {
    let (_home, path) = fixture(None);
    let source = ProxyProfile::at(&path).unwrap();
    let cfg = SystemProxyConfig {
        enabled: true,
        http_proxy: "http://synthetic:sample@demo.invalid:8900".into(),
        no_proxy: "*".into(),
        ..Default::default()
    };
    let plan = source.review(&cfg).unwrap();
    assert!(
        plan.creates_file() && plan.enabled() && plan.involves_credentials() && plan.bypasses_all()
    );
    assert_eq!(
        plan.added(),
        &["HTTP_PROXY", "http_proxy", "NO_PROXY", "no_proxy"]
    );
    let shown = format!("{cfg:?}");
    for marker in ["synthetic", "sample", "demo.invalid", "8900", "*"] {
        assert!(!shown.contains(marker))
    }
    assert!(!path.exists());
    let after = plan.commit().unwrap();
    let undo = after.review_undo().unwrap();
    assert!(undo.removes_file() && undo.involves_credentials() && !undo.enabled());
    assert_eq!(
        undo.removed(),
        &["HTTP_PROXY", "http_proxy", "NO_PROXY", "no_proxy"]
    );
    undo.commit().unwrap();
    assert!(!path.exists());
}

#[test]
fn unchanged_handwritten_values_keep_file_identity_permissions_and_history() {
    for raw in [
        "",
        "HTTP_PROXY=http://p.invalid:0080\n",
        "NO_PROXY=localhost\n",
        "HTTP_PROXY=\n",
    ] {
        let (_home, path) = fixture(Some(raw));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let before = fs::metadata(&path).unwrap();
        let profile = ProxyProfile::at(&path).unwrap();
        let plan = profile.review(profile.config()).unwrap();
        assert!(plan.unchanged());
        let after = plan.commit().unwrap();
        assert!(!after.can_undo());
        assert_eq!(fs::metadata(&path).unwrap().ino(), before.ino());
        assert_eq!(fs::metadata(&path).unwrap().mode(), before.mode());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw)
    }
}

#[test]
fn disable_removes_only_reviewed_keys_and_stale_revisions_cannot_save_undo_or_pass_as_noops() {
    let raw = "# retained\nX=personal\nhttps_proxy=http://p.invalid:80\nNO_PROXY=localhost\n";
    let (_home, path) = fixture(Some(raw));
    let source = ProxyProfile::at(&path).unwrap();
    let plan = source.review(&Default::default()).unwrap();
    assert_eq!(plan.removed(), &["https_proxy", "NO_PROXY"]);
    assert!(!plan.removes_file());
    let stale = source.review(source.config()).unwrap();
    let after = plan.commit().unwrap();
    assert!(stale.commit().is_err());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# retained\nX=personal\n"
    );
    let undo = after.review_undo().unwrap();
    let save = after.review(source.config()).unwrap();
    fs::write(&path, "X=external\n").unwrap();
    assert!(undo.commit().is_err() && save.commit().is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), "X=external\n");
}

#[test]
fn ambiguous_aliases_never_grant_overwrite_authority() {
    for raw in [
        "Http_Proxy=http://custom.invalid:90\n",
        "NO_PROXY=localhost\nno_proxy=other.invalid\n",
    ] {
        let (_home, path) = fixture(Some(raw));
        assert!(ProxyProfile::at(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    }
}
