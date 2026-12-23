//! CTAP 2.1 binary command dispatcher (`GetInfo`, `MakeCredential`, `GetAssertion`).
//!
//! - **What this file owns**:
//!   - [`Ctap2Status`] status bytes matching the FIDO CTAP 2.1 specification.
//!   - [`dispatch_ctap2_command`]: total, panic-free framing dispatcher over `[cmd_byte, cbor...]`.
//! - **Explicitly does NOT own**: Vault storage (`vault.rs`), cryptographic signing (`webauthn.rs`),
//!   or HID/UHID transport loops.
//! - **Safety invariants**: Zero `unsafe`, zero panics on truncated/malformed/fuzzed frames.

use super::PasskeyError;
use super::cbor::{CborValue, decode_cbor, encode_cbor};
use super::vault::{PasskeyAlgorithm, UnlockedVault};
use super::webauthn::{
    GetAssertionRequest, MakeCredentialRequest, NIRIDESK_AAGUID, authenticator_get_assertion,
    authenticator_make_credential,
};

const CMD_MAKE_CREDENTIAL: u8 = 0x01;
const CMD_GET_ASSERTION: u8 = 0x02;
const CMD_GET_INFO: u8 = 0x04;

/// CTAP 2.1 status codes returned as the first byte of every response frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Ctap2Status {
    Ok = 0x00,
    InvalidCommand = 0x01,
    InvalidParameter = 0x02,
    InvalidLength = 0x03,
    InvalidCbor = 0x12,
    CredentialExcluded = 0x19,
    OperationDenied = 0x27,
    NoCredentials = 0x2E,
    UvInvalid = 0x33,
    UvRequired = 0x36,
}

fn status_only(status: Ctap2Status) -> Vec<u8> {
    vec![status as u8]
}

fn status_with_cbor(status: Ctap2Status, value: &CborValue) -> Vec<u8> {
    match encode_cbor(value) {
        Ok(mut body) => {
            let mut out = Vec::with_capacity(1 + body.len());
            out.push(status as u8);
            out.append(&mut body);
            out
        }
        Err(_) => status_only(Ctap2Status::InvalidCbor),
    }
}

fn map_error_to_status(err: PasskeyError) -> Ctap2Status {
    match err {
        PasskeyError::InvalidCbor(_) => Ctap2Status::InvalidCbor,
        PasskeyError::InvalidRpId(_) | PasskeyError::Validation(_) => Ctap2Status::InvalidParameter,
        PasskeyError::CredentialExcluded => Ctap2Status::CredentialExcluded,
        PasskeyError::CredentialNotFound => Ctap2Status::NoCredentials,
        PasskeyError::UserVerificationRequired => Ctap2Status::UvRequired,
        PasskeyError::UserCancelled => Ctap2Status::OperationDenied,
        _ => Ctap2Status::InvalidParameter,
    }
}

fn parse_descriptor_ids(list: Option<&CborValue>) -> Vec<Vec<u8>> {
    let Some(items) = list.and_then(CborValue::as_array) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    for item in items {
        if let Some(id) = item.map_get_text("id").and_then(CborValue::as_bytes) {
            ids.push(id.to_vec());
        }
    }
    ids
}

fn handle_get_info() -> Vec<u8> {
    let info = CborValue::Map(vec![
        (
            CborValue::Unsigned(1),
            CborValue::Array(vec![
                CborValue::Text("FIDO_2_0".into()),
                CborValue::Text("FIDO_2_1".into()),
            ]),
        ),
        (CborValue::Unsigned(3), CborValue::Bytes(NIRIDESK_AAGUID.to_vec())),
        (
            CborValue::Unsigned(4),
            CborValue::Map(vec![
                (CborValue::Text("rk".into()), CborValue::Bool(true)),
                (CborValue::Text("up".into()), CborValue::Bool(true)),
                (CborValue::Text("uv".into()), CborValue::Bool(true)),
            ]),
        ),
        (CborValue::Unsigned(5), CborValue::Unsigned(1200)),
    ]);
    status_with_cbor(Ctap2Status::Ok, &info)
}

