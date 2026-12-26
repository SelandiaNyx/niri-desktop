//! Versioned AAD-bound passkey & SSH key vault (`$XDG_DATA_HOME/niridesk/passkeys.vault`).
//!
//! - **What this file owns**:
//!   - [`PasskeyVaultEnvelope`] (on-disk JSON envelope with SHA-256 AAD binding over version,
//!     backend, KDF params, salt, and full public index so tampering any `rp_id`/key/count fails AEAD).
//!   - [`PasskeyVaultSecrets`] (manual `Drop` zeroizing every PKCS#8 secret buffer).
//!   - [`UnlockedVault`] & [`PasskeyVaultStore`] create/open/save/revoke/delete/backup APIs.
//!   - [`PasskeyVaultConfig`] (`$XDG_STATE_HOME/niridesk/passkey-config.json`).
//! - **Explicitly does NOT own**: Raw crypto primitives (`crypto.rs`), WebAuthn signing (`webauthn.rs`),
//!   SSH wire framing (`ssh_agent.rs`), or any third-party browser/app cookie/login stores.
//! - **Safety invariants**: All writes go through `fs_safe::ensure_owned_private_dir` (`0o700`) and
//!   `fs_safe::atomic_write_bytes_strict` (`0o600`, `O_NOFOLLOW`, `sync_all()`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::fs_safe;

use super::PasskeyError;
use super::crypto::{
    KEY_LEN, KdfParams, NONCE_LEN, SALT_LEN, SensitiveBytes, aead_open, aead_seal,
    derive_key_argon2id, random_bytes, sha256_bytes,
};
use super::hw_probe::MasterKeyBackend;

const VAULT_FORMAT_VERSION: u32 = 1;
const BACKUP_FORMAT_MAGIC: &str = "niridesk-passkey-backup-v1";
const MAX_VAULT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const VAULT_REL_PATH: &str = "niridesk/passkeys.vault";
const CONFIG_REL_PATH: &str = "niridesk/passkey-config.json";

/// Public-key algorithm supported for WebAuthn / CTAP 2.1 platform credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PasskeyAlgorithm {
    /// ECDSA over NIST P-256 with SHA-256 (COSE alg `-7`).
    Es256,
    /// EdDSA over Curve25519 (COSE alg `-8`).
    Ed25519,
}

/// Public-key algorithm supported by the built-in OpenSSH agent bridge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SshKeyAlgorithm {
    /// Standard OpenSSH `ssh-ed25519`.
    SshEd25519,
    /// Hardware-style user-verified `sk-ssh-ed25519@openssh.com`.
    SkSshEd25519,
}

/// Non-secret metadata for a stored WebAuthn passkey (safe to display in Studio Domain 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyPublicRecord {
    pub credential_id_b64: String,
    pub rp_id: String,
    pub rp_name: String,
    pub user_id_b64: String,
    pub user_name: String,
    pub user_display_name: String,
    pub algorithm: PasskeyAlgorithm,
    pub cose_public_key_b64: String,
    pub sign_count: u32,
    pub created_at_ms: u64,
    pub last_used_at_ms: Option<u64>,
}

/// Non-secret metadata for a stored OpenSSH key (safe to display in Studio Domain 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshKeyPublicRecord {
    pub key_id: String,
    pub comment: String,
    pub algorithm: SshKeyAlgorithm,
    pub application: Option<String>,
    pub public_key_openssh: String,
    pub public_key_blob_b64: String,
    pub fingerprint_sha256: String,
    pub sign_count: u32,
    pub created_at_ms: u64,
    pub last_used_at_ms: Option<u64>,
}

/// Cleartext (but AAD-authenticated!) public index stored in the vault envelope.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyPublicIndex {
    pub passkeys: Vec<PasskeyPublicRecord>,
    pub ssh_keys: Vec<SshKeyPublicRecord>,
}

/// Encrypted secret payload holding PKCS#8 private keys keyed by `credential_id_b64` / `key_id`.
#[derive(Default, Serialize, Deserialize)]
pub struct PasskeyVaultSecrets {
    pub passkey_pkcs8_b64: HashMap<String, String>,
    pub ssh_pkcs8_b64: HashMap<String, String>,
}

