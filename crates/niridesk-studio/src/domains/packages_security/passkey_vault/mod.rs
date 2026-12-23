//! Domain 8 (`"firewall"` sub-tab) card `"pkg-passkey-vault"` — Native Passkeys, FIDO2 & SSH Key Vault.
//!
//! - **What this module owns**:
//!   - `mod.rs`: thin facade exporting [`build_passkey_vault_card`].
//!   - `dialogs.rs`: GTK 4.12 modal input dialogs for vault passphrase, new SSH/Passkey creation,
//!     and offline `.ndvault` backup export/import.
//!   - `vault_card.rs`: frozen Spatial Glass v2 card UI displaying hardware posture tiles,
//!     `environment.d/62-niridesk-ssh-agent.conf` toggle, latch timeout selector, saved passkeys,
//!     SSH/SK keys (with one-click copy), and backup/create progressive disclosure.
//! - **Explicitly does NOT own**: Vault encryption or signing (`niridesk-sys::passkey`), Shell
//!   verification overlay (`niridesk-shell::surfaces::passkey`), or browser/app cookies (Strict Anti-Goal).
//! - **Threading invariant**: All Argon2id derivation, disk I/O, and hardware probes run off the GTK main thread.

mod dialogs;
mod vault_card;

pub(in crate::domains::packages_security) use vault_card::build_passkey_vault_card;