fn handle_make_credential(vault: &mut UnlockedVault, payload: &[u8], user_verified: bool) -> Vec<u8> {
    if !user_verified {
        return status_only(Ctap2Status::OperationDenied);
    }
    let map = match decode_cbor(payload) {
        Ok(v) if v.as_map().is_some() => v,
        _ => return status_only(Ctap2Status::InvalidCbor),
    };
    let Some(cdh_slice) = map.map_get_int(1).and_then(CborValue::as_bytes) else {
        return status_only(Ctap2Status::InvalidParameter);
    };
    let Ok(client_data_hash): Result<[u8; 32], _> = cdh_slice.try_into() else {
        return status_only(Ctap2Status::InvalidLength);
    };
    let Some(rp) = map.map_get_int(2) else {
        return status_only(Ctap2Status::InvalidParameter);
    };
    let Some(rp_id) = rp.map_get_text("id").and_then(CborValue::as_text) else {
        return status_only(Ctap2Status::InvalidParameter);
    };
    let rp_name = rp
        .map_get_text("name")
        .and_then(CborValue::as_text)
        .unwrap_or(rp_id);
    let Some(user) = map.map_get_int(3) else {
        return status_only(Ctap2Status::InvalidParameter);
    };
    let Some(user_id) = user.map_get_text("id").and_then(CborValue::as_bytes) else {
        return status_only(Ctap2Status::InvalidParameter);
    };
    let user_name = user
        .map_get_text("name")
        .and_then(CborValue::as_text)
        .unwrap_or("user");
    let user_display_name = user
        .map_get_text("displayName")
        .and_then(CborValue::as_text)
        .unwrap_or(user_name);

    let mut algorithm = PasskeyAlgorithm::Es256;
    if let Some(params) = map.map_get_int(4).and_then(CborValue::as_array) {
        let mut chosen = None;
        for entry in params {
            match entry.map_get_text("alg").and_then(CborValue::as_i64) {
                Some(-7) => {
                    chosen = Some(PasskeyAlgorithm::Es256);
                    break;
                }
                Some(-8) => {
                    chosen = Some(PasskeyAlgorithm::Ed25519);
                    break;
                }
                _ => {}
            }
        }
        let Some(alg) = chosen else {
            return status_only(Ctap2Status::InvalidParameter);
        };
        algorithm = alg;
    }

    let exclude_credentials = parse_descriptor_ids(map.map_get_int(5));
    let req = MakeCredentialRequest {
        rp_id: rp_id.to_string(),
        rp_name: rp_name.to_string(),
        user_id: user_id.to_vec(),
        user_name: user_name.to_string(),
        user_display_name: user_display_name.to_string(),
        client_data_hash,
        algorithm,
        exclude_credentials,
        require_uv: true,
        user_verified,
    };

    match authenticator_make_credential(vault, &req) {
        Ok(res) => {
            let body = CborValue::Map(vec![
                (CborValue::Unsigned(1), CborValue::Text("none".into())),
                (CborValue::Unsigned(2), CborValue::Bytes(res.auth_data)),
                (CborValue::Unsigned(3), CborValue::Map(Vec::new())),
            ]);
            status_with_cbor(Ctap2Status::Ok, &body)
        }
        Err(e) => status_only(map_error_to_status(e)),
    }
}

fn handle_get_assertion(vault: &mut UnlockedVault, payload: &[u8], user_verified: bool) -> Vec<u8> {
    if !user_verified {
        return status_only(Ctap2Status::OperationDenied);
    }
    let map = match decode_cbor(payload) {
        Ok(v) if v.as_map().is_some() => v,
        _ => return status_only(Ctap2Status::InvalidCbor),
    };
    let Some(rp_id) = map.map_get_int(1).and_then(CborValue::as_text) else {
        return status_only(Ctap2Status::InvalidParameter);
    };
    let Some(cdh_slice) = map.map_get_int(2).and_then(CborValue::as_bytes) else {
        return status_only(Ctap2Status::InvalidParameter);
    };
    let Ok(client_data_hash): Result<[u8; 32], _> = cdh_slice.try_into() else {
        return status_only(Ctap2Status::InvalidLength);
    };
    let allow_credentials = parse_descriptor_ids(map.map_get_int(3));

    let req = GetAssertionRequest {
        rp_id: rp_id.to_string(),
        client_data_hash,
        allow_credentials,
        require_uv: true,
        user_verified,
    };

    match authenticator_get_assertion(vault, &req) {
        Ok(res) => {
            let body = CborValue::Map(vec![
                (
                    CborValue::Unsigned(1),
                    CborValue::Map(vec![
                        (CborValue::Text("id".into()), CborValue::Bytes(res.credential_id)),
                        (
                            CborValue::Text("type".into()),
                            CborValue::Text("public-key".into()),
                        ),
                    ]),
                ),
                (CborValue::Unsigned(2), CborValue::Bytes(res.auth_data)),
                (CborValue::Unsigned(3), CborValue::Bytes(res.signature)),
                (
                    CborValue::Unsigned(4),
                    CborValue::Map(vec![
                        (CborValue::Text("id".into()), CborValue::Bytes(res.user_id)),
                        (CborValue::Text("name".into()), CborValue::Text(res.user_name)),
                        (
                            CborValue::Text("displayName".into()),
                            CborValue::Text(res.user_display_name),
                        ),
                    ]),
                ),
            ]);
            status_with_cbor(Ctap2Status::Ok, &body)
        }
        Err(e) => status_only(map_error_to_status(e)),
    }
}

/// Dispatch one raw CTAP 2.1 command frame (`[cmd, ...cbor]`) and return `[status, ...cbor]`.
pub fn dispatch_ctap2_command(
    vault: &mut UnlockedVault,
    frame: &[u8],
    user_verified: bool,
) -> Vec<u8> {
    let Some((&cmd, payload)) = frame.split_first() else {
        return status_only(Ctap2Status::InvalidLength);
    };
    match cmd {
        CMD_GET_INFO => handle_get_info(),
        CMD_MAKE_CREDENTIAL => handle_make_credential(vault, payload, user_verified),
        CMD_GET_ASSERTION => handle_get_assertion(vault, payload, user_verified),
        _ => status_only(Ctap2Status::InvalidCommand),
    }
}
