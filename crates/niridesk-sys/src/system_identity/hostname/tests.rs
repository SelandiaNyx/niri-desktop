//! Synthetic hostname, aliases and proc fixtures. No connection, real
//! hostname, aliases database, shell command or privilege is involved.
use super::*;
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt, symlink},
    path::PathBuf,
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "nd-host-{}",
            niridesk_config::proof::new_nonce().unwrap()
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fn inspect(&self, proposed: Option<&str>) -> Result<HostnameState, HostnameIssue> {
        evidence::observe(
            &self.0,
            &self.0.join("kernel"),
            self.0.metadata().unwrap().uid(),
            proposed,
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn managed_evidence_requires_exact_file_and_current_name() {
    let f = Fixture::new();
    f.write("kernel", "fallback\n");
    assert!(f.inspect(None).unwrap().saved().is_none());
    f.write("hostname", "prior.example\n");
    assert!(matches!(f.inspect(None), Err(Transient)));
    f.write("kernel", "prior.example\n");
    let old = f.inspect(None).unwrap();
    assert_eq!(old.saved(), Some("prior.example"));
    f.write("replacement", "prior.example\n");
    fs::rename(f.0.join("replacement"), f.0.join("hostname")).unwrap();
    assert!(f.inspect(None).unwrap() != old);
    for value in [
        "prior.example",
        "prior.example\r\n",
        "# custom\nprior.example\n",
        "prior.???\n",
        "prior.example\nalias\n",
        " prior.example\n",
        "prior.example.\n",
        "",
    ] {
        f.write("hostname", value);
        assert!(matches!(f.inspect(None), Err(Custom)));
        assert_eq!(fs::read_to_string(f.0.join("hostname")).unwrap(), value);
    }
}

#[test]
fn unsafe_links_modes_and_custom_attributes_stay_read_only() {
    let f = Fixture::new();
    f.write("kernel", "prior\n");
    let path = f.0.join("hostname");
    symlink("kernel", &path).unwrap();
    assert!(matches!(f.inspect(None), Err(Custom)));
    fs::remove_file(&path).unwrap();
    fs::hard_link(f.0.join("kernel"), &path).unwrap();
    assert!(matches!(f.inspect(None), Err(Custom)));
    fs::remove_file(&path).unwrap();
    f.write("hostname", "prior\n");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(f.inspect(None), Err(Custom)));
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    if rustix::fs::setxattr(&path, "user.fixture", b"x", rustix::fs::XattrFlags::CREATE).is_ok() {
        assert!(matches!(f.inspect(None), Err(Custom)));
    }
}

#[test]
fn aliases_are_compared_case_insensitively_without_dropping_ipv6_or_root_dots() {
    let f = Fixture::new();
    for key in ["kernel", "hostname"] {
        f.write(key, "prior\n");
    }
    let names = "127.0.1.1 prior.example PRIOR.\r\n::1 localhost New.Name New. # safe\n";
    f.write("hosts", names);
    assert!(f.inspect(Some("safe")).unwrap().has_host_mapping());
    assert!(matches!(f.inspect(Some("NEW")), Err(Alias)));
    assert_eq!(fs::read_to_string(f.0.join("hosts")).unwrap(), names);
    f.write("hosts", "not-an-address alias\n");
    assert!(matches!(f.inspect(Some("alias")), Err(AliasesUnavailable)));
    for invalid in [
        "127",
        "localhost",
        "LOCALHOST6",
        "IP6-loopback",
        "0",
        "a\n",
        "n?",
        "--no-ask-password",
        "a.b",
    ] {
        assert_eq!(validate_target(invalid), Err(Invalid));
    }
    assert_eq!(validate_target(" Node-A ").unwrap(), "Node-A");
}

#[test]
fn read_only_identity_retains_only_the_verified_live_display_name() {
    let f = Fixture::new();
    f.write("hostname", "# operator note\nmy-studio\n");
    f.write("kernel", "live-name\n");
    assert!(matches!(f.inspect(None), Err(Custom)));
    let path = f.0.join("kernel");
    assert_eq!(evidence::display_only(&path).as_deref(), Some("live-name"));
    for invalid in [
        "no-terminator",
        "second\nother\n",
        "fake\u{202e}name\n",
        "(none)\n",
        "",
    ] {
        f.write("kernel", invalid);
        assert!(evidence::display_only(&path).is_none());
    }
    fs::remove_file(&path).unwrap();
    symlink(f.0.join("hostname"), &path).unwrap();
    assert!(evidence::display_only(&path).is_none());
}
