//! W3C WebAuthn `ES256` (P-256) and `Ed25519` authenticator core with strict `rp_id` isolation.
//!
//! - **What this file owns**:
//!   - [`NIRIDESK_AAGUID`], [`validate_and_normalize_rp_id`].
//!   - [`authenticator_make_credential`], [`authenticator_get_assertion`].
//!   - Standalone [`verify_assertion_signature`] using `ring::signature::UnparsedPublicKey`.
//! - **Explicitly does NOT own**: Vault encryption (`vault.rs`), CTAP2 binary framing (`ctap2.rs`),
//!   or UI confirmation prompts (`niridesk-shell`).
//! - **Security invariants**:
//!   - Cross-site isolation: `authenticator_get_assertion` matches exact normalized `rp_id` AND
//!     `sha256(rp_id)` even when a caller supplies a foreign credential ID in `allow_credentials`.
//!   - Monotonic `sign_count` increments on every assertion to detect cloned authenticators.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ring::rand::SystemRandom;
use ring::signature::{
    ECDSA_P256_SHA256_ASN1, ECDSA_P256_SHA256_ASN1_SIGNING, ED25519, EcdsaKeyPair, Ed25519KeyPair,
    KeyPair, UnparsedPublicKey,
};
use zeroize::Zeroize;

use super::cbor::{
    CborValue, DecodedCoseKey, decode_cose_public_key, encode_cbor, encode_cose_ed25519_key,
    encode_cose_p256_key,
};
use super::crypto::{SensitiveBytes, constant_time_eq, random_bytes, sha256_bytes};
use super::vault::{PasskeyAlgorithm, PasskeyPublicRecord, UnlockedVault, now_unix_ms};
use super::{PasskeyError, is_bidi_or_format_char, sanitize_label_text};

/// Fixed 16-byte AAGUID identifying the NiriDesk Platform Passkey Authenticator.
pub const NIRIDESK_AAGUID: [u8; 16] = [
    0x4E, 0x49, 0x52, 0x49, 0x44, 0x45, 0x53, 0x4B,
    0x50, 0x41, 0x53, 0x53, 0x4B, 0x45, 0x59, 0x31,
];

const FLAG_UP: u8 = 0x01; // User Present
const FLAG_UV: u8 = 0x04; // User Verified
const FLAG_BE: u8 = 0x08; // Backup Eligible
const FLAG_AT: u8 = 0x40; // Attested Credential Data included
const MAX_LABEL_CHARS: usize = 128;

