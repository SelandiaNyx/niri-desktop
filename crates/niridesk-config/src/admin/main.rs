//! /usr/{local/,}bin/niridesk-admin, invoked once through Polkit. Strict
//! target IDs and digests in argv, proposed content on a bounded pipe.
//! No daemon, shell, user-supplied paths or policy bypass. Machine-only
//! exit codes are translated in Studio. Self-test never accesses /etc.

mod boot;
mod channel;
mod charge;
mod coredump;
mod cpu;
mod greeter;
mod hardware;
mod install;
mod live;
mod printing;
mod profile;
mod services;
#[cfg(test)]
mod tests;
mod usb;
// This handler has no configuration-file target or engine command.
mod container_cpu;

use std::io;
use std::process::ExitCode;

use niridesk_config::memory::live::{self as volatile, LiveRequest};
use niridesk_config::proof::Request;
use rustix::process::{geteuid, getuid};

fn caller(value: &str) -> Option<u32> {
    let uid = value.parse::<u32>().ok()?;
    (uid != 0 && uid != u32::MAX && uid.to_string() == value).then_some(uid)
}

fn run(args: &[String]) -> io::Result<()> {
    if !getuid().is_root() || !geteuid().is_root() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let actor = std::env::var("PKEXEC_UID")
        .ok()
        .and_then(|v| caller(&v))
        .ok_or(io::ErrorKind::PermissionDenied)?;
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::boot::VERSION)
    {
        return boot::apply(args, actor);
    }
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::container_cpu::VERSION)
    {
        let request = niridesk_config::container_cpu::Request::parse(args)
            .ok_or(io::ErrorKind::InvalidInput)?;
        let body =
            channel::receive_parts(request.operation, niridesk_config::container_cpu::LIMIT)?;
        return channel::confirm(&container_cpu::execute(&request, actor, body)?);
    }
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::services::VERSION)
    {
        return services::apply(args, actor);
    }
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::greeter::VERSION)
    {
        let request =
            niridesk_config::greeter::Request::parse(args).ok_or(io::ErrorKind::InvalidInput)?;
        let payload = channel::receive_binary(request.operation, niridesk_config::greeter::LIMIT)?;
        return channel::confirm(&greeter::execute(&request, actor, payload)?);
    }
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::firewall::VERSION)
    {
        return services::firewall::apply(args, actor);
    }
    if args.first().is_some_and(|v| v == niridesk_config::cups::VERSION) {
        return printing::apply(args, actor);
    }
    if args.first().is_some_and(|v| v == "coredump-v1") {
        return coredump::remove(args, actor);
    }
    if args.first().is_some_and(|v| v == volatile::VERSION) {
        let request = LiveRequest::parse(args).ok_or(io::ErrorKind::InvalidInput)?;
        let body = channel::receive_parts(request.operation, volatile::LIMIT)?;
        return channel::confirm(&live::execute(&request, actor, body)?);
    }
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::cpu::VERSION)
    {
        let request =
            niridesk_config::cpu::Request::parse(args).ok_or(io::ErrorKind::InvalidInput)?;
        let body = channel::receive_parts(request.operation, niridesk_config::cpu::LIMIT)?;
        return channel::confirm(&cpu::execute(&request, actor, body)?);
    }
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::usb::VERSION)
    {
        let request =
            niridesk_config::usb::Request::parse(args).ok_or(io::ErrorKind::InvalidInput)?;
        let body = channel::receive_parts(request.operation, niridesk_config::usb::LIMIT)?;
        return channel::confirm(&usb::execute(&request, actor, body)?);
    }
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::charge::VERSION)
    {
        let request =
            niridesk_config::charge::Request::parse(args).ok_or(io::ErrorKind::InvalidInput)?;
        let body = channel::receive_parts(request.operation, niridesk_config::charge::LIMIT)?;
        return channel::confirm(&charge::execute(&request, actor, body)?);
    }
    if args
        .first()
        .is_some_and(|v| v == niridesk_config::profile::VERSION)
    {
        let request =
            niridesk_config::profile::Request::parse(args).ok_or(io::ErrorKind::InvalidInput)?;
        let body = channel::receive_parts(request.operation, niridesk_config::profile::LIMIT)?;
        return channel::confirm(&profile::execute(&request, actor, body)?);
    }
    let request = Request::parse(args).ok_or(io::ErrorKind::InvalidInput)?;
    let body = channel::receive(&request)?;
    let installed = install::execute(&request, actor, body)?;
    channel::confirm(&installed)
}

fn main() -> ExitCode {
    // One extra argument detects trailing data without unbounded collection.
    let args = std::env::args_os()
        .skip(1)
        .take(7)
        .map(|s| s.into_string().ok().filter(|v| v.len() <= 128))
        .collect::<Option<Vec<_>>>();
    let Some(args) = args else {
        return ExitCode::from(2);
    };
    if args.as_slice() == ["--self-test"] {
        return if Request::parse(&[]).is_none()
            && LiveRequest::parse(&[]).is_none()
            && niridesk_config::cpu::Request::parse(&[]).is_none()
            && niridesk_config::usb::Request::parse(&[]).is_none()
            && niridesk_config::charge::Request::parse(&[]).is_none()
            && niridesk_config::profile::Request::parse(&[]).is_none()
            && coredump::token(&[]).is_none()
            && niridesk_config::cups::Request::parse(&[]).is_none()
            && niridesk_config::greeter::Request::parse(&[]).is_none()
            && niridesk_config::services::Request::parse(&[]).is_none()
            && niridesk_config::firewall::Request::parse(&[]).is_none()
            && niridesk_config::bluez::inspect("[General]\nExperimental=1").is_err()
            && niridesk_config::boot::Request::parse(&[]).is_none()
            && niridesk_config::container_cpu::Request::parse(&[]).is_none()
            && caller("0").is_none()
            && niridesk_config::SystemTarget::from_id("etc.zram").is_none()
            && niridesk_config::zram::validate_dropin("set!unsafe = command").is_err()
        {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    ExitCode::from(match run(&args) {
        Ok(()) => 0,
        Err(error) => match error.kind() {
            io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput => 2,
            io::ErrorKind::AlreadyExists | io::ErrorKind::WouldBlock => 4,
            io::ErrorKind::PermissionDenied => 5,
            io::ErrorKind::TimedOut => 6,
            // Service guards can reject a protected operation before the
            // first job. Dispatch errors are mapped to an uncertain result.
            io::ErrorKind::Unsupported
                if args
                    .first()
                    .is_some_and(|v| v == niridesk_config::services::VERSION) =>
            {
                7
            }
            _ => 1,
        },
    })
}