impl Drop for PasskeyVaultSecrets {
    fn drop(&mut self) {
        for v in self.passkey_pkcs8_b64.values_mut() {
            v.zeroize();
        }
        self.passkey_pkcs8_b64.clear();
        for v in self.ssh_pkcs8_b64.values_mut() {
            v.zeroize();
        }
        self.ssh_pkcs8_b64.clear();
    }
}

/// On-disk JSON envelope for `$XDG_DATA_HOME/niridesk/passkeys.vault`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyVaultEnvelope {
    pub version: u32,
    pub backend: MasterKeyBackend,
    pub kdf: KdfParams,
    pub salt_b64: String,
    pub nonce_b64: String,
    pub public_index: PasskeyPublicIndex,
    pub ciphertext_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EncryptedBackupEnvelope {
    magic: String,
    version: u32,
    kdf: KdfParams,
    salt_b64: String,
    nonce_b64: String,
    public_index: PasskeyPublicIndex,
    ciphertext_b64: String,
}

#[derive(Serialize, Deserialize)]
struct BackupPlaintext {
    public_index: PasskeyPublicIndex,
    secrets: PasskeyVaultSecrets,
}

/// Persistent non-secret configuration for the passkey & SSH agent subsystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasskeyVaultConfig {
    pub ssh_agent_enabled: bool,
    pub unlock_latch_secs: u64,
    pub preferred_backend: MasterKeyBackend,
}

impl Default for PasskeyVaultConfig {
    fn default() -> Self {
        Self {
            ssh_agent_enabled: false,
            unlock_latch_secs: 300,
            preferred_backend: MasterKeyBackend::SecretService,
        }
    }
}

pub(super) fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Default vault location under `$XDG_DATA_HOME/niridesk/passkeys.vault`.
pub fn default_passkey_vault_path() -> Result<PathBuf, PasskeyError> {
    let data = fs_safe::resolve_xdg_dir_strict("XDG_DATA_HOME", ".local/share")?;
    Ok(data.join(VAULT_REL_PATH))
}

/// Default config location under `$XDG_STATE_HOME/niridesk/passkey-config.json`.
pub fn default_passkey_config_path() -> Result<PathBuf, PasskeyError> {
    let state = fs_safe::resolve_xdg_dir_strict("XDG_STATE_HOME", ".local/state")?;
    Ok(state.join(CONFIG_REL_PATH))
}

