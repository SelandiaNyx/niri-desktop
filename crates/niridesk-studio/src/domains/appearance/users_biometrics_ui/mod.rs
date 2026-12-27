//! Thin facade for card `"appearance-users-bio-locale"` — local multi-user & desktop group
//! governance, `fprintd` biometric PAM integration, and lossless `/etc/locale.conf` +
//! `/etc/vconsole.conf`.
//!
//! - **What this facade owns**: Module declarations, shared weak refresh slot type aliases,
//!   [`trigger_refresh`], and re-export of [`build_users_biometrics_card`].
//! - **Sibling layout**:
//!   - `card`: card shell assembly, async snapshot refresh, and destroy cleanup.
//!   - `sanitize`: canonical 17-char Bidi/BOM/ZWSP + control-char display sanitizers.
//!   - `users_section`: local account list (`1000..65534`), group pills, and `wheel` guards.
//!   - `fprintd_section`: `fprintd` enrollment summary, PAM switches, and toast formatters.
//!   - `locale_section`: collapsible `LANG` / `KEYMAP` / `FONT` editor with Polkit save.
//!   - `tests`: display-free unit tests covering pure guards and bilingual copy helpers.
//! - **Explicitly does NOT own**: Login shell `chsh` / greeter wallpaper (`identity_account/`)
//!   or Polkit execution (`niridesk-sys::os_convergence::users_biometrics_locale`).
//! - **Safety & degradation boundaries**: All queries/writes run off the GTK main thread via
//!   `coord.spawn_scoped`; read-only mode disables all mutating controls; dynamic user strings
//!   carry `.nd-user-content`; zero `Rc`/GTK-signal cycles via `glib::WeakRef` and
//!   `std::rc::Weak`.

mod card;
mod fprintd_section;
mod locale_section;
mod sanitize;
mod users_section;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::rc::{Rc, Weak};

pub(in crate::domains::appearance) use card::build_users_biometrics_card;

type RefreshSlot = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
type WeakRefreshSlot = Weak<RefCell<Option<Rc<dyn Fn()>>>>;

fn trigger_refresh(slot: &WeakRefreshSlot) {
    if let Some(cb) = slot
        .upgrade()
        .and_then(|s| s.try_borrow().ok().and_then(|guard| guard.clone()))
    {
        cb();
    }
}
