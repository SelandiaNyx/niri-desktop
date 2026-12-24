//! Strict single-language UI localization (`UiLocale::ZhCn` / `UiLocale::EnUs`) and copy validator.
//!
//! Thin facade re-exporting locale selection primitives ([`locale`]), the static technical
//! allowlist and forbidden meta-phrase tables ([`allowlist`]), and the copy validator
//! ([`validator`]). Does NOT own domain UI string tables (`niridesk-studio::i18n_helpers`,
//! shell/greeter copy) or IPC wire definitions (`niridesk-ipc`).

mod allowlist;
mod locale;
mod validator;

#[cfg(test)]
mod tests;

pub use self::locale::{
    CopyViolation, IntoUiLocale, UiLocale, contains_cjk, is_cjk_char, tr, tr_const, tr_str,
};
pub use self::validator::validate_single_language_copy;
