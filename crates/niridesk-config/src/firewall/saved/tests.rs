//! Immutable synthetic policies. Never inspect the workstation's firewall,
//! system bus, private config or real /etc when exercising ownership races.

use super::*;
use niridesk_fs::sockets::SocketWorkspace;
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
};

const PUBLIC: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<zone>
  <short>Public</short>
  <description>Outside.</description>
  <service name="ssh"/>
  <service name="dhcpv6-client"/>
  <port port="1000-1024" protocol="tcp"/>
  <forward/>
</zone>
"#;

fn public(path: &Path, data: &str) {
    fs::write(path, data).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
}

#[test]
fn default_override_fragments_permissions_and_metadata_are_scoped() {
    let ws = SocketWorkspace::new().unwrap();
    let path = ws.path();
    let meta = fs::metadata(path).unwrap();
    let vendor = path.join("dist");
    let local = path.join("zones");
    fs::create_dir(&vendor).unwrap();
    fs::create_dir(&local).unwrap();
    let cfg = path.join("firewalld.conf");
    public(&cfg, "# DefaultZone=outside\nDefaultZone=public\n");
    let original = vendor.join("public.xml");
    public(&original, PUBLIC);
    let read = |name: Option<&str>| SavedPolicy::load(path, &vendor, name, meta.uid(), meta.gid());
    let first = read(None).unwrap();
    assert_eq!(first.name, "public");
    assert_eq!(
        first.keys,
        ["1000-1024/tcp", "service:dhcpv6-client", "service:ssh"]
    );
    assert!(first.editable);
    let override_path = local.join("public.xml");
    public(&override_path, PUBLIC);
    let next = read(None).unwrap();
    assert_ne!(first.revision, next.revision);
    assert_eq!(first.context, next.context);
    public(&cfg, "DefaultZone=work\n");
    assert!(read(None).is_err());
    assert_ne!(read(Some("public")).unwrap().revision, next.revision);
    assert!(read(Some("../dist/public")).is_err());
    public(&cfg, "DefaultZone=public\n");
    fs::set_permissions(&override_path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(matches!(read(None), Err(Issue::Protected)));
    fs::remove_file(&override_path).unwrap();
    symlink(&original, &override_path).unwrap();
    assert!(read(None).is_err());
    fs::remove_file(&override_path).unwrap();
    fs::create_dir(local.join("public")).unwrap();
    assert!(matches!(read(None), Err(Issue::Protected)));
    assert_eq!(fs::read_to_string(&original).unwrap(), PUBLIC);
}

#[test]
fn canonical_preview_rejects_ambiguous_inputs_and_preserves_comments() {
    let valid = SavedPolicy::parse("public", PUBLIC).unwrap();
    let changed = SavedPolicy::parse("public", &PUBLIC.replace("1000", "1001")).unwrap();
    assert_eq!(valid.context, changed.context);
    assert_ne!(valid.keys, changed.keys);
    let note = SavedPolicy::parse(
        "public",
        &PUBLIC.replace("<forward/>", "<!-- custom --><forward/>"),
    )
    .unwrap();
    assert!(!note.editable);
    assert_ne!(valid.revision, note.revision);
    for invalid in [
        "",
        "DefaultZone=--none",
        "DefaultZone=../home",
        "DefaultZone=a\nDefaultZone=b",
        "DefaultZone=foo\nCleanupOnExit=no",
        "DefaultZone=work # note",
        "DefaultZone=a/b",
    ] {
        assert!(default_zone(invalid).is_err(), "{invalid}");
    }
    for element in [
        "<rule><port port=\"7\" protocol=\"tcp\"/></rule>",
        "<service name=\"--foo\"/>",
        "<service name=\"ssh\"/>",
        "<port port=\"300\" protocol=\"udp\" extra=\"x\"/>",
        "<source address=\"10.0.0.0/8\"/>",
        "<port port=\"0\" protocol=\"tcp\"/>",
        "<port port=\"80\" protocol=\"sctp\"/>",
        "<service name=\"a\" name=\"b\"/>",
        "<?script?>",
        "<![CDATA[test]]>",
        "</zone><zone>",
        "<forward/>",
        "<description>x</description>",
    ] {
        let text = PUBLIC.replace("</zone>", &format!("{element}</zone>"));
        assert!(SavedPolicy::parse("public", &text).is_err(), "{element}");
    }
    for text in [
        "<zone>",
        "<zone></zone><zone/>",
        "<zone target=\"ACCEPT\"></zone>",
        "<!DOCTYPE zone SYSTEM 'file:///nonexistent'><zone></zone>",
        "<zone><short>&xxe;</short></zone>",
        "<zone><bad></zone>",
    ] {
        assert!(SavedPolicy::parse("public", text).is_err(), "{text}");
    }
}
