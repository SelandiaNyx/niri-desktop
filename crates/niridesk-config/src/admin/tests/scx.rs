//! Full sched_ext file transaction against synthetic units and non-runnable
//! ELF header fixtures. Never contact a service, execute a program or load BPF.

use super::*;
use niridesk_config::scx::{self, Backend, Context, Scheduler};

const SERVICE: &str = "[Unit]\nDescription=Service\n[Service]\nType=simple\nEnvironmentFile=/etc/default/scx\nExecStart=/bin/bash -c 'exec ${SCX_SCHEDULER_OVERRIDE:-$SCX_SCHEDULER} ${SCX_FLAGS_OVERRIDE:-$SCX_FLAGS} '\n";
const LOADER: &str = "[Unit]\nDescription=Loader\n[Service]\nType=dbus\nBusName=org.scx.Loader\nExecStart=/usr/bin/scx_loader\nProtectSystem=full\nSocketBindDeny=ipv4:tcp\nSocketBindDeny=ipv6:tcp\n";
const XML: &str = r#"<interface name="org.scx.Loader">
  <property name="SupportedSchedulers" type="as" access="read"/>
  <property name="DefaultScheduler" type="s" access="read"/>
  <property name="DefaultMode" type="u" access="read"/>
</interface>"#;
const INTERFACE: &str = "usr/share/dbus-1/interfaces/org.scx.Loader.xml";
const VENDOR: &str = "usr/share/scx_loader/config.toml";
const BEFORE: &str = "# preserve\r\nSCX_SCHEDULER=scx_cosmos\r\nSCX_FLAGS=''";
const DEFAULT: &str = "# preserve\r\n#default_sched = \"scx_cosmos\"\r\n#default_mode = \"Auto\"";

fn put(fx: &Test, path: &str, content: &[u8], mode: u32) -> PathBuf {
    let path = fx.path.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, content).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    path
}

fn elf(fx: &Test, name: &str) -> PathBuf {
    let mut bytes = [0; 20];
    bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    bytes[16..].copy_from_slice(&[3, 0, 62, 0]);
    put(fx, &format!("usr/bin/{name}"), &bytes, 0o755)
}

fn fixture(backend: Backend) -> Test {
    let fx = Test::new();
    let unit = if backend == Backend::Service {
        symlink("usr/bin", fx.path.join("bin")).unwrap();
        elf(&fx, "bash");
        fx.write(backend.target(), BEFORE);
        SERVICE
    } else {
        elf(&fx, "scx_loader");
        put(&fx, INTERFACE, XML.as_bytes(), 0o644);
        put(&fx, VENDOR, DEFAULT.as_bytes(), 0o644);
        fx.write(backend.target(), DEFAULT);
        LOADER
    };
    let path = format!("usr/lib/systemd/system/{}", backend.unit());
    put(&fx, &path, unit.as_bytes(), 0o644);
    for name in ["scx_lavd", "scx_cosmos"] {
        elf(&fx, name);
    }
    fx
}

fn context(fx: &Test, backend: Backend) -> io::Result<Context> {
    let image = fx.install.current(backend.target())?.unwrap();
    Context::inspect(
        &fx.path,
        niridesk_fs::effective_uid(),
        rustix::process::getegid().as_raw(),
        backend,
        &image,
    )
}

fn proposal(fx: &Test, backend: Backend, text: &str) -> Request {
    let target = backend.target();
    let ctx = context(fx, backend).unwrap();
    let mut req = fx.proposal(target, text);
    req.base = ctx.version(&fx.install.current(target).unwrap().unwrap());
    req
}

fn submit(fx: &Test, req: &Request, body: Option<&str>) -> io::Result<String> {
    fx.install.submit_observed(
        req,
        ACTOR,
        body.map(str::to_owned),
        &|_| panic!("unrelated observer"),
        &fx.path,
    )
}

#[test]
fn scheduler_only_change_and_authenticated_inverse_for_all_three_paths() {
    for backend in [Backend::Service, Backend::Loader, Backend::Legacy] {
        let fx = fixture(backend);
        let target = backend.target();
        let before = if backend == Backend::Service {
            BEFORE
        } else {
            DEFAULT
        };
        let after = scx::render(backend, before, Scheduler::Lavd).unwrap();
        let req = proposal(&fx, backend, &after);
        let base = submit(&fx, &req, Some(&after)).unwrap();
        assert_eq!(base, proposal(&fx, backend, &after).base);
        assert_eq!(fs::read_to_string(fx.path(target)).unwrap(), after);
        assert!(submit(&fx, &req, Some(&after)).is_err());
        if backend != Backend::Service {
            assert!(submit(&fx, &proposal(&fx, backend, before), Some(before)).is_err());
        }
        let undo = Request {
            target,
            operation: Operation::Undo,
            base,
            desired: proof::content(target.id(), Some(before)),
            nonce: req.nonce,
        };
        submit(&fx, &undo, None).unwrap();
        assert_eq!(fs::read_to_string(fx.path(target)).unwrap(), before);
        assert!(submit(&fx, &undo, None).is_err());
    }
}

#[test]
fn no_creation_vendor_copy_or_writing_an_ambiguous_local_loader() {
    let fx = fixture(Backend::Loader);
    let path = fx.path(Target::ScxLoader);
    let req = proposal(&fx, Backend::Loader, DEFAULT);
    fx.write(Target::ScxLoaderLegacy, DEFAULT);
    assert!(context(&fx, Backend::Loader).is_err());
    assert!(context(&fx, Backend::Legacy).is_err());
    fs::remove_file(&path).unwrap();
    assert!(context(&fx, Backend::Legacy).is_ok());
    fs::remove_file(fx.path(Target::ScxLoaderLegacy)).unwrap();
    assert!(scx::vendor_loader(
        &fx.path,
        niridesk_fs::effective_uid(),
        rustix::process::getegid().as_raw()
    ));
    assert!(submit(&fx, &req, Some(DEFAULT)).is_err());
    assert!(!path.exists());
    assert_eq!(fs::read_to_string(fx.path.join(VENDOR)).unwrap(), DEFAULT);
}

