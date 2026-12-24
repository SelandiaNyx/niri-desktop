//! Domain 8 unit test suite split by sub-domain:
//! - `store_and_browser`: curated app store, AUR badge, upgrade copy, browser & `DesktopAppIndex` tests.
//! - `security_and_containers`: firewall port validation, Flatpak sandbox, containers, CPU presets & keyring tests.

mod security_and_containers;
mod store_and_browser;
