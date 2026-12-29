//! Temporary installation images and pure syntax tests. No login session,
//! service manager, system bus or hardware access.

use super::*;
use crate::{
    SystemTarget,
    proof::{self, Operation},
};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};

const CUSTOM: &str = "# 保留\r\n[Login]\r\nHandlePowerKey=lock\r\n\tHandleLidSwitch\t =\t suspend \t\r\nHandleLidSwitchDocked=ignore\r\nIdleAction=lock";
const FRAGMENT: &str = "etc/systemd/logind.conf.d/50-niridesk-power.conf";

#[test]
fn edits_only_the_selected_action_and_preserves_unrelated_lines() {
    let target = SystemTarget::LoginPower;
    let candidate = render(Some(CUSTOM), Key::Lid, Action::Hibernate).unwrap();
    assert_eq!(candidate, CUSTOM.replace("suspend", "hibernate"));
    assert!(target.validate(Some(CUSTOM), Some(&candidate)).is_ok());
    assert!(target.validate(Some(&candidate), Some(CUSTOM)).is_ok());
    for wrong in [
        candidate.replace("PowerKey=lock", "PowerKey=ignore"),
        candidate.replace("IdleAction=lock", "IdleAction=poweroff"),
        candidate.replace("Docked=ignore", "Docked=poweroff"),
        candidate.replace("保留", "修改"),
        candidate.replace("hibernate", "factory-reset"),
        candidate.replace("\r\n", "\n"),
        candidate.clone() + "\r\nKillUserProcesses=yes",
        CUSTOM.to_owned(),
    ] {
        assert!(target.validate(Some(CUSTOM), Some(&wrong)).is_err());
    }
    for key in [Key::LongPress, Key::Docked, Key::External] {
        assert!(render(None, key, Action::Ignore).is_err());
    }
    for action in [
        Action::FactoryReset,
        Action::Reboot,
        Action::Halt,
        Action::Kexec,
    ] {
        assert!(render(None, Key::Power, action).is_err());
    }
}

#[test]
fn creation_is_one_canonical_field_and_undo_requires_the_correct_direction() {
    let ctx = Context::default();
    for old in [
        None,
        Some(""),
        Some("# retained"),
        Some("[Login]\r\nIdleAction=lock\r\n"),
    ] {
        for key in Key::EDITABLE {
            for action in Action::EDITABLE {
                let new = render(old, key, action).unwrap();
                assert_eq!(ctx.check(old, Some(&new), Operation::Save), Ok(key));
                assert_eq!(ctx.check(Some(&new), old, Operation::Undo), Ok(key));
                assert!(ctx.check(Some(&new), old, Operation::Save).is_err());
                assert!(ctx.check(old, Some(&new), Operation::Undo).is_err());
                assert!(new.starts_with(old.unwrap_or("# NiriDesk Studio\n[Login]\n")));
                assert!(new.contains(&format!("{}={}", key.name(), action.value())));
            }
        }
    }
}

#[test]
fn unsupported_fields_are_observable_but_never_an_undo_capability() {
    for value in [
        "sleep",
        "reboot",
        "halt",
        "hybrid-sleep",
        "suspend-then-hibernate",
        "secure-attention-key",
        "factory-reset",
    ] {
        let text = format!("[Login]\nHandlePowerKey={value}\n");
        assert_eq!(
            inspect(Some(&text))
                .unwrap()
                .get(Key::Power)
                .unwrap()
                .value(),
            value
        );
        assert!(render(Some(&text), Key::Power, Action::Ignore).is_err());
        assert!(render(Some(&text), Key::Lid, Action::Lock).is_ok());
    }
    for text in [
        "HandlePowerKey=lock",
        "[login]\nHandlePowerKey=lock",
        "[Login]\n[Login]\n",
        "[Login]\nHandleLidSwitch=lock\nHandleLidSwitch=ignore",
        "[Login]\nHandlePowerKey=ignore # inline",
        "[Login]\nHandlePowerKey=",
        "[Login]\nHandlepowerkey=suspend",
        "[Login]\nHandleLidSwitch=maybe",
        "[Login]\nIdleAction=lock\\\nHandlePowerKey=lock",
        "# hidden\\",
        "[Login]\n.include /another.conf",
        "[Login]\n# password=1",
        "[Login]\rX=y",
    ] {
        assert!(inspect(Some(text)).is_err(), "{text:?}");
    }
}

