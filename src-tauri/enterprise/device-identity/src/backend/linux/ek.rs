use picky_asn1_x509::{Certificate, SubjectPublicKeyInfo};
use tss_esapi::{
    abstraction::{ek, nv::max_nv_buffer_size, AsymmetricAlgorithmSelection},
    constants::{response_code::Tss2ResponseCodeKind, CapabilityType},
    handles::{KeyHandle, NvIndexHandle, NvIndexTpmHandle, TpmHandle},
    interface_types::{ecc::EccCurve, key_bits::RsaKeyBits, resource_handles::NvAuth},
    structures::{CapabilityData, MaxNvBuffer, Public},
    traits::Marshall,
    Context, Error, WrapperErrorKind,
};

use tracing::{debug, warn};

use super::tpm_error;
use crate::{
    ek_chain::{
        certificate_chain, read_chain_fragments, ChainFragments, ChainReadError, CHAIN_FIRST,
        CHAIN_LAST, MAX_CERTIFICATE_BYTES,
    },
    DeviceIdentityError, TpmEndorsementKey,
};

const ECC_PROFILE: AsymmetricAlgorithmSelection =
    AsymmetricAlgorithmSelection::Ecc(EccCurve::NistP256);
const RSA_PROFILE: AsymmetricAlgorithmSelection =
    AsymmetricAlgorithmSelection::Rsa(RsaKeyBits::Rsa2048);

const ECC_EK_CERTIFICATE_INDEX: u32 = 0x01C0_000A;
const RSA_EK_CERTIFICATE_INDEX: u32 = 0x01C0_0002;

/// Tries ECC before RSA, skipping absent or unreadable certificates.
fn select_profile(
    context: &mut Context,
) -> Result<(AsymmetricAlgorithmSelection, Option<Vec<u8>>), Error> {
    for (profile, index) in [
        (ECC_PROFILE, ECC_EK_CERTIFICATE_INDEX),
        (RSA_PROFILE, RSA_EK_CERTIFICATE_INDEX),
    ] {
        if let Some(fragment) = read_nv_prefix(context, NvIndexTpmHandle::new(index)?, usize::MAX)?
        {
            return Ok((profile, Some(fragment.bytes)));
        }
    }
    Ok((ECC_PROFILE, None))
}

fn nv_unavailable(error: Error, reading_data: bool) -> Result<Option<ChainFragments>, Error> {
    match error {
        Error::Tss2Error(code) if code.kind() == Some(Tss2ResponseCodeKind::Handle) => Ok(None),
        Error::Tss2Error(code)
            if reading_data
                && matches!(
                    code.kind(),
                    Some(
                        Tss2ResponseCodeKind::NvLocked
                            | Tss2ResponseCodeKind::NvAuthorization
                            | Tss2ResponseCodeKind::NvUninitialized
                            | Tss2ResponseCodeKind::AuthFail
                            | Tss2ResponseCodeKind::BadAuth
                            | Tss2ResponseCodeKind::PolicyFail
                    )
                ) =>
        {
            Ok(None)
        }
        other => Err(other),
    }
}

/// Reads with empty index authorization only if the public attributes make it safe.
fn read_nv_prefix(
    context: &mut Context,
    index: NvIndexTpmHandle,
    budget: usize,
) -> Result<Option<ChainFragments>, Error> {
    let mut handle = match context
        .execute_without_session(|ctx| ctx.tr_from_tpm_public(TpmHandle::NvIndex(index)))
    {
        Ok(handle) => handle,
        Err(error) => return nv_unavailable(error, false),
    };
    let nv_handle = NvIndexHandle::from(handle);
    let result = read_nv_data(context, nv_handle, index, budget);
    let closed = context.execute_without_session(|ctx| ctx.tr_close(&mut handle));
    let fragment = result?;
    closed?;
    Ok(fragment)
}