/// Validate and normalize a WebAuthn Relying Party ID (strict ASCII hostname, no scheme/port/path/IP).
pub fn validate_and_normalize_rp_id(raw: &str) -> Result<String, PasskeyError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(PasskeyError::InvalidRpId("RP ID must be 1..=253 ASCII bytes".into()));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || is_bidi_or_format_char(c))
    {
        return Err(PasskeyError::InvalidRpId(
            "RP ID contains whitespace, control, or bidi chars".into(),
        ));
    }
    if trimmed.contains('/')
        || trimmed.contains(':')
        || trimmed.contains('@')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
        || trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.contains("..")
    {
        return Err(PasskeyError::InvalidRpId(
            "RP ID must be a bare hostname without scheme, port, path, or empty labels".into(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.parse::<std::net::IpAddr>().is_ok() {
        return Err(PasskeyError::InvalidRpId("IP literals are not valid WebAuthn RP IDs".into()));
    }
    for label in lower.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(PasskeyError::InvalidRpId("DNS label length must be 1..=63".into()));
        }
        if label.starts_with('-') || label.ends_with('-') {
            return Err(PasskeyError::InvalidRpId("DNS label cannot start or end with '-'".into()));
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(PasskeyError::InvalidRpId(
                "RP ID contains non-hostname characters".into(),
            ));
        }
    }
    Ok(lower)
}

/// Request parameters for creating a new resident WebAuthn credential.
#[derive(Debug, Clone)]
pub struct MakeCredentialRequest {
    pub rp_id: String,
    pub rp_name: String,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub user_display_name: String,
    pub client_data_hash: [u8; 32],
    pub algorithm: PasskeyAlgorithm,
    pub exclude_credentials: Vec<Vec<u8>>,
    pub require_uv: bool,
    pub user_verified: bool,
}

/// Output produced by [`authenticator_make_credential`].
#[derive(Debug, Clone)]
pub struct MakeCredentialResponse {
    pub credential_id: Vec<u8>,
    pub auth_data: Vec<u8>,
    pub attestation_object_cbor: Vec<u8>,
    pub cose_public_key: Vec<u8>,
    pub record: PasskeyPublicRecord,
}

/// Request parameters for signing a WebAuthn authentication challenge.
#[derive(Debug, Clone)]
pub struct GetAssertionRequest {
    pub rp_id: String,
    pub client_data_hash: [u8; 32],
    pub allow_credentials: Vec<Vec<u8>>,
    pub require_uv: bool,
    pub user_verified: bool,
}

/// Output produced by [`authenticator_get_assertion`].
#[derive(Debug, Clone)]
pub struct GetAssertionResponse {
    pub credential_id: Vec<u8>,
    pub auth_data: Vec<u8>,
    pub signature: Vec<u8>,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub user_display_name: String,
    pub sign_count: u32,
}

/// Generate a new WebAuthn resident passkey, store it in `vault`, and return `attestationObject`.
pub fn authenticator_make_credential(
    vault: &mut UnlockedVault,
    req: &MakeCredentialRequest,
) -> Result<MakeCredentialResponse, PasskeyError> {
    if req.require_uv && !req.user_verified {
        return Err(PasskeyError::UserVerificationRequired);
    }
    let rp_id = validate_and_normalize_rp_id(&req.rp_id)?;
    if req.user_id.is_empty() || req.user_id.len() > 64 {
        return Err(PasskeyError::Validation("user_id must be 1..=64 bytes".into()));
    }
    let user_name = sanitize_label_text(&req.user_name, MAX_LABEL_CHARS);
    if user_name.is_empty() {
        return Err(PasskeyError::Validation("user_name must not be empty".into()));
    }
    let rp_name_san = sanitize_label_text(&req.rp_name, MAX_LABEL_CHARS);
    let rp_name = if rp_name_san.is_empty() {
        rp_id.clone()
    } else {
        rp_name_san
    };
    let display_san = sanitize_label_text(&req.user_display_name, MAX_LABEL_CHARS);
    let user_display_name = if display_san.is_empty() {
        user_name.clone()
    } else {
        display_san
    };

    // Reject duplicate excluded credentials belonging to this RP ID.
    for existing in &vault.public_index.passkeys {
        if existing.rp_id != rp_id {
            continue;
        }
        if let Ok(existing_id) = B64.decode(&existing.credential_id_b64)
            && req
                .exclude_credentials
                .iter()
                .any(|ex| constant_time_eq(ex, &existing_id))
        {
            return Err(PasskeyError::CredentialExcluded);
        }
    }

    let rng = SystemRandom::new();
    let (pkcs8_raw, cose_public_key) = match req.algorithm {
        PasskeyAlgorithm::Es256 => {
            let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
                .map_err(|_| PasskeyError::Crypto("P-256 keygen failed".into()))?;
            let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng)
                .map_err(|_| PasskeyError::Crypto("P-256 key parse failed".into()))?;
            let pub_sec1 = kp.public_key().as_ref();
            if pub_sec1.len() != 65 || pub_sec1[0] != 0x04 {
                return Err(PasskeyError::Crypto("unexpected P-256 public key format".into()));
            }
            let x: [u8; 32] = pub_sec1[1..33]
                .try_into()
                .map_err(|_| PasskeyError::Crypto("invalid P-256 x coord".into()))?;
            let y: [u8; 32] = pub_sec1[33..65]
                .try_into()
                .map_err(|_| PasskeyError::Crypto("invalid P-256 y coord".into()))?;
            (pkcs8.as_ref().to_vec(), encode_cose_p256_key(&x, &y)?)
        }
        PasskeyAlgorithm::Ed25519 => {
            let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
                .map_err(|_| PasskeyError::Crypto("Ed25519 keygen failed".into()))?;
            let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
                .map_err(|_| PasskeyError::Crypto("Ed25519 key parse failed".into()))?;
            let pub_arr: [u8; 32] = kp
                .public_key()
                .as_ref()
                .try_into()
                .map_err(|_| PasskeyError::Crypto("unexpected Ed25519 public key length".into()))?;
            (pkcs8.as_ref().to_vec(), encode_cose_ed25519_key(&pub_arr)?)
        }
    };

    let pkcs8_bytes = SensitiveBytes::new(pkcs8_raw);
    let cred_id: [u8; 32] = random_bytes()?;
    let cred_id_b64 = B64.encode(cred_id);
    let rp_id_hash = sha256_bytes(rp_id.as_bytes());
    let mut flags = FLAG_UP | FLAG_BE | FLAG_AT;
    if req.user_verified {
        flags |= FLAG_UV;
    }

    let mut auth_data = Vec::with_capacity(32 + 1 + 4 + 16 + 2 + 32 + cose_public_key.len());
    auth_data.extend_from_slice(&rp_id_hash);
    auth_data.push(flags);
    auth_data.extend_from_slice(&0_u32.to_be_bytes());
    auth_data.extend_from_slice(&NIRIDESK_AAGUID);
    auth_data.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
    auth_data.extend_from_slice(&cred_id);
    auth_data.extend_from_slice(&cose_public_key);

    let attestation_object_cbor = encode_cbor(&CborValue::Map(vec![
        (CborValue::Text("fmt".into()), CborValue::Text("none".into())),
        (CborValue::Text("attStmt".into()), CborValue::Map(Vec::new())),
        (CborValue::Text("authData".into()), CborValue::Bytes(auth_data.clone())),
    ]))?;

    let record = PasskeyPublicRecord {
        credential_id_b64: cred_id_b64.clone(),
        rp_id,
        rp_name,
        user_id_b64: B64.encode(&req.user_id),
        user_name,
        user_display_name,
        algorithm: req.algorithm,
        cose_public_key_b64: B64.encode(&cose_public_key),
        sign_count: 0,
        created_at_ms: now_unix_ms(),
        last_used_at_ms: None,
    };

    let pkcs8_b64 = B64.encode(pkcs8_bytes.as_bytes());
    drop(pkcs8_bytes);

    vault
        .secrets
        .passkey_pkcs8_b64
        .insert(cred_id_b64, pkcs8_b64);
    vault.public_index.passkeys.push(record.clone());

    Ok(MakeCredentialResponse {
        credential_id: cred_id.to_vec(),
        auth_data,
        attestation_object_cbor,
        cose_public_key,
        record,
    })
}

