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

use x509_parser::parse_x509_certificate;

use super::tpm_error;
use crate::{DeviceIdentityError, TpmEndorsementKey};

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

// TCG EK Credential Profile reserves this range for the optional issuer chain.
const CHAIN_FIRST: u32 = 0x01C0_0100;
const CHAIN_LAST: u32 = 0x01C0_01FF;
const MAX_CERTIFICATES: usize = 8;
const MAX_CERTIFICATE_BYTES: usize = 32 * 1024;
const MAX_CHAIN_BYTES: usize = 128 * 1024;

/// Returns the EK certificate first, followed by any issuer candidates from TPM NV.
///
/// If the optional chain cannot be read or parsed within the limits, returns only
/// the EK certificate so Core can still try its bundled issuers.
fn certificate_chain(context: &mut Context, leaf: Vec<u8>) -> Vec<Vec<u8>> {
    let mut chain = vec![leaf];
    let budget = MAX_CHAIN_BYTES.saturating_sub(chain[0].len());
    // The issuer chain is optional. If any fragment is unreadable or malformed,
    // keep the EK certificate so Core can still try its bundled issuers.
    if let Some(candidates) =
        read_chain_fragments(context, budget).and_then(|bytes| parse_chain(&chain[0], &bytes))
    {
        chain.extend(candidates);
    }
    chain
}

/// Joins the contents of the TCG issuer-chain NV indices in index order.
///
/// Gaps are allowed. The byte budget excludes the EK certificate. Returns `None`
/// if enumeration or reading fails, or if the fragments exceed the budget.
fn read_chain_fragments(context: &mut Context, budget: usize) -> Option<Vec<u8>> {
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
                return Some(bytes);
            }
            if index < next {
                return None;
            }
            let TpmHandle::NvIndex(nv_index_handle) = handle else {
                return None;
            };
            context
                .execute_with_nullauth_session(|ctx| -> tss_esapi::Result<bool> {
                    let auth = ctx.execute_without_session(|ctx| ctx.tr_from_tpm_public(handle))?;
                    let mut reader = NvOpenOptions::ExistingIndex {
                        nv_index_handle,
                        auth_handle: NvAuth::NvIndex(auth.into()),
                    }
                    .open(ctx)?;
                    if reader.size() > budget - bytes.len() {
                        return Ok(false);
                    }
                    Ok(reader.read_to_end(&mut bytes).is_ok())
                })
                .ok()?
                .then_some(())?;
            next = index + 1;
        }
        if !more {
            break;
        }
        if next == first {
            return None;
        }
    }
    Some(bytes)
}

/// Splits concatenated DER into distinct issuer candidates, excluding the EK certificate.
///
/// Preserves the original bytes and order. Returns `None` for malformed DER or if
/// the certificate size or count limit is exceeded. Does not verify the chain.
fn parse_chain(leaf: &[u8], mut bytes: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut chain = Vec::<Vec<u8>>::new();
    // Keep the original DER. Re-encoding a certificate could change signed bytes.
    while !bytes.is_empty() {
        let (rest, _) = parse_x509_certificate(bytes).ok()?;
        let der = &bytes[..bytes.len() - rest.len()];
        if der.len() > MAX_CERTIFICATE_BYTES {
            return None;
        }
        if der != leaf && !chain.iter().any(|candidate| candidate.as_slice() == der) {
            if chain.len() == MAX_CERTIFICATES - 1 {
                return None;
            }
            chain.push(der.to_vec());
        }
        bytes = rest;
    }
    Some(chain)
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
            if !certificate_matches(&public, &certificate)? {
                return Err(DeviceIdentityError::Unsupported);
            }
            certificate_chain(context, certificate)
        }
        None => Vec::new(),
    };
    Ok(TpmEndorsementKey {
        template,
        public: public.marshall().map_err(tpm_error)?,
        certificate_chain_der,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_chain;

    const LEAF: &[u8] = include_bytes!("../../../tests/fixtures/ek-ecc.der");
    const CANDIDATE: &[u8] = include_bytes!("../../../tests/fixtures/ek-rsa.der");

    #[test]
    fn parses_certificates_after_joining_nv_fragments() {
        let first = CANDIDATE[..100].to_vec();
        let second = [&CANDIDATE[100..], LEAF, CANDIDATE].concat();
        assert!(parse_chain(LEAF, &first).is_none());
        assert_eq!(
            parse_chain(LEAF, &[first, second].concat()),
            Some(vec![CANDIDATE.to_vec()])
        );
    }

    #[test]
    fn rejects_an_incomplete_optional_chain() {
        assert_eq!(parse_chain(LEAF, &[]), Some(vec![]));
        assert!(parse_chain(LEAF, &[CANDIDATE, &[0x30]].concat()).is_none());
    }
}