fn read_nv_data(
    context: &mut Context,
    handle: NvIndexHandle,
    index: NvIndexTpmHandle,
    budget: usize,
) -> Result<Option<ChainFragments>, Error> {
    let (public, _) = match context.execute_without_session(|ctx| ctx.nv_read_public(handle)) {
        Ok(public) => public,
        Err(error) => return nv_unavailable(error, false),
    };
    let invalid_response = || Error::WrapperError(WrapperErrorKind::WrongValueFromTpm);
    if public.nv_index() != index {
        return Err(invalid_response());
    }
    // AUTHREAD does not tell us whether the authorization is empty. Without
    // NO_DA, a failed attempt could increment the TPM's lockout counter.
    let attributes = public.attributes();
    if !attributes.auth_read() || !attributes.no_da() {
        debug!(
            nv_index = u32::from(TpmHandle::NvIndex(index)),
            "Skipping TPM certificate NV index without AUTHREAD and NO_DA"
        );
        return Ok(None);
    }
    let data_size = public.data_size();
    let read_limit = context
        .execute_without_session(max_nv_buffer_size)?
        .min(MaxNvBuffer::MAX_SIZE);
    if data_size == 0 || read_limit == 0 {
        return Err(invalid_response());
    }
    let to_read = data_size.min(budget);
    let result = context.execute_with_nullauth_session(|ctx| {
        let mut bytes = Vec::with_capacity(to_read);
        while bytes.len() < to_read {
            let size = (to_read - bytes.len()).min(read_limit);
            let chunk = ctx.nv_read(
                NvAuth::NvIndex(handle),
                handle,
                u16::try_from(size).map_err(|_| invalid_response())?,
                u16::try_from(bytes.len()).map_err(|_| invalid_response())?,
            )?;
            if chunk.len() != size {
                return Err(invalid_response());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(ChainFragments {
            bytes,
            truncated: to_read < data_size,
        })
    });
    match result {
        Ok(fragment) => Ok(Some(fragment)),
        Err(error) => nv_unavailable(error, true),
    }
}

/// Checks whether a DER certificate contains the TPM public key.
///
/// Malformed DER returns a backend error. This check does not validate trust.
pub(super) fn certificate_matches(
    public: &Public,
    certificate: &[u8],
) -> Result<bool, DeviceIdentityError> {
    let certificate: Certificate =
        picky_asn1_der::from_bytes(certificate).map_err(|_| DeviceIdentityError::BackendFailure)?;
    let public: SubjectPublicKeyInfo = public.clone().try_into().map_err(tpm_error)?;
    Ok(certificate.tbs_certificate.subject_public_key_info == public)
}

// ESAPI already resubmits these TPM responses. Keep the final reason for the
// fallback instead of retrying another round at the application layer.
fn nv_error(error: Error) -> DeviceIdentityError {
    if matches!(&error, Error::Tss2Error(code) if matches!(code.kind(), Some(
        Tss2ResponseCodeKind::Retry | Tss2ResponseCodeKind::Yielded | Tss2ResponseCodeKind::Testing
    ))) {
        DeviceIdentityError::TemporarilyUnavailable
    } else {
        tpm_error(error)
    }
}

/// Enumerates the NV index handles in the TCG issuer-chain range, allowing gaps.
fn ek_chain_indices(context: &mut Context) -> Result<Vec<NvIndexTpmHandle>, Error> {
    let mut indices = Vec::new();
    let mut next = CHAIN_FIRST;
    while next <= CHAIN_LAST {
        // Start enumeration at the chain range and follow the TPM's pagination.
        // Indices can have gaps, and certificates can cross index boundaries.
        let (CapabilityData::Handles(handles), more) = context.execute_without_session(|ctx| {
            ctx.get_capability(CapabilityType::Handles, next, 256)
        })?
        else {
            return Err(Error::WrapperError(WrapperErrorKind::WrongValueFromTpm));
        };
        let first = next;
        for &handle in handles.iter() {
            let index = u32::from(handle);
            if index > CHAIN_LAST {
                return Ok(indices);
            }
            if index < next {
                return Err(Error::WrapperError(WrapperErrorKind::WrongValueFromTpm));
            }
            let TpmHandle::NvIndex(nv_index_handle) = handle else {
                return Err(Error::WrapperError(WrapperErrorKind::WrongValueFromTpm));
            };
            indices.push(nv_index_handle);
            next = index + 1;
        }
        if !more {
            break;
        }
        if next == first {
            return Err(Error::WrapperError(WrapperErrorKind::WrongValueFromTpm));
        }
    }
    Ok(indices)
}

/// Returns the template, public key, and available certificates for a transient EK.
///
/// Requires empty Endorsement authorization. Flushes the transient key after
/// reading its public data. A missing EK certificate yields an empty chain, but
/// a certificate for a different key is rejected.
pub(super) fn read(context: &mut Context) -> Result<TpmEndorsementKey, DeviceIdentityError> {
    let (profile, certificate) = select_profile(context).map_err(tpm_error)?;
    let template = ek::create_ek_public_from_default_template_2(profile, None)
        .map_err(tpm_error)?
        .marshall()
        .map_err(tpm_error)?;
    let handle = ek::create_ek_object_2(context, profile, None).map_err(tpm_error)?;
    let public = context
        .execute_with_temporary_object(handle.into(), |ctx, object| {
            ctx.read_public(KeyHandle::from(object))
                .map(|(public, _, _)| public)
        })
        .map_err(tpm_error)?;
    let certificate_chain_der = match certificate {
        Some(certificate) => {
            if certificate.len() > MAX_CERTIFICATE_BYTES {
                warn!("TPM EK certificate exceeds the per-certificate size limit");
                return Err(DeviceIdentityError::Unsupported);
            }
            if !certificate_matches(&public, &certificate)? {
                return Err(DeviceIdentityError::Unsupported);
            }
            certificate_chain(certificate, || {
                let indices = ek_chain_indices(context)
                    .map_err(|error| ChainReadError::Enumeration(nv_error(error)))?;
                read_chain_fragments(indices, |index, budget| {
                    read_nv_prefix(context, index, budget).map_err(nv_error)
                })
            })
        }
        None => Vec::new(),
    };
    Ok(TpmEndorsementKey {
        template,
        public: public.marshall().map_err(tpm_error)?,
        certificate_chain_der,
    })
}