struct Tree(PathBuf);
impl Tree {
    fn new() -> Self {
        let root = std::env::temp_dir().join(proof::new_nonce().unwrap());
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir_all(root.join("etc/systemd")).unwrap();
        Self(root)
    }

    fn write(&self, rel: &str, body: &str) -> PathBuf {
        let path = self.0.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, body).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        path
    }

    fn inspect(&self) -> std::io::Result<Context> {
        let uid = niridesk_fs::effective_uid();
        let gid = rustix::process::getegid().as_raw();
        let etc = niridesk_fs::transaction::Directory::open(&self.0.join("etc"), uid)?;
        let file = read_public(&etc, gid)?;
        Context::inspect(&self.0, uid, gid, file.as_ref())
    }
}
impl Drop for Tree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn first_main_file_then_lexical_drop_ins_with_per_key_shadowing() {
    let tree = Tree::new();
    let local = inspect(Some(CUSTOM)).unwrap();
    tree.write(
        "usr/lib/systemd/logind.conf",
        "[Login]\nHandlePowerKeyLongPress=halt\n",
    );
    tree.write(
        "usr/local/lib/systemd/logind.conf",
        "[Login]\nHandlePowerKeyLongPress=suspend\n",
    );
    tree.write(
        "run/systemd/logind.conf",
        "[Login]\nHandlePowerKeyLongPress=poweroff\n",
    );
    tree.write(
        "etc/systemd/logind.conf",
        "[Login]\nHandlePowerKeyLongPress=ignore\n",
    );
    tree.write(
        "etc/systemd/logind.conf.d/10-local.conf",
        "[Login]\nHandleLidSwitch=hibernate\n",
    );
    tree.write(
        "run/systemd/logind.conf.d/60-override.conf",
        "[Login]\nHandlePowerKey=lock\n",
    );
    tree.write(
        "usr/lib/systemd/logind.conf.d/60-override.conf",
        "[Login]\nHandleLidSwitch=suspend\n",
    );
    tree.write(
        "usr/lib/systemd/logind.conf.d/70-vendor.conf",
        "[Login]\nHandleLidSwitchExternalPower=lock\n",
    );
    tree.write(FRAGMENT, CUSTOM);
    let ctx = tree.inspect().unwrap();
    for (key, value) in [
        (Key::LongPress, Action::Ignore),
        (Key::Power, Action::Lock),
        (Key::Lid, Action::Suspend),
        (Key::Docked, Action::Ignore),
        (Key::External, Action::Lock),
    ] {
        assert_eq!(ctx.configured(local, key), Some(value));
    }
    assert_eq!(ctx.editable(local, Key::Power), Err(Issue::Overridden));
    assert_eq!(ctx.editable(local, Key::Lid), Ok(()));
    let previous = ctx.version(None);
    tree.write(
        "etc/systemd/logind.conf.d/10-local.conf",
        "[Login]\nHandleLidSwitch=lock\n",
    );
    assert_ne!(tree.inspect().unwrap().version(None), previous);
    tree.write(
        "usr/lib/systemd/logind.conf.d/50-niridesk-power.conf",
        CUSTOM,
    );
    assert!(tree.inspect().is_err());
}

#[test]
fn aliased_private_ambiguous_and_over_budget_trees_are_closed() {
    for rel in [
        FRAGMENT,
        "etc/systemd/logind.conf",
        "run/systemd/logind.conf.d/05-other.conf",
    ] {
        let tree = Tree::new();
        let path = tree.write(rel, CUSTOM);
        assert!(tree.inspect().is_ok());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(tree.inspect().is_err());
        tree.write(rel, "# token=hidden");
        assert!(tree.inspect().is_err());
        tree.write(rel, CUSTOM);
        fs::hard_link(&path, tree.0.join("other")).unwrap();
        assert!(tree.inspect().is_err());
        fs::remove_file(&path).unwrap();
        symlink(tree.0.join("other"), &path).unwrap();
        assert!(tree.inspect().is_err());
    }
    let tree = Tree::new();
    for i in 0..65 {
        tree.write(&format!("etc/systemd/logind.conf.d/{i}.conf"), CUSTOM);
    }
    assert!(tree.inspect().is_err());
}
