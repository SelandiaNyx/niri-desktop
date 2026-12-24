//! Binary entrypoint for `niridesk-greeter`, the native Wayland `greetd` login greeter.
//!
//! Delegates CLI parsing, security hardening, self-verification, offscreen PNG preview rendering,
//! and Wayland greeter launch to `bin_app`. Zero-GTK isolation is strictly preserved.

mod bin_app;

use std::process::ExitCode;

fn main() -> ExitCode {
    bin_app::run()
}
