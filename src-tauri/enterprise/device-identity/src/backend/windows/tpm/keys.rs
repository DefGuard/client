use sha2::{Digest, Sha256};
use tpm2_protocol::{
    basic::{TpmHandle, TpmUint16},
    data::{
        Tpm2bData, Tpm2bDigest, Tpm2bPrivate, Tpm2bPublic, Tpm2bSensitiveCreate, TpmAlgId,
        TpmEccCurve, TpmRc, TpmRcBase, TpmRh, TpmaObject, TpmlPcrSelection, TpmsEccParms,
        TpmsEccPoint, TpmsSchemeHash, TpmsSensitiveCreate, TpmtEccScheme, TpmtKdfScheme,
        TpmtPublic, TpmtSymDef, TpmtSymDefObject, TpmuAsymScheme, TpmuPublicId, TpmuPublicParms,
        TpmuSymKeyBits, TpmuSymMode,
    },
    frame::{
        TpmCreateCommand, TpmCreateResponse, TpmLoadCommand, TpmLoadResponse, TpmReadPublicCommand,
        TpmReadPublicResponse,
    },
};

use tracing::{debug, info, warn};

use super::{
    map_identity_rc, map_tpm_rc, marshal, password_auth, raw_capabilities, receive,
    send_authenticated, send_with_sessions_and_tpm_error, with_primary, with_transient_response,
    Transport,
};
use crate::{DeviceIdentityError, StorageParent, TpmKeyBlobs};

pub(super) fn aes_128_cfb() -> TpmtSymDefObject {
    TpmtSymDef {
        algorithm: TpmAlgId::Aes,
        key_bits: TpmuSymKeyBits::Aes(TpmUint16::from(128)),
        mode: TpmuSymMode::Aes(TpmAlgId::Cfb),
    }
}

pub(super) fn null_symmetric() -> TpmtSymDef {
    TpmtSymDef {
        algorithm: TpmAlgId::Null,
        key_bits: TpmuSymKeyBits::Null,
        mode: TpmuSymMode::Null,
    }
}

pub(super) fn storage_template() -> TpmtPublic {
    TpmtPublic {
        object_type: TpmAlgId::Ecc,
        name_alg: TpmAlgId::Sha256,
        object_attributes: TpmaObject::FIXED_TPM
            | TpmaObject::FIXED_PARENT
            | TpmaObject::SENSITIVE_DATA_ORIGIN
            | TpmaObject::USER_WITH_AUTH
            | TpmaObject::NO_DA
            | TpmaObject::RESTRICTED
            | TpmaObject::DECRYPT,
        auth_policy: Tpm2bDigest::new(),
        parameters: TpmuPublicParms::Ecc(TpmsEccParms {
            symmetric: aes_128_cfb(),
            scheme: TpmtEccScheme::default(),
            curve_id: TpmEccCurve::NistP256,
            kdf: TpmtKdfScheme::default(),
        }),
        unique: TpmuPublicId::Ecc(TpmsEccPoint::default()),
    }
}

pub(super) enum SigningKey {
    Attestation,
    Identity,
}

pub(super) fn signing_template(key: SigningKey) -> TpmtPublic {
    let mut attributes = TpmaObject::FIXED_TPM
        | TpmaObject::FIXED_PARENT
        | TpmaObject::SENSITIVE_DATA_ORIGIN
        | TpmaObject::USER_WITH_AUTH
        | TpmaObject::NO_DA
        | TpmaObject::SIGN_ENCRYPT;
    if matches!(key, SigningKey::Attestation) {
        attributes |= TpmaObject::RESTRICTED;
    }
    TpmtPublic {
        object_type: TpmAlgId::Ecc,
        name_alg: TpmAlgId::Sha256,
        object_attributes: attributes,
        auth_policy: Tpm2bDigest::new(),
        parameters: TpmuPublicParms::Ecc(TpmsEccParms {
            symmetric: null_symmetric(),
            scheme: TpmtEccScheme {
                scheme: TpmAlgId::Ecdsa,
                details: TpmuAsymScheme::Hash(TpmsSchemeHash {
                    hash_alg: TpmAlgId::Sha256,
                }),
            },
            curve_id: TpmEccCurve::NistP256,
            kdf: TpmtKdfScheme::default(),
        }),
        unique: TpmuPublicId::Ecc(TpmsEccPoint::default()),
    }
}

