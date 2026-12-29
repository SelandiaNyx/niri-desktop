//! Reviewed portable settings on the existing configs-portable-bundle card.
//! A file picker only selects an input. A separate action confirms one
//! captured change or a new export. No background probing, extraction, IPC
//! broadcasts or automatic application of settings when the card is opened.

mod copy_and_sanitize;
mod dialog;
mod preview_and_import;
mod widgets_and_export;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(in crate::domains::configs_audit) use copy_and_sanitize::{
    format_bundle_category_badge, format_bundle_preview_summary,
};
pub(in crate::domains::configs_audit) use widgets_and_export::build_portable_bundle_card;
