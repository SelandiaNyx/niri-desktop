//! Isolated file and interference tests for both Studio cards. No real XDG
//! configuration, credential, network, service or external command access.
use super::*;
use crate::arch_mirrors_bundle::{UserEnvEntry, load_user_env_vars_at, save_user_env_vars_at};
use crate::net_advanced::{
    SystemProxyConfig, apply_system_proxy_config_at, probe_system_proxy_config_at,
};
use std::os::unix::fs::{PermissionsExt, symlink};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let base = crate::fs_safe::private_runtime_or_temp_dir("env-profile-test").unwrap();
        let path = base.join(format!(
            "{}-{}-x ' & % $ \\",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
    fn file(&self, kind: Kind) -> PathBuf {
        self.0.join("environment.d").join(kind.leaf())
    }
    fn open(&self, kind: Kind) -> Snapshot {
        Snapshot::at(kind, &self.file(kind)).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn proxy() -> SystemProxyConfig {
    SystemProxyConfig {
        enabled: true,
        http_proxy: "http://127.0.0.1:8765".into(),
        ..Default::default()
    }
}

fn entry(key: &str, value: &str) -> UserEnvEntry {
    UserEnvEntry {
        key: key.into(),
        value: value.into(),
    }
}

#[test]
fn private_recovery_survives_reopen_and_reverses_create_update_delete() {
    let f = Fixture::new();
    let path = f.file(Kind::Proxy);
    let initial = f.open(Kind::Proxy);
    assert!(!path.parent().unwrap().exists());
    assert!(!initial.can_undo());
    apply_system_proxy_config_at(&path, &proxy()).unwrap();
    let loaded = f.open(Kind::Proxy);
    assert!(loaded.can_undo());
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    let id = loaded.parent.unwrap();
    let record = loaded.history.join(loaded.record_name(id));
    assert_eq!(fs::metadata(&record).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(&loaded.history).unwrap().mode() & 0o777, 0o700);
    assert!(!fs::read_to_string(&record).unwrap().contains("8765"));
    let reverted = loaded.undo().unwrap();
    assert!(!reverted.can_undo() && !path.exists());
    assert!(loaded.undo().is_err());
    let raw = "# keep me\r\nMANUAL='unaltered'\r\nHTTP_PROXY=http://localhost:8080\n";
    fs::write(&path, raw).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
    apply_system_proxy_config_at(&path, &proxy()).unwrap();
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .starts_with("# keep me\r\nMANUAL='unaltered'\r\n")
    );
    f.open(Kind::Proxy).undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o640);
    apply_system_proxy_config_at(&path, &Default::default()).unwrap();
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "# keep me\r\nMANUAL='unaltered'\r\n"
    );
    assert!(!probe_system_proxy_config_at(&path).enabled);
    f.open(Kind::Proxy).undo().unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), raw);
}

#[test]
fn changes_are_scoped_and_handwritten_values_survive_other_edits() {
    let f = Fixture::new();
    let p = f.file(Kind::Proxy);
    let e = f.file(Kind::Variables);
    apply_system_proxy_config_at(&p, &proxy()).unwrap();
    let raw =
        "# personal\r\nlower=keep\r\nEMPTY=\nHTTP_PROXY=http://localhost:9191\nEDITOR = 'vim'\n";
    fs::write(&e, raw).unwrap();
    let mut list = load_user_env_vars_at(&e).unwrap();
    assert_eq!(list, vec![entry("EDITOR", "vim")]);
    list.push(entry("BROWSER", "firefox"));
    save_user_env_vars_at(&e, &list).unwrap();
    let expected = format!("{raw}BROWSER=firefox\n");
    assert_eq!(fs::read_to_string(&e).unwrap(), expected);
    assert!(save_user_env_vars_at(&e, &[entry("NO_PROXY", "localhost")]).is_err());
    assert!(save_user_env_vars_at(&e, &[entry("EMPTY", "changed")]).is_err());
    assert!(save_user_env_vars_at(&p, &list).is_err());
    assert!(apply_system_proxy_config_at(&e, &proxy()).is_err());
    f.open(Kind::Proxy).undo().unwrap();
    assert!(!p.exists());
    assert_eq!(fs::read_to_string(&e).unwrap(), expected);
    f.open(Kind::Variables).undo().unwrap();
    assert_eq!(fs::read_to_string(&e).unwrap(), raw);
}