/// Sign a WebAuthn assertion challenge strictly scoped to the normalized `rp_id`.
pub fn authenticator_get_assertion(
    vault: &mut UnlockedVault,
    req: &GetAssertionRequest,
) -> Result<GetAssertionResponse, PasskeyError> {
    if req.require_uv && !req.user_verified {
        return Err(PasskeyError::UserVerificationRequired);
    }
    let rp_id = validate_and_normalize_rp_id(&req.rp_id)?;
    let rp_id_hash = sha256_bytes(rp_id.as_bytes());

    // Strict cross-site isolation: candidate MUST match exact `rp_id` AND `sha256(rp_id)`.
    let match_idx = vault.public_index.passkeys.iter().position(|rec| {
        if rec.rp_id != rp_id {
            return false;
        }
        if !constant_time_eq(&sha256_bytes(rec.rp_id.as_bytes()), &rp_id_hash) {
            return false;
        }
        if req.allow_credentials.is_empty() {
            return true;
        }
        B64.decode(&rec.credential_id_b64).ok().is_some_and(|cid| {
            req.allow_credentials
                .iter()
                .any(|allowed| constant_time_eq(allowed, &cid))
        })
    });
    let idx = match_idx.ok_or(PasskeyError::CredentialNotFound)?;

    let (cred_id_b64, algorithm, new_count, user_id, user_name, user_display_name) = {
        let rec = &vault.public_index.passkeys[idx];
        let next_count = rec
            .sign_count
            .checked_add(1)
            .ok_or_else(|| PasskeyError::Crypto("sign_count overflow".into()))?;
        let user_id = B64
            .decode(&rec.user_id_b64)
            .map_err(|_| PasskeyError::TamperedVault)?;
        (
            rec.credential_id_b64.clone(),
            rec.algorithm,
            next_count,
            user_id,
            rec.user_name.clone(),
            rec.user_display_name.clone(),
        )
    };

    let cred_id = B64
        .decode(&cred_id_b64)
        .map_err(|_| PasskeyError::TamperedVault)?;
    let pkcs8_b64 = vault
        .secrets
        .passkey_pkcs8_b64
        .get(&cred_id_b64)
        .ok_or(PasskeyError::TamperedVault)?;
    let mut pkcs8 = B64
        .decode(pkcs8_b64)
        .map_err(|_| PasskeyError::TamperedVault)?;

    let mut flags = FLAG_UP | FLAG_BE;
    if req.user_verified {
        flags |= FLAG_UV;
    }
    let mut auth_data = Vec::with_capacity(37);
    auth_data.extend_from_slice(&rp_id_hash);
    auth_data.push(flags);
    auth_data.extend_from_slice(&new_count.to_be_bytes());

    let mut signed_msg = Vec::with_capacity(auth_data.len() + req.client_data_hash.len());
    signed_msg.extend_from_slice(&auth_data);
    signed_msg.extend_from_slice(&req.client_data_hash);

    let rng = SystemRandom::new();
    let sig_res = match algorithm {
        PasskeyAlgorithm::Es256 => {
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &pkcs8, &rng)
                .map_err(|_| ring::error::Unspecified)
                .and_then(|kp| kp.sign(&rng, &signed_msg))
                .map(|s| s.as_ref().to_vec())
                .map_err(|_| PasskeyError::Crypto("P-256 assertion sign failed".into()))
        }
        PasskeyAlgorithm::Ed25519 => Ed25519KeyPair::from_pkcs8(&pkcs8)
            .map(|kp| kp.sign(&signed_msg).as_ref().to_vec())
            .map_err(|_| PasskeyError::Crypto("Ed25519 assertion sign failed".into())),
    };
    pkcs8.zeroize();
    let signature = sig_res?;
    vault.public_index.passkeys[idx].sign_count = new_count;
    vault.public_index.passkeys[idx].last_used_at_ms = Some(now_unix_ms());

    Ok(GetAssertionResponse {
        credential_id: cred_id,
        auth_data,
        signature,
        user_id,
        user_name,
        user_display_name,
        sign_count: new_count,
    })
}

