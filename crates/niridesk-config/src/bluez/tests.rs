//! Synthetic GKeyFile and optical-equivalence tests. No access to /etc,
//! service state, host D-Bus, hardware, pairing records or user data.

use super::*;
use crate::SystemTarget;
use niridesk_fs::transaction::Directory;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};

const TEMPLATE: &str = "[General]\n#Detailed settings\n#Experimental = false\nKernelExperimental = true\n[CSIS]\n#SIRK =\n[Vendor]\nSetting = custom  \n";

#[test]
fn template_and_strict_boolean_change_only_the_exact_field() {
    for (before, after, state) in [
        (
            TEMPLATE,
            TEMPLATE.replace("#Experimental = false", "Experimental = true"),
            Setting::Template,
        ),
        (
            "[General]\nExperimental=true",
            "[General]\nExperimental=false".into(),
            Setting::Enabled,
        ),
        (
            "[General]\r\n\tExperimental\t=\tfalse  \r\n[LE]\r\nFoo=bar\r\n",
            "[General]\r\n\tExperimental\t=\ttrue  \r\n[LE]\r\nFoo=bar\r\n".into(),
            Setting::Disabled,
        ),
    ] {
        assert_eq!(inspect(before), Ok(state));
        assert_eq!(render(before).unwrap(), after);
        assert_eq!(
            line(before).unwrap(),
            before
                .lines()
                .nth(1 + usize::from(before == TEMPLATE))
                .unwrap()
        );
        assert!(!line(before).unwrap().contains('\n'));
        let target = SystemTarget::BluezExperimental;
        assert!(target.validate(Some(before), Some(&after)).is_ok());
        assert!(target.validate(Some(&after), Some(before)).is_ok());
        for proposed in [
            before.to_owned(),
            format!("{after}\n"),
            format!("{after}\nOther=1"),
            after.replace("Experimental", "KernelExperimental"),
            after.replace("General", "general"),
        ] {
            assert!(target.validate(Some(before), Some(&proposed)).is_err());
        }
        assert!(target.validate(Some(before), None).is_err());
        assert!(target.validate(None, Some(before)).is_err());
    }
}

#[test]
fn ambiguous_private_or_unrecognized_inputs_never_return_a_candidate() {
    for text in [
        "",
        "[General]\n",
        "#Experimental = false",
        "[General]\n# Experimental = false",
        "[General]\nExperimental=true # comment",
        "[General]\n#Experimental = true",
        "[general]\nExperimental=true",
        "[General]\nexperimental=true",
        "[General]\nExperimental=1",
        "[General]\nExperimental=TRUE",
        "[General]\nExperimental=false\nExperimental=true",
        "[General]\n#Experimental = false\nExperimental=true",
        "[General]\nExperimental=true\n[General]\nName=x",
        "[General]\nExperimental=true\n[general]\nFoo=bar",
        "[General]\nExperimental[en]=false\nExperimental=true",
        "[General]\nExperimental=true\n[Vendor]\nExperimental=false",
        "[General]\nExperimental=true\nMalformed",
        "[General]\nExperimental=true\nA=B\nA=B",
        "[General]\nExperimental=true\n[Broken",
        "[General]\nExperimental=true\nAlias=\u{202e}override",
        "[General]\nExperimental=true\rName=hidden",
        "[General]\nExperimental=true\0",
    ] {
        assert!(inspect(text).is_err(), "{text:?}");
        assert!(render(text).is_err());
    }
    for key in [
        "Secret",
        "Password",
        "Token",
        "Passkey",
        "LinkKey",
        "PIN",
        "IRK",
        "SIRK",
        "BroadcastCode",
        "LTK",
    ] {
        let private = format!("{TEMPLATE}\n#{key} = private-value");
        let err = render(&private).unwrap_err();
        assert_eq!(err, Issue::Private);
        assert!(!err.to_string().contains("private-value"));
    }
    for value in [
        "https://name:password@example.invalid",
        "https://example.invalid?q=value",
    ] {
        assert_eq!(
            render(&format!("{TEMPLATE}\nServer={value}")),
            Err(Issue::Private)
        );
    }
}

#[test]
fn existing_regular_public_owned_file_only() {
    let dir = std::env::temp_dir().join(crate::proof::new_nonce().unwrap());
    fs::create_dir(&dir).unwrap();
    let uid = niridesk_fs::effective_uid();
    let gid = rustix::process::getegid().as_raw();
    let etc = Directory::open(&dir, uid).unwrap();
    let root = dir.join("bluetooth");
    let path = root.join("main.conf");
    assert!(read_public(&etc, gid).is_err());
    assert!(!root.exists());
    fs::create_dir(&root).unwrap();
    fs::write(&path, TEMPLATE).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(read_public(&etc, gid).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(read_public(&etc, gid).unwrap().data, TEMPLATE.as_bytes());
    assert!(read_public(&etc, gid.wrapping_add(1)).is_err());
    fs::hard_link(&path, dir.join("alias")).unwrap();
    assert!(read_public(&etc, gid).is_err());
    fs::remove_file(&path).unwrap();
    symlink(dir.join("alias"), &path).unwrap();
    assert!(read_public(&etc, gid).is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reject_invisible_controls_anywhere_before_review_or_write() {
    // A leading BOM check alone misses hidden characters in comments and
    // other sections. Neither the preview nor the helper may accept those.
    for c in ['\u{061c}', '\u{feff}']
        .into_iter()
        .chain('\u{200b}'..='\u{200f}')
        .chain('\u{2028}'..='\u{202e}')
        .chain('\u{2060}'..='\u{206f}')
    {
        for text in [
            format!("{c}{TEMPLATE}"),
            format!("{TEMPLATE}#hidden{c}field"),
            TEMPLATE.replace("false", &format!("f{c}alse")),
        ] {
            assert_eq!(inspect(&text), Err(Issue::Unsupported), "{c:?}");
            assert!(render(&text).is_err());
        }
    }
}