#[test]
fn old_loader_schema_overridden_units_and_alternate_commands_are_protected() {
    for path in [
        "etc/systemd/system/scx_loader.service",
        "run/systemd/system/scx_loader.service.d/override.conf",
        "usr/lib/systemd/system/service.d/extra.conf",
        "usr/lib/systemd/system/scx_loader.service",
        INTERFACE,
        "usr/bin/scx_loader",
    ] {
        let fx = fixture(Backend::Legacy);
        assert!(context(&fx, Backend::Legacy).is_ok());
        let bad = LOADER.replace(
            "ExecStart=/usr/bin/scx_loader",
            "ExecStart=/usr/bin/scx_loader --custom",
        );
        put(&fx, path, bad.as_bytes(), 0o644);
        assert!(context(&fx, Backend::Legacy).is_err(), "{path}");
    }
    let fx = fixture(Backend::Service);
    for bad in [
        "ExecStart=/custom",
        "Environment=PATH=/usr/local/bin",
        "ExecStartPre=/usr/bin/helper",
    ] {
        put(
            &fx,
            "usr/lib/systemd/system/scx.service",
            format!("{SERVICE}{bad}\n").as_bytes(),
            0o644,
        );
        assert!(context(&fx, Backend::Service).is_err());
    }
}

#[test]
fn a_stale_program_or_manual_edit_cannot_be_overwritten() {
    let backend = Backend::Service;
    for path in [
        "usr/bin/scx_lavd",
        "usr/bin/scx_cosmos",
        "usr/bin/bash",
        "etc/default/scx",
    ] {
        let fx = fixture(backend);
        let wanted = BEFORE.replace("scx_cosmos", "scx_lavd");
        let req = proposal(&fx, backend, &wanted);
        let file = fx.path.join(path);
        fs::rename(&file, fx.path.join("old")).unwrap();
        if path.starts_with("usr/") {
            elf(&fx, file.file_name().unwrap().to_str().unwrap());
        } else {
            fx.write(backend.target(), "# custom\nSCX_SCHEDULER=scx_cosmos");
        }
        assert!(submit(&fx, &req, Some(&wanted)).is_err());
        assert_ne!(
            fs::read_to_string(fx.path(backend.target())).unwrap(),
            wanted
        );
    }
}

#[test]
fn programs_require_a_unique_public_elf_without_path_shadowing() {
    for defect in 0..6 {
        let fx = fixture(Backend::Service);
        let path = fx.path.join("usr/bin/scx_lavd");
        match defect {
            0 => fs::remove_file(path).unwrap(),
            1 => fs::write(path, "#!/bin/sh\n").unwrap(),
            2 => fs::set_permissions(path, fs::Permissions::from_mode(0o4775)).unwrap(),
            3 => fs::hard_link(path, fx.path.join("other")).unwrap(),
            4 => {
                put(&fx, "usr/local/bin/scx_lavd", b"", 0o755);
            }
            _ => {
                fs::remove_file(&path).unwrap();
                symlink("scx_cosmos", path).unwrap();
            }
        }
        assert_eq!(
            context(&fx, Backend::Service).unwrap().available(),
            &[Scheduler::Cosmos]
        );
        let wanted = BEFORE.replace("scx_cosmos", "scx_lavd");
        assert!(
            submit(
                &fx,
                &proposal(&fx, Backend::Service, &wanted),
                Some(&wanted)
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(fx.path(Target::ScxService)).unwrap(),
            BEFORE
        );
    }
}

#[test]
fn never_write_arguments_or_unrelated_content_even_with_authorization() {
    let fx = fixture(Backend::Service);
    let after = BEFORE.replace("scx_cosmos", "scx_lavd");
    for bad in [
        after.replace("''", "'--help'"),
        after.replace("preserve", "x"),
        after.replace("scx_lavd", "bash"),
        after.clone() + "\nPATH=/somewhere",
        after.replace("scx_lavd", "scx_flash"),
    ] {
        assert!(submit(&fx, &proposal(&fx, Backend::Service, &bad), Some(&bad)).is_err());
    }
    assert_eq!(
        fs::read_to_string(fx.path(Target::ScxService)).unwrap(),
        BEFORE
    );
}

#[test]
fn a_unit_dropin_appearing_at_publication_forces_atomic_rollback() {
    let fx = fixture(Backend::Service);
    let after = BEFORE.replace("scx_cosmos", "scx_lavd");
    let req = proposal(&fx, Backend::Service, &after);
    let hook = || {
        assert_eq!(
            fs::read_to_string(fx.path(Target::ScxService)).unwrap(),
            after
        );
        put(
            &fx,
            "run/systemd/system/scx.service.d/env.conf",
            b"[Service]\nEnvironment=PATH=/other\n",
            0o644,
        );
    };
    let install = Install {
        etc: fx.install.etc.reopen().unwrap(),
        state: fx.install.state.reopen().unwrap(),
        modules: &available,
        after_publish: Some(&hook),
    };
    assert!(
        install
            .submit_observed(&req, ACTOR, Some(after.clone()), &|_| panic!(), &fx.path)
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(fx.path(Target::ScxService)).unwrap(),
        BEFORE
    );
}
