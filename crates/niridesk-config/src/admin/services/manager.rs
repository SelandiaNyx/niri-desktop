//! Query the local system manager using a fixed tool and clean environment.
//! Unit names come from a parsed request. Package queries use the proven
//! vendor fragment only. There is no arbitrary bus, CLI or force mode.

use super::{Control, process};
use niridesk_config::services::{
    self, PACMAN, READ_LIMIT, Request, SHOW, SYSTEMCTL, Snapshot, Target,
};
use std::{
    io::{self, ErrorKind},
    path::Path,
    process::Command,
    time::Duration,
};
use zeroize::Zeroizing;

pub(super) struct Manager;

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

enum Query<'a> {
    State(&'a str),
    Definition(&'a str),
    Ownership(&'a Path),
    Installation(&'a str),
    Apply(&'a Request),
}

impl Query<'_> {
    fn program(&self) -> &'static str {
        if matches!(self, Self::Ownership(_)) {
            PACMAN
        } else {
            SYSTEMCTL
        }
    }
    fn build(&self) -> io::Result<Command> {
        let mut command = Command::new(self.program());
        command
            .env_clear()
            .current_dir("/")
            .env("PATH", "/usr/bin")
            .env("LC_ALL", "C")
            .env("NO_COLOR", "1");
        if let Self::Ownership(path) = self {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or_else(invalid)?;
            let vendor = Path::new("/usr/lib/systemd/system").join(name);
            if !services::is_valid_systemd_unit_name(name) || path.as_os_str() != vendor.as_os_str()
            {
                return Err(invalid());
            }
            command.args(["-Qqo", "--"]).arg(path);
            return Ok(command);
        }
        if let Self::Apply(req) = self {
            let args = services::control_arguments(&req.target().unit, false, req.action())
                .map_err(|_| invalid())?;
            command.args(args);
            return Ok(command);
        }
        command.args(["--system", "--no-ask-password", "--no-pager", "--full"]);
        let name = match self {
            Self::Ownership(_) | Self::Apply(_) => return Err(invalid()),
            Self::State(unit) => {
                command.args(["show", "--all", SHOW]);
                *unit
            }
            Self::Definition(unit) => {
                command.arg("cat");
                *unit
            }
            Self::Installation(unit) => {
                command.arg("is-enabled");
                *unit
            }
        };
        if !services::is_valid_systemd_unit_name(name) {
            return Err(invalid());
        }
        command.args(["--", name]);
        Ok(command)
    }
    fn run(&self) -> io::Result<Zeroizing<String>> {
        services::program_identity(self.program()).map_err(|_| invalid())?;
        let seconds = if matches!(self, Self::Apply(_)) {
            20
        } else {
            3
        };
        let limit = if matches!(self, Self::Ownership(_)) {
            4096
        } else {
            READ_LIMIT
        };
        let out = process::run(self.build()?, limit, Duration::from_secs(seconds))?;
        let disabled = matches!(self, Self::Installation(_))
            && !out.diagnostics
            && out.status.code() == Some(1)
            && out.text.lines().next() == Some("disabled");
        if !out.status.success() && !disabled {
            return Err(invalid());
        }
        Ok(out.text)
    }
}

impl Control for Manager {
    fn inspect(&mut self, target: &Target, install: bool) -> io::Result<Snapshot> {
        if target.user {
            return Err(invalid());
        }
        let unit = &target.unit;
        let mut view =
            services::parse_show(target, &Query::State(unit).run()?).map_err(|_| invalid())?;
        let identity = services::source_identity(target, &view).map_err(|_| invalid())?;
        let text = Query::Definition(unit).run()?;
        if let Some(package) = &target.package {
            let reply = Query::Ownership(&view.fragment).run()?;
            if !services::owner_matches(package, &reply) {
                return Err(invalid());
            }
        }
        let report = if install {
            Some(Query::Installation(unit).run()?)
        } else {
            None
        };
        // Catch a manager reload between discovery and the individual
        // definition, owner and link checks without parsing a new target.
        let latest =
            services::parse_show(target, &Query::State(unit).run()?).map_err(|_| invalid())?;
        if latest != view {
            return Err(invalid());
        }
        services::bind_definition(target, &mut view, &identity, &text).map_err(|_| invalid())?;
        if let Some(output) = report {
            let proof = services::prove_install(unit, false, &view.fragment, &text, &output, None)
                .map_err(|_| invalid())?;
            view.status.enablement = if proof.enabled { "enabled" } else { "disabled" }.into();
            view.install = Some(proof);
        }
        Ok(view)
    }

    fn guard(&mut self, request: &Request) -> io::Result<()> {
        if services::container::managed(&request.target().unit, false) {
            super::container::check_service(request)?;
        }
        if services::requires_firewall_review(&request.target().unit, false) {
            super::firewall::check_service(request)?;
        }
        Ok(())
    }

    fn dispatch(&mut self, request: &Request) -> io::Result<()> {
        Query::Apply(request).run().map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_fixed_noninteractive_operations_are_constructible() {
        let token = "a".repeat(64);
        for verb in ["start", "stop", "restart", "enable", "disable"] {
            let args = [
                "service-v1".into(),
                format!("single.{verb}"),
                "demo.service".into(),
                "none".into(),
                token.clone(),
                format!("123.1000.{token}"),
            ];
            let req = Request::parse(&args).unwrap();
            let command = Query::Apply(&req).build().unwrap();
            let mut expected = vec!["--system", "--no-ask-password", "--no-pager", "--full"];
            if !matches!(verb, "enable" | "disable") {
                expected.push("--job-mode=fail");
            }
            expected.extend([verb, "--", "demo.service"]);
            assert_eq!(command.get_args().collect::<Vec<_>>(), expected);
            assert_eq!(command.get_program(), "/usr/bin/systemctl");
            assert_eq!(command.get_envs().count(), 3);
            assert_eq!(command.get_current_dir(), Some(Path::new("/")));
        }
        for path in [
            "/etc/demo.service",
            "/usr/lib/systemd/system/../demo.service",
            "--root",
            "./unit",
        ] {
            assert!(Query::Ownership(Path::new(path)).build().is_err());
        }
        let query = Query::Ownership(Path::new("/usr/lib/systemd/system/demo@.service"))
            .build()
            .unwrap();
        assert_eq!(query.get_program(), "/usr/bin/pacman");
        assert_eq!(
            query.get_args().collect::<Vec<_>>(),
            ["-Qqo", "--", "/usr/lib/systemd/system/demo@.service"]
        );
    }
}