// Windows conventionally provisions the RSA storage root key in this slot.
const WINDOWS_SRK: u32 = 0x8100_0001;

pub(super) struct CreatedKeys {
    pub(super) storage_parent: StorageParent,
    pub(super) ak: TpmKeyBlobs,
    pub(super) identity_key: TpmKeyBlobs,
}

fn windows_srk(
    transport: &mut impl Transport,
) -> Result<(TpmHandle, Vec<u8>), DeviceIdentityError> {
    let handle = TpmHandle::from(WINDOWS_SRK);
    let response: TpmReadPublicResponse = send_with_sessions_and_tpm_error(
        transport,
        &TpmReadPublicCommand { handles: [handle] },
        &[],
    )?
    .map_err(|code| match code {
        TpmRc::Fmt1(code) if code.base == TpmRcBase::Handle => DeviceIdentityError::IdentityLost,
        other => map_tpm_rc(other),
    })?;
    let public = response.out_public.inner;
    // Restricted decryption identifies a storage parent. The fixed attributes keep it
    // in its original hierarchy and under its original parent. This path supports the
    // conventional Windows RSA SRK and verifies its Name using SHA-256 below.
    let required = TpmaObject::FIXED_TPM
        | TpmaObject::FIXED_PARENT
        | TpmaObject::RESTRICTED
        | TpmaObject::DECRYPT;
    if !public.object_attributes.contains(required)
        || public.object_type != TpmAlgId::Rsa
        || public.name_alg != TpmAlgId::Sha256
    {
        return Err(DeviceIdentityError::Unsupported);
    }
    // Verify the TPM Name against the public area before using it as the saved parent identifier.
    let name = sha256_name(&public)?;
    if response.name.as_ref() != name {
        return Err(DeviceIdentityError::BackendFailure);
    }
    Ok((handle, name))
}

fn sha256_name(public: &TpmtPublic) -> Result<Vec<u8>, DeviceIdentityError> {
    let mut name = marshal(&TpmAlgId::Sha256)?;
    name.extend(Sha256::digest(marshal(public)?));
    Ok(name)
}

pub(super) fn create(
    transport: &mut impl Transport,
    use_windows_srk: bool,
) -> Result<CreatedKeys, DeviceIdentityError> {
    let create_children = |transport: &mut _, parent| {
        let ak = create_signing_key(transport, parent, SigningKey::Attestation)?;
        let identity_key = create_signing_key(transport, parent, SigningKey::Identity)?;
        Ok((ak, identity_key))
    };
    let (storage_parent, (ak, identity_key)) = if use_windows_srk {
        debug!(
            handle = WINDOWS_SRK,
            "Creating TPM identity keys under the Windows SRK"
        );
        // Reuse the provisioned parent without creating, evicting or flushing it.
        let (parent, name) = windows_srk(transport)
            .inspect_err(|error| {
                warn!(
                    handle = WINDOWS_SRK,
                    ?error,
                    "Cannot use the Windows SRK for TPM identity creation"
                );
            })
            .map_err(|error| match error {
                DeviceIdentityError::IdentityLost => DeviceIdentityError::Unsupported,
                other => other,
            })?;
        let children = create_children(transport, parent).inspect_err(|error| {
            warn!(
                handle = WINDOWS_SRK,
                ?error,
                "Failed to create TPM identity keys under the Windows SRK"
            );
        })?;
        info!(
            handle = WINDOWS_SRK,
            "Created TPM identity keys under the Windows SRK"
        );
        (
            StorageParent::Persistent {
                handle: u32::from(parent),
                name,
            },
            children,
        )
    } else {
        let template = storage_template();
        let bytes = marshal(&template)?;
        (
            StorageParent::Transient { template: bytes },
            with_primary(
                transport,
                TpmRh::Owner,
                template,
                map_tpm_rc,
                create_children,
            )?,
        )
    };
    Ok(CreatedKeys {
        storage_parent,
        ak,
        identity_key,
    })
}

