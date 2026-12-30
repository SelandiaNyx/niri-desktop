//! Window-rule session, review dialogs and live window picker.
//! Only a reviewed change can reach the file transaction. Live samples
//! fill the form in memory and never save, reload or execute commands.

mod live_windows;
mod review;
mod sanitize;
mod save_form;
mod save_handler;

#[cfg(test)]
mod tests;

pub(super) use live_windows::build_live_windows_card;
pub(super) use save_handler::{Editor, wire_rules_load_and_save};