/// Load non-secret passkey configuration, falling back to defaults when missing or corrupt.
pub fn load_passkey_config(path: &Path) -> PasskeyVaultConfig {
    let Ok(raw) = fs_safe::read_string_bounded_strict(path, 64 * 1024, true) else {
        return PasskeyVaultConfig::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

/// Atomically persist non-secret passkey configuration (`0o600`, `O_NOFOLLOW`).
pub fn save_passkey_config(path: &Path, cfg: &PasskeyVaultConfig) -> Result<(), PasskeyError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs_safe::ensure_owned_private_dir(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(cfg)
        .map_err(|e| PasskeyError::Validation(format!("serialize passkey config failed: {e}")))?;
    fs_safe::atomic_write_bytes_strict(path, &bytes, 0o600, true)?;
    Ok(())
}

fn build_vault_aad(
    version: u32,
    backend: MasterKeyBackend,
    kdf: KdfParams,
    salt: &[u8; SALT_LEN],
    public_index: &PasskeyPublicIndex,
) -> Result<[u8; 32], PasskeyError> {
    let idx_json = serde_json::to_vec(public_index)
        .map_err(|e| PasskeyError::Validation(format!("canonical index JSON failed: {e}")))?;
    let backend_json = serde_json::to_vec(&backend)
        .map_err(|e| PasskeyError::Validation(format!("backend encode failed: {e}")))?;
    let mut buf = Vec::with_capacity(64 + idx_json.len());
    buf.extend_from_slice(b"niridesk-passkeys-aad-v1|");
    buf.extend_from_slice(&version.to_be_bytes());
    buf.extend_from_slice(&backend_json);
    buf.extend_from_slice(&kdf.mem_kib.to_be_bytes());
    buf.extend_from_slice(&kdf.iterations.to_be_bytes());
    buf.extend_from_slice(&kdf.parallelism.to_be_bytes());
    buf.extend_from_slice(salt);
    buf.extend_from_slice(&idx_json);
    Ok(sha256_bytes(&buf))
}

fn decode_fixed<const N: usize>(b64: &str, label: &str) -> Result<[u8; N], PasskeyError> {
    let raw = B64
        .decode(b64.trim())
        .map_err(|_| PasskeyError::TamperedVault)?;
    raw.try_into()
        .map_err(|_| PasskeyError::Validation(format!("invalid {label} length")))
}

fn read_envelope(path: &Path) -> Result<PasskeyVaultEnvelope, PasskeyError> {
    let raw = match fs_safe::read_bytes_bounded_strict(path, MAX_VAULT_FILE_BYTES as usize, true) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            // `fs_safe` maps `ELOOP` to `PermissionDenied` without preserving `raw_os_error`.
            if err.raw_os_error() == Some(libc::ELOOP)
                || std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink())
            {
                return Err(PasskeyError::Validation("refusing to open symlinked passkey vault".into()));
            }
            return Err(err.into());
        }
        Err(err) if err.kind() == std::io::ErrorKind::InvalidData => {
            return Err(PasskeyError::TamperedVault);
        }
        Err(err) => return Err(err.into()),
    };
    let env: PasskeyVaultEnvelope =
        serde_json::from_slice(&raw).map_err(|_| PasskeyError::TamperedVault)?;
    if env.version != VAULT_FORMAT_VERSION {
        return Err(PasskeyError::Validation(format!(
            "unsupported passkey vault version: {}",
            env.version
        )));
    }
    env.kdf.validate()?;
    Ok(env)
}

/// Active unlocked in-memory vault holding the derived master key and zeroize-on-drop secrets.
pub struct UnlockedVault {
    pub path: PathBuf,
    pub backend: MasterKeyBackend,
    pub kdf: KdfParams,
    pub salt: [u8; SALT_LEN],
    pub master_key: SensitiveBytes,
    pub public_index: PasskeyPublicIndex,
    pub secrets: PasskeyVaultSecrets,
}

