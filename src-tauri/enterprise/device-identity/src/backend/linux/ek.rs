use std::io::Read;

use picky_asn1_x509::{Certificate, SubjectPublicKeyInfo};
use tss_esapi::{
    abstraction::{ek, nv::NvOpenOptions, AsymmetricAlgorithmSelection},
    constants::{response_code::Tss2ResponseCodeKind, CapabilityType},
    handles::{KeyHandle, TpmHandle},
    interface_types::{ecc::EccCurve, key_bits::RsaKeyBits, resource_handles::NvAuth},
    structures::{CapabilityData, Public},
    traits::Marshall,
    Context, Error,
};

use tracing::warn;

use super::tpm_error;
use crate::{
    ek_chain::{
        certificate_chain, ChainFragments, CHAIN_FIRST, CHAIN_LAST, MAX_CERTIFICATE_BYTES,
        MAX_NV_CHAIN_BYTES,
    },
    DeviceIdentityError, TpmEndorsementKey,
};

const ECC_PROFILE: AsymmetricAlgorithmSelection =
    AsymmetricAlgorithmSelection::Ecc(EccCurve::NistP256);
const RSA_PROFILE: AsymmetricAlgorithmSelection =
    AsymmetricAlgorithmSelection::Rsa(RsaKeyBits::Rsa2048);

/// Selects ECC P-256 if its EK certificate exists, then RSA-2048.
///
/// If neither NV index exists, returns the ECC profile without a certificate.
/// Any other read error propagates instead of triggering a fallback.
fn select_profile(
    context: &mut Context,
) -> Result<(AsymmetricAlgorithmSelection, Option<Vec<u8>>), Error> {
    for profile in [ECC_PROFILE, RSA_PROFILE] {
        match ek::retrieve_ek_pubcert(context, profile) {
            Ok(certificate) => return Ok((profile, Some(certificate))),
            Err(Error::Tss2Error(code)) if code.kind() == Some(Tss2ResponseCodeKind::Handle) => {}
            Err(error) => return Err(error),
        }
    }
    Ok((ECC_PROFILE, None))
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

/// Joins the contents of the TCG issuer-chain NV indices in index order.
///
/// Gaps are allowed. At the read limit, keeps the prefix even if it ends in the
/// middle of an index. Returns `None` if enumeration or reading fails.
fn read_chain_fragments(context: &mut Context) -> Option<ChainFragments> {
    let mut bytes = Vec::new();
    let mut next = CHAIN_FIRST;
    while next <= CHAIN_LAST {
        // Start enumeration at the chain range and follow the TPM's pagination.
        // Indices can have gaps, and certificates can cross index boundaries.
        let (CapabilityData::Handles(handles), more) = context
            .execute_without_session(|ctx| ctx.get_capability(CapabilityType::Handles, next, 256))
            .ok()?
        else {
            return None;
        };
        let first = next;
        for &handle in handles.iter() {
            let index = u32::from(handle);
            if index > CHAIN_LAST {
                return Some(ChainFragments {
                    bytes,
                    truncated: false,
                });
            }
            if index < next {
                return None;
            }
            let TpmHandle::NvIndex(nv_index_handle) = handle else {
                return None;
            };
            let truncated = context
                .execute_with_nullauth_session(|ctx| -> tss_esapi::Result<Option<bool>> {
                    let auth = ctx.execute_without_session(|ctx| ctx.tr_from_tpm_public(handle))?;
                    let reader = NvOpenOptions::ExistingIndex {
                        nv_index_handle,
                        auth_handle: NvAuth::NvIndex(auth.into()),
                    }
                    .open(ctx)?;
                    let remaining = MAX_NV_CHAIN_BYTES - bytes.len();
                    let to_read = reader.size().min(remaining);
                    let truncated = to_read < reader.size();
                    let read = reader.take(to_read as u64).read_to_end(&mut bytes);
                    Ok((read.ok() == Some(to_read)).then_some(truncated))
                })
                .ok()??;
            if truncated {
                return Some(ChainFragments { bytes, truncated });
            }
            next = index + 1;
        }
        if !more {
            break;
        }
        if next == first {
            return None;
        }
    }
    Some(ChainFragments {
        bytes,
        truncated: false,
    })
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
            certificate_chain(certificate, || read_chain_fragments(context))
        }
        None => Vec::new(),
    };
    Ok(TpmEndorsementKey {
        template,
        public: public.marshall().map_err(tpm_error)?,
        certificate_chain_der,
    })
}