#[test]
fn stale_snapshots_permission_changes_and_other_writers_cannot_win() {
    let f = Fixture::new();
    let p = f.file(Kind::Variables);
    let one = f
        .open(Kind::Variables)
        .save(Some("TEST=1\n".into()))
        .unwrap();
    let two = one.save(Some("TEST=2\n".into())).unwrap();
    assert!(one.undo().is_err());
    assert!(one.save(None).is_err());
    let dir = DirectoryLock::acquire(open_dir(&two.folder).unwrap()).unwrap();
    assert!(two.undo().is_err());
    drop(dir);
    fs::set_permissions(&p, fs::Permissions::from_mode(0o640)).unwrap();
    assert!(two.undo().is_err());
    fs::write(&p, "MANUAL=3\n").unwrap();
    assert!(!f.open(Kind::Variables).can_undo());
    assert!(two.save(None).is_err());
    assert_eq!(fs::read_to_string(&p).unwrap(), "MANUAL=3\n");
}

#[test]
fn colliding_proxy_aliases_multiline_and_unreadable_records_fail_closed() {
    let f = Fixture::new();
    let p = f.file(Kind::Proxy);
    fs::create_dir(p.parent().unwrap()).unwrap();
    for raw in [
        "HTTP_PROXY=http://localhost:80\nhttp_proxy=http://localhost:81\n",
        "HTTP_PROXY=http://localhost:80\nHTTP_PROXY=\n",
        "CUSTOM='first\nHTTP_PROXY=http://localhost:80\nlast'\n",
        "CUSTOM=first\\\nHTTP_PROXY=http://localhost:80\n",
        "HTTP_PROXY=\0bad\n",
    ] {
        fs::write(&p, raw).unwrap();
        assert!(apply_system_proxy_config_at(&p, &Default::default()).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), raw);
    }
    fs::write(&p, [0xff]).unwrap();
    assert!(apply_system_proxy_config_at(&p, &proxy()).is_err());
    fs::write(&p, "# old\n").unwrap();
    symlink(&f.0, p.parent().unwrap().join(".niridesk-history")).unwrap();
    assert!(apply_system_proxy_config_at(&p, &proxy()).is_err());
    assert_eq!(fs::read_to_string(&p).unwrap(), "# old\n");
}

#[test]
fn changed_directory_unsafe_links_and_record_replacement_are_rejected() {
    let f = Fixture::new();
    let p = f.file(Kind::Variables);
    let saved = f
        .open(Kind::Variables)
        .save(Some("TEST=1\n".into()))
        .unwrap();
    let history = saved.history.join(saved.record_name(saved.parent.unwrap()));
    fs::write(&history, "{}").unwrap();
    assert!(saved.undo().is_err());
    let other = f.0.join("alias");
    fs::hard_link(&p, &other).unwrap();
    assert!(Snapshot::at(Kind::Variables, &p).is_err());
    fs::remove_file(&other).unwrap();
    fs::rename(&saved.folder, &other).unwrap();
    fs::create_dir(&saved.folder).unwrap();
    fs::write(&p, "TEST=1\n").unwrap();
    fs::set_permissions(&p, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(saved.save(None).is_err());
    fs::remove_file(&p).unwrap();
    symlink(other.join(Kind::Variables.leaf()), &p).unwrap();
    assert!(Snapshot::at(Kind::Variables, &p).is_err());
    assert_eq!(
        fs::read_to_string(other.join(Kind::Variables.leaf())).unwrap(),
        "TEST=1\n"
    );
}

#[test]
fn raw_editor_and_card_share_undo_for_empty_and_missing_files() {
    let f = Fixture::new();
    let path = f.file(Kind::Variables);
    let absent = f.open(Kind::Variables);
    assert_eq!(absent.path(), path);
    assert!(!absent.exists() && absent.undo_text().is_none());
    let empty = absent.save(Some(String::new())).unwrap();
    assert!(empty.exists() && empty.text().is_empty());
    assert_eq!(empty.undo_text(), Some(None));
    assert!(!empty.undo().unwrap().exists());
    let empty = f.open(Kind::Variables).save(Some(String::new())).unwrap();
    save_user_env_vars_at(&path, &[entry("EDITOR", "vim")]).unwrap();
    let card_write = f.open(Kind::Variables);
    assert_eq!(card_write.undo_text(), Some(Some("")));
    assert!(empty.undo().is_err());
    let reverted = card_write.undo().unwrap();
    assert!(reverted.exists() && reverted.text().is_empty());
    assert!(!reverted.can_undo());
    let removed = reverted.save(None).unwrap();
    assert!(!removed.exists());
    assert_eq!(removed.undo_text(), Some(Some("")));
    assert!(removed.undo().unwrap().exists());
}

#[test]
fn raw_edits_validate_syntax_reserved_keys_and_unrelated_lines() {
    let f = Fixture::new();
    let p = f.file(Kind::Proxy);
    fs::create_dir(p.parent().unwrap()).unwrap();
    let original = "# Keep\nMANUAL=1\nHTTP_PROXY=http://localhost:80\n";
    fs::write(&p, original).unwrap();
    let snapshot = f.open(Kind::Proxy);
    for denied in [
        None,
        Some("HTTP_PROXY=http://localhost:80\n"),
        Some("MANUAL=2\nHTTP_PROXY=http://localhost:80\n"),
        Some("MANUAL=1\nHTTP_PROXY=bad\n"),
        Some("MANUAL=1\nhttp_proxy=http://localhost:81\nHTTP_PROXY=http://localhost:82\n"),
        Some("MANUAL=1\nHTTP_PROXY=http://localhost:81\nBAD LINE\n"),
        Some("MANUAL=1\nHTTP_PROXY=http://localhost:81\u{202e}\n"),
    ] {
        assert!(snapshot.validate_proposed(denied).is_err());
        assert!(snapshot.save(denied.map(str::to_owned)).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), original);
    }
    assert!(
        snapshot
            .validate_proposed(Some(&original.replace(":80", ":81")))
            .is_ok()
    );
    assert!(
        snapshot
            .validate_proposed(Some(&"#".repeat(LIMIT + 1)))
            .is_err()
    );
    assert_eq!(fs::read_to_string(&p).unwrap(), original);
    assert!(!snapshot.history.exists());
    let ok = snapshot.save(Some(original.replace(":80", ":81"))).unwrap();
    assert_eq!(ok.undo_text(), Some(Some(original)));
    assert_eq!(
        probe_system_proxy_config_at(&p).http_proxy,
        "http://localhost:81"
    );
    let e = f.file(Kind::Variables);
    let raw = "HTTP_PROXY=http://localhost:8080\nEDITOR=nvim\nEMPTY=\n";
    fs::write(&e, raw).unwrap();
    let snapshot = f.open(Kind::Variables);
    for denied in [
        raw.replace("8080", "8081"),
        raw.replace("EMPTY=", "EMPTY=overwritten"),
        format!("{raw}no_proxy=localhost\n"),
        format!("{raw}EDITOR=other\n"),
        format!("{raw}INVALID VALUE\n"),
        format!("{raw}NEW='broken\n"),
    ] {
        assert!(snapshot.save(Some(denied)).is_err());
    }
    assert!(snapshot.save(None).is_err());
    assert_eq!(fs::read_to_string(&e).unwrap(), raw);
    let accepted = snapshot.save(Some(raw.replace("nvim", "vim"))).unwrap();
    assert_eq!(accepted.undo().unwrap().text(), raw);
    assert_eq!(ok.undo().unwrap().text(), original);
}