impl UnlockedVault {
    /// Atomically seal and persist the vault to disk with `0o600` permissions and `O_NOFOLLOW`.
    pub fn save(&self) -> Result<(), PasskeyError> {
        let aad = build_vault_aad(
            VAULT_FORMAT_VERSION,
            self.backend,
            self.kdf,
            &self.salt,
            &self.public_index,
        )?;
        let mut pt = serde_json::to_vec(&self.secrets)
            .map_err(|e| PasskeyError::Crypto(format!("serialize secrets failed: {e}")))?;
        let mut key_arr = self.master_key.to_key_array().inspect_err(|_| pt.zeroize())?;
        let seal_res = aead_seal(&key_arr, &aad, &pt);
        key_arr.zeroize();
        pt.zeroize();
        let (nonce, ct) = seal_res?;

        let env = PasskeyVaultEnvelope {
            version: VAULT_FORMAT_VERSION,
            backend: self.backend,
            kdf: self.kdf,
            salt_b64: B64.encode(self.salt),
            nonce_b64: B64.encode(nonce),
            public_index: self.public_index.clone(),
            ciphertext_b64: B64.encode(ct),
        };
        let bytes = serde_json::to_vec_pretty(&env)
            .map_err(|e| PasskeyError::Crypto(format!("serialize vault envelope failed: {e}")))?;
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs_safe::ensure_owned_private_dir(parent)?;
        }
        fs_safe::atomic_write_bytes_strict(&self.path, &bytes, 0o600, true)?;
        Ok(())
    }

    /// Revoke and delete a stored WebAuthn passkey by base64 credential ID.
    pub fn revoke_passkey(&mut self, cred_id_b64: &str) -> Result<bool, PasskeyError> {
        let before = self.public_index.passkeys.len();
        self.public_index
            .passkeys
            .retain(|r| r.credential_id_b64 != cred_id_b64);
        if let Some(mut s) = self.secrets.passkey_pkcs8_b64.remove(cred_id_b64) {
            s.zeroize();
        }
        Ok(self.public_index.passkeys.len() < before)
    }

    /// Revoke and delete a stored OpenSSH key by `key_id`.
    pub fn delete_ssh_key(&mut self, key_id: &str) -> Result<bool, PasskeyError> {
        let before = self.public_index.ssh_keys.len();
        self.public_index.ssh_keys.retain(|r| r.key_id != key_id);
        if let Some(mut s) = self.secrets.ssh_pkcs8_b64.remove(key_id) {
            s.zeroize();
        }
        Ok(self.public_index.ssh_keys.len() < before)
    }

    /// Export a portable encrypted backup sealed with an independent Argon2id passphrase.
    pub fn export_encrypted_backup(
        &self,
        backup_passphrase: &[u8],
        kdf: KdfParams,
    ) -> Result<Vec<u8>, PasskeyError> {
        if backup_passphrase.is_empty() {
            return Err(PasskeyError::Validation(
                "backup passphrase must not be empty".into(),
            ));
        }
        let salt: [u8; SALT_LEN] = random_bytes()?;
        let backup_key = derive_key_argon2id(backup_passphrase, &salt, kdf)?;
        let payload = BackupPlaintext {
            public_index: self.public_index.clone(),
            secrets: PasskeyVaultSecrets {
                passkey_pkcs8_b64: self.secrets.passkey_pkcs8_b64.clone(),
                ssh_pkcs8_b64: self.secrets.ssh_pkcs8_b64.clone(),
            },
        };
        let mut pt = serde_json::to_vec(&payload)
            .map_err(|e| PasskeyError::Crypto(format!("serialize backup failed: {e}")))?;
        let aad = build_vault_aad(
            VAULT_FORMAT_VERSION,
            MasterKeyBackend::Argon2idPassphrase,
            kdf,
            &salt,
            &self.public_index,
        )
        .inspect_err(|_| pt.zeroize())?;
        let mut key_arr = backup_key.to_key_array().inspect_err(|_| pt.zeroize())?;
        let seal_res = aead_seal(&key_arr, &aad, &pt);
        key_arr.zeroize();
        pt.zeroize();
        let (nonce, ct) = seal_res?;
        let env = EncryptedBackupEnvelope {
            magic: BACKUP_FORMAT_MAGIC.to_string(),
            version: VAULT_FORMAT_VERSION,
            kdf,
            salt_b64: B64.encode(salt),
            nonce_b64: B64.encode(nonce),
            public_index: self.public_index.clone(),
            ciphertext_b64: B64.encode(ct),
        };
        serde_json::to_vec_pretty(&env)
            .map_err(|e| PasskeyError::Crypto(format!("encode backup envelope failed: {e}")))
    }
}

/// Stateless filesystem entrypoints for inspecting, creating, opening, and restoring vaults.
pub struct PasskeyVaultStore;

impl PasskeyVaultStore {
    /// Read only the non-secret public index without unlocking secrets.
    pub fn read_public_index(path: &Path) -> Result<PasskeyPublicIndex, PasskeyError> {
        Ok(read_envelope(path)?.public_index)
    }

    /// Create and immediately persist a brand-new encrypted vault derived via Argon2id.
    pub fn create_with_passphrase(
        path: &Path,
        passphrase: &[u8],
        backend: MasterKeyBackend,
        kdf: KdfParams,
    ) -> Result<UnlockedVault, PasskeyError> {
        if passphrase.is_empty() {
            return Err(PasskeyError::Validation(
                "vault passphrase must not be empty".into(),
            ));
        }
        let salt: [u8; SALT_LEN] = random_bytes()?;
        let master_key = derive_key_argon2id(passphrase, &salt, kdf)?;
        let vault = UnlockedVault {
            path: path.to_path_buf(),
            backend,
            kdf,
            salt,
            master_key,
            public_index: PasskeyPublicIndex::default(),
            secrets: PasskeyVaultSecrets::default(),
        };
        vault.save()?;
        Ok(vault)
    }