/// Standalone cryptographic verifier for WebAuthn assertions (`auth_data || client_data_hash`).
pub fn verify_assertion_signature(
    algorithm: PasskeyAlgorithm,
    cose_public_key: &[u8],
    auth_data: &[u8],
    client_data_hash: &[u8; 32],
    signature: &[u8],
) -> Result<(), PasskeyError> {
    let decoded = decode_cose_public_key(cose_public_key)?;
    let mut msg = Vec::with_capacity(auth_data.len() + client_data_hash.len());
    msg.extend_from_slice(auth_data);
    msg.extend_from_slice(client_data_hash);

    match (algorithm, decoded) {
        (PasskeyAlgorithm::Es256, DecodedCoseKey::P256Sec1(sec1)) => {
            UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, sec1)
                .verify(&msg, signature)
                .map_err(|_| PasskeyError::Crypto("ES256 signature verification failed".into()))
        }
        (PasskeyAlgorithm::Ed25519, DecodedCoseKey::Ed25519(pub_b)) => {
            UnparsedPublicKey::new(&ED25519, pub_b)
                .verify(&msg, signature)
                .map_err(|_| PasskeyError::Crypto("Ed25519 signature verification failed".into()))
        }
        _ => Err(PasskeyError::Crypto("COSE public key algorithm mismatch".into())),
    }
}
