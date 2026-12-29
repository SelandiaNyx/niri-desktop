//! Raw-editor parity for the two registry IDs. Reviews against fixture
//! paths can preflight the protocol but may never launch the administrator.

use super::*;
use niridesk_config::{
    SystemTarget as Target,
    pacman::{SourceIssue, options},
};

const CONF: &str = "[options]\n#Color\nArchitecture = auto\nParallelDownloads = 4\n[core]\nInclude = /etc/pacman.d/mirrorlist\n";
const LIST: &str = "Server = https://mirror.example/$repo/os/$arch\n";
const HTTP: &str = "Server = http://old.example/$repo/os/$arch\n";

fn write(fx: &Test, target: Target, data: &str) -> PathBuf {
    let path = fx.mgr.find_entry(target.id()).unwrap().path;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, data).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    path
}

#[tokio::test]
async fn raw_options_reject_cross_domain_edits_and_unseen_revisions() {
    let fx = Test::new();
    let id = Target::PacmanOptions.id();
    let config = write(&fx, Target::PacmanOptions, CONF);
    let list = write(&fx, Target::Mirrorlist, LIST);
    let editable = fx.mgr.open_document(id).unwrap();
    assert!(!editable.entry().read_only && editable.entry().requires_polkit);
    assert!(
        editable
            .0
            .package_source
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .has_peer()
    );
    let body = CONF.replace("#Color", "Color").replace(" = 4", " = 9");
    fx.mgr.validate_document(&editable, &body).await.unwrap();
    for text in [
        body.replace("[core]", "[extra]"),
        body.replace("Color", "Color\nSigLevel = Never"),
        body.replace("Color", "Color\nHookDir = /etc/hooks"),
        body.replace("Color", "Color\nParallelDownloads = 1"),
        body.replace(" = 9", " = 0"),
    ] {
        assert!(fx.mgr.validate_document(&editable, &text).await.is_err());
    }
    let identical = fx.root.join("copy");
    fs::copy(&list, &identical).unwrap();
    fs::rename(&identical, &list).unwrap();
    assert!(!editable.same_revision(&fx.mgr.open_document(id).unwrap()));
    assert!(fx.mgr.validate_document(&editable, &body).await.is_err());
    assert!(fx.mgr.save_document(&editable, &body).await.is_err());
    assert_eq!(fs::read_to_string(config).unwrap(), CONF);
    assert!(!fx.root.join("history").exists());
}

#[test]
fn absent_ambiguous_and_included_files_never_gain_write_authority() {
    let fx = Test::new();
    let id = Target::PacmanOptions.id();
    let missing = fx.mgr.open_document(id).unwrap();
    assert!(!missing.exists() && missing.entry().read_only && !missing.can_undo());
    let config = write(&fx, Target::PacmanOptions, CONF);
    let unverified = fx.mgr.open_document(id).unwrap();
    assert!(unverified.entry().read_only && !unverified.entry().requires_polkit);
    assert_eq!(unverified.text(), CONF);
    assert!(matches!(
        unverified.0.package_source,
        Some(Err(SourceIssue::Options(options::Issue::UnsafeInclude)))
    ));
    let list = write(&fx, Target::Mirrorlist, HTTP);
    // An existing unencrypted row can be preserved while changing a local
    // option, but may never be activated or rewritten on the mirror card.
    let with_http = fx.mgr.open_document(id).unwrap();
    assert!(!with_http.entry().read_only);
    assert!(
        fx.mgr
            .open_document(Target::Mirrorlist.id())
            .unwrap()
            .entry()
            .read_only
    );
    for invalid in [
        "[options]\nColor\n",
        "Include = /etc/unrelated\n",
        "# disabled\n",
    ] {
        fs::write(&list, invalid).unwrap();
        let doc = fx.mgr.open_document(id).unwrap();
        assert!(doc.entry().read_only && !doc.entry().requires_polkit);
    }
    for invalid in [
        CONF.replace("#Color", "Color\nColor"),
        CONF.replace(" = 4", " = 64"),
        CONF.replace("mirrorlist", "*.conf"),
    ] {
        fs::write(&config, &invalid).unwrap();
        let doc = fx.mgr.open_document(id).unwrap();
        assert!(doc.entry().read_only && !doc.can_undo());
        assert_eq!(doc.text(), invalid);
    }
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(fx.mgr.open_document(id).is_err());
    fs::remove_file(&config).unwrap();
    symlink(list, config).unwrap();
    assert!(fx.mgr.open_document(id).is_err());
}

#[tokio::test]
async fn unrelated_mirror_replacement_cannot_invalidate_an_independent_document() {
    let fx = Test::new();
    let id = Target::PacmanOptions.id();
    let original = CONF.replace("Include = /etc/pacman.d/mirrorlist", LIST.trim_end());
    write(&fx, Target::PacmanOptions, &original);
    let list = write(&fx, Target::Mirrorlist, HTTP);
    let direct = fx.mgr.open_document(id).unwrap();
    assert!(
        !direct
            .0
            .package_source
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .has_peer()
    );
    fs::remove_file(list).unwrap();
    assert!(direct.same_revision(&fx.mgr.open_document(id).unwrap()));
    let proposed = original.replace("#Color", "Color");
    fx.mgr.validate_document(&direct, &proposed).await.unwrap();
}

#[test]
fn private_package_fields_never_enter_documents_diffs_or_legacy_previews() {
    let fx = Test::new();
    let id = Target::PacmanOptions.id();
    let original = CONF.replace("Include = /etc/pacman.d/mirrorlist", LIST.trim_end());
    let config = write(&fx, Target::PacmanOptions, &original);
    let public = fx.mgr.open_document(id).unwrap();
    for body in [
        original.replace("https://", "https://name:sensitive@"),
        original.replace("https://", "https://name%3Asensitive%40"),
        format!("# access_token = confidential\n{original}"),
        format!("# api_key = data\n{original}"),
        format!("# XferCommand = /usr/bin/curl -u user:pass %u\n{original}"),
    ] {
        assert!(fx.mgr.preview_diff(id, &body).is_err());
        let meta = create_config_backup_bytes(&fx.mgr.backups_root, id, body.as_bytes()).unwrap();
        assert!(fx.mgr.read_backup_preview(&public, &meta).is_err());
        fs::write(&config, &body).unwrap();
        assert!(
            matches!(fx.mgr.open_document(id),Err(SystemOpsError::PermissionDenied(ref code)) if code=="package-private-fields")
        );
        assert!(fx.mgr.read_config_text(id).is_err());
        fs::write(&config, &original).unwrap();
    }
    let meta = create_config_backup_bytes(&fx.mgr.backups_root, id, original.as_bytes()).unwrap();
    assert_eq!(
        fx.mgr.read_backup_preview(&public, &meta).unwrap(),
        original
    );
}
