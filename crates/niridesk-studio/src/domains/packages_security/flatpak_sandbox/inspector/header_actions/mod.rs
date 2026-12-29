//! Deployment summary, confirmation text, and the single asynchronous action
//! path shared by toolbar updates, header buttons and permission switches.
//! This layer renders reviewed identities but builds no commands or file paths.

mod action_helpers;
mod card;
mod launch_and_reset;
#[cfg(test)]
mod tests;
mod uninstall;

pub(super) use card::build_app_header_card;

struct Confirmation {
    title: &'static str,
    body: String,
    accept: &'static str,
    destructive: bool,
}