#[test]
fn old_list_preserves_hand_edits_and_failed_validation_hides_sensitive_text() {
    let f = Fixture::new();
    let e = f.file(Kind::Variables);
    save_user_env_vars_at(&e, &[entry("EDITOR", "nano")]).unwrap();
    let edited = format!("{}MANUAL=keep\n", fs::read_to_string(&e).unwrap());
    fs::write(&e, &edited).unwrap();
    save_user_env_vars_at(&e, &[entry("EDITOR", "vim")]).unwrap();
    assert!(
        fs::read_to_string(&e)
            .unwrap()
            .ends_with("EDITOR=vim\nMANUAL=keep\n")
    );
    let key = "fixture-password";
    for url in [
        format!("http://user:{key}@localhost"),
        format!("{key}://host:1234"),
    ] {
        let err = crate::net_advanced::validate_proxy_url(&url).unwrap_err();
        assert!(!err.to_string().contains(key));
    }
    assert!(
        crate::arch_mirrors_bundle::render_user_env_conf(&[entry("NO_PROXY", "localhost")])
            .is_err()
    );
}

#[test]
fn altered_history_blocks_save_and_undo_even_after_an_identical_file_reappears() {
    let f = Fixture::new();
    let one = f
        .open(Kind::Variables)
        .save(Some("EDITOR=vim\n".into()))
        .unwrap();
    let two = one.save(Some("EDITOR=nano\n".into())).unwrap();
    let file = two.history.join(two.record_name(two.parent.unwrap()));
    let changed = fs::read_to_string(&file)
        .unwrap()
        .replace("EDITOR=vim", "EDITOR=external");
    fs::write(&file, &changed).unwrap();
    assert!(two.undo().is_err());
    assert!(two.save(Some("EDITOR=other\n".into())).is_err());
    assert!(!f.open(Kind::Variables).can_undo());
    assert_eq!(fs::read_to_string(&file).unwrap(), changed);
    assert_eq!(fs::read_to_string(two.path()).unwrap(), "EDITOR=nano\n");
}