    /// Open and authenticate an existing vault using a user passphrase.
    pub fn open_with_passphrase(path: &Path, passphrase: &[u8]) -> Result<UnlockedVault, PasskeyError> {
        let env = read_envelope(path)?;
        let salt: [u8; SALT_LEN] = decode_fixed(&env.salt_b64, "salt")?;
        let master_key = derive_key_argon2id(passphrase, &salt, env.kdf)?;
        Self::open_envelope_with_key(path, env, salt, master_key)
    }

    /// Open and authenticate an existing vault using a pre-unwrapped 32-byte master key
    /// (e.g. from Secret Service or TPM 2.0).
    pub fn open_with_master_key(
        path: &Path,
        master_key: SensitiveBytes,
    ) -> Result<UnlockedVault, PasskeyError> {
        let env = read_envelope(path)?;
        let salt: [u8; SALT_LEN] = decode_fixed(&env.salt_b64, "salt")?;
        Self::open_envelope_with_key(path, env, salt, master_key)
    }

    fn open_envelope_with_key(
        path: &Path,
        env: PasskeyVaultEnvelope,
        salt: [u8; SALT_LEN],
        master_key: SensitiveBytes,
    ) -> Result<UnlockedVault, PasskeyError> {
        let nonce: [u8; NONCE_LEN] = decode_fixed(&env.nonce_b64, "nonce")?;
        let ct = B64
            .decode(env.ciphertext_b64.trim())
            .map_err(|_| PasskeyError::TamperedVault)?;
        let aad = build_vault_aad(env.version, env.backend, env.kdf, &salt, &env.public_index)?;
        let mut key_arr: [u8; KEY_LEN] = master_key.to_key_array()?;
        let pt_res = aead_open(&key_arr, &nonce, &aad, &ct);
        key_arr.zeroize();
        let pt = pt_res?;
        let secrets: PasskeyVaultSecrets =
            serde_json::from_slice(pt.as_bytes()).map_err(|_| PasskeyError::TamperedVault)?;
        Ok(UnlockedVault {
            path: path.to_path_buf(),
            backend: env.backend,
            kdf: env.kdf,
            salt,
            master_key,
            public_index: env.public_index,
            secrets,
        })
    }

    /// Decrypt and authenticate an exported offline backup bundle.
    pub fn import_encrypted_backup(
        backup_bytes: &[u8],
        backup_passphrase: &[u8],
    ) -> Result<(PasskeyPublicIndex, PasskeyVaultSecrets), PasskeyError> {
        if backup_bytes.len() as u64 > MAX_VAULT_FILE_BYTES {
            return Err(PasskeyError::TamperedVault);
        }
        let env: EncryptedBackupEnvelope =
            serde_json::from_slice(backup_bytes).map_err(|_| PasskeyError::TamperedVault)?;
        if env.magic != BACKUP_FORMAT_MAGIC || env.version != VAULT_FORMAT_VERSION {
            return Err(PasskeyError::Validation("unrecognized passkey backup format".into()));
        }
        env.kdf.validate()?;
        let salt: [u8; SALT_LEN] = decode_fixed(&env.salt_b64, "backup salt")?;
        let nonce: [u8; NONCE_LEN] = decode_fixed(&env.nonce_b64, "backup nonce")?;
        let ct = B64
            .decode(env.ciphertext_b64.trim())
            .map_err(|_| PasskeyError::TamperedVault)?;
        let key = derive_key_argon2id(backup_passphrase, &salt, env.kdf)?;
        let aad = build_vault_aad(
            env.version,
            MasterKeyBackend::Argon2idPassphrase,
            env.kdf,
            &salt,
            &env.public_index,
        )?;
        let mut key_arr = key.to_key_array()?;
        let pt_res = aead_open(&key_arr, &nonce, &aad, &ct);
        key_arr.zeroize();
        let pt = pt_res?;
        let payload: BackupPlaintext =
            serde_json::from_slice(pt.as_bytes()).map_err(|_| PasskeyError::TamperedVault)?;
        Ok((payload.public_index, payload.secrets))
    }
}