fn create_signing_key(
    transport: &mut impl Transport,
    parent: TpmHandle,
    key: SigningKey,
) -> Result<TpmKeyBlobs, DeviceIdentityError> {
    let command = TpmCreateCommand {
        handles: [parent],
        in_sensitive: Tpm2bSensitiveCreate {
            inner: TpmsSensitiveCreate::default(),
        },
        in_public: Tpm2bPublic {
            inner: signing_template(key),
        },
        outside_info: Tpm2bData::new(),
        creation_pcr: TpmlPcrSelection::default(),
    };
    let response: TpmCreateResponse = send_authenticated(transport, &command)?;
    Ok(TpmKeyBlobs {
        public: marshal(&response.out_public.inner)?,
        private: response.out_private.as_ref().to_vec(),
    })
}

/// The operation receives the SRK handle, then the loaded key handle.
pub(super) fn with_key_under_srk<T: Transport, R>(
    transport: &mut T,
    storage_parent: &StorageParent,
    blobs: &TpmKeyBlobs,
    operation: impl FnOnce(&mut T, TpmHandle, TpmHandle) -> Result<R, DeviceIdentityError>,
) -> Result<R, DeviceIdentityError> {
    let template = match storage_parent {
        StorageParent::Transient { template } => template,
        StorageParent::Persistent {
            handle,
            name: expected_name,
        } => {
            // Only the conventional Windows RSA SRK slot is supported by this backend.
            if *handle != WINDOWS_SRK {
                return Err(DeviceIdentityError::IdentityLost);
            }
            // A persistent handle can be reused after reprovisioning. Check its
            // Name before submitting the stored child blobs to the TPM.
            let (parent, name) = windows_srk(transport).map_err(|error| match error {
                DeviceIdentityError::Unsupported => DeviceIdentityError::IdentityLost,
                other => other,
            })?;
            if &name != expected_name {
                return Err(DeviceIdentityError::IdentityLost);
            }
            return with_loaded_key(transport, parent, blobs, |transport, key| {
                operation(transport, parent, key)
            });
        }
    };
    let template = decode_public(template)?;
    if raw_capabilities::read_properties(transport)?.owner_auth_set()? {
        return Err(DeviceIdentityError::Unsupported);
    }
    with_primary(
        transport,
        TpmRh::Owner,
        template,
        map_identity_rc,
        |transport, parent| {
            with_loaded_key(transport, parent, blobs, |transport, key| {
                operation(transport, parent, key)
            })
        },
    )
}

pub(super) fn with_loaded_key<T: Transport, R>(
    transport: &mut T,
    parent: TpmHandle,
    blobs: &TpmKeyBlobs,
    operation: impl FnOnce(&mut T, TpmHandle) -> Result<R, DeviceIdentityError>,
) -> Result<R, DeviceIdentityError> {
    let public = decode_public(&blobs.public)?;
    let private = Tpm2bPrivate::try_from(blobs.private.as_slice())
        .map_err(|_| DeviceIdentityError::IdentityLost)?;
    let command = TpmLoadCommand {
        handles: [parent],
        in_private: private,
        in_public: Tpm2bPublic { inner: public },
    };
    with_transient_response::<T, _, TpmLoadResponse, _>(
        transport,
        &command,
        &[password_auth()],
        map_identity_rc,
        |transport, handle, _| operation(transport, handle),
    )
}

pub(super) fn decode_public(bytes: &[u8]) -> Result<TpmtPublic, DeviceIdentityError> {
    receive(bytes).map_err(|_| DeviceIdentityError::IdentityLost)
}

#[cfg(test)]
mod tests;
