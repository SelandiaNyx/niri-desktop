//! Both file grammars accept only a single reviewed built-in. No actual
//! scheduler, service or configuration is needed for these pure tests.

use super::*;

#[test]
fn service_preserves_comments_flags_quotes_and_original_line_endings() {
    for quote in ["", "'", "\""] {
        let old = format!("# 美观\r\n\tSCX_SCHEDULER={quote}scx_cosmos{quote}  \r\nSCX_FLAGS=''");
        assert_eq!(inspect(Backend::Service, &old), Ok(Some(Scheduler::Cosmos)));
        let target = Backend::Service.target();
        for choice in Scheduler::ALL {
            let new = render(Backend::Service, &old, choice);
            if choice == Scheduler::Cosmos {
                assert!(new.is_err());
                continue;
            }
            let new = new.unwrap();
            assert_eq!(new, old.replace("scx_cosmos", choice.name()));
            assert!(target.validate(Some(&old), Some(&new)).is_ok());
            assert!(target.validate(None, Some(&new)).is_err());
            assert!(target.validate(Some(&old), None).is_err());
            assert!(
                target
                    .validate(Some(&old), Some(&(new.clone() + "\n")))
                    .is_err()
            );
            assert!(
                target
                    .validate(Some(&old), Some(&new.replace("美观", "x")))
                    .is_err()
            );
        }
    }
}

#[test]
fn service_refuses_untrusted_programs_flags_and_indirect_environment() {
    for value in [
        "",
        "/usr/bin/scx_lavd",
        "../scx_lavd",
        "SCX_LAVD",
        "scx_lavd -v",
        "scx_lavd; reboot",
        "\"scx_lavd'",
        "scx_lavd\nSCX_FLAGS=--autopilot",
        "scx_lavd\nSCX_FLAGS='--help'",
        "scx_lavd\nSCX_SCHEDULER=scx_rusty",
        "scx_lavd\nSCX_FLAGS_OVERRIDE=1",
        "scx_lavd\nPATH=/usr/bin",
        "scx_lavd # trailing",
        "scx_lavd\\\n",
        "scx_lavd\u{0}",
        "scx_lavd\nBASH_ENV=/tmp/hook",
        "scx_lavd\nSCX_FLAGS=\nSCX_FLAGS=",
        "scx_lavd\r",
        "$(id)",
        "$name",
    ] {
        let text = format!("SCX_SCHEDULER={value}");
        assert!(inspect(Backend::Service, &text).is_err(), "{value:?}");
    }
}

#[test]
fn loader_keeps_the_actual_table_and_inline_comment_boundary() {
    let original = "# 用户设置\r\ndefault_sched = 'scx_eevdf' # keep\r\ndefault_mode = \"Auto\"\r\nallow_custom_scheds=false";
    for backend in [Backend::Loader, Backend::Legacy] {
        let new = render(backend, original, Scheduler::Lavd).unwrap();
        assert_eq!(new, original.replace("scx_eevdf", "scx_lavd"));
        assert!(
            backend
                .target()
                .validate(Some(original), Some(&new))
                .is_ok()
        );
        let text = "#default_sched = \"scx_cosmos\"\n#default_mode = \"Auto\"\n";
        assert_eq!(inspect(backend, text), Ok(None));
        let new = render(backend, text, Scheduler::Flash).unwrap();
        assert_eq!(
            new,
            "default_sched = \"scx_flash\"\n#default_mode = \"Auto\"\n"
        );
        assert!(document::forward(backend, text, &new));
        assert!(!document::forward(backend, &new, text));
        assert!(backend.target().validate(Some(&new), Some(text)).is_ok());
    }
}

#[test]
fn loader_rejects_custom_executables_tables_escapes_and_ambiguous_defaults() {
    for invalid in [
        "default_sched='scx_lavd'",
        "#default_sched = \"scx_cosmos\"",
        "default_mode='Gaming'",
        "default_mode=0",
        "[scheds.scx_lavd]",
        "other = 5",
        "allow_custom_scheds=true",
        "allow_custom_scheds=False",
        "path = '/usr/bin/scx_lavd'",
        "default_sched='scx_lavd'\\",
        "default_sched='scx_lavd'\ndefault_sched='scx_flash'",
    ] {
        let text = format!("default_sched = \"scx_flash\"\n{invalid}");
        assert!(inspect(Backend::Loader, &text).is_err(), "{invalid:?}");
    }
    for invalid in [
        "custom",
        "scx_lavd\\\"",
        "scx_lavd -S",
        "scx_lavd#foo",
        "scx_lavd\u{0000}",
    ] {
        let text = format!("default_sched = \"{invalid}\"");
        assert!(inspect(Backend::Loader, &text).is_err(), "{invalid:?}");
    }
}

#[test]
fn privacy_limits_and_backend_identity_are_enforced_before_preview() {
    for backend in [Backend::Service, Backend::Loader, Backend::Legacy] {
        let target = backend.target();
        assert_eq!(Backend::from_target(target), Some(backend));
        assert_eq!(SystemTarget::from_id(target.id()), Some(target));
        assert_eq!(inspect(backend, "# api_key=private"), Err(Issue::Private));
        assert!(inspect(backend, &"#".repeat(LIMIT + 1)).is_err());
        assert!(inspect(backend, "# manually disabled").is_err());
    }
    assert_eq!(Backend::from_target(SystemTarget::Hosts), None);
    assert!(inspect(Backend::Service, "default_sched='scx_lavd'").is_err());
    assert!(inspect(Backend::Loader, "SCX_SCHEDULER=scx_lavd").is_err());
}
