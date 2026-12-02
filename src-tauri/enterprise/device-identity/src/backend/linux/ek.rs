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

use tracing::{debug, warn};
use x509_parser::{
    asn1_rs::{Any, FromDer},
    nom, parse_x509_certificate,
};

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

// Allow room for duplicates and candidates that will not fit the wire budget.
const MAX_NV_CHAIN_BYTES: usize = 2 * MAX_CHAIN_BYTES;

struct ChainFragments {
    bytes: Vec<u8>,
    truncated: bool,
}

/// Returns the EK certificate first, followed by the issuer candidates that fit.
/// If NV cannot be read or contains malformed DER, returns only the EK certificate.
fn certificate_chain(context: &mut Context, leaf: Vec<u8>) -> Vec<Vec<u8>> {
    debug!("Reading optional TPM EK issuer certificates from NV");
    let mut chain = vec![leaf];
    let Some(fragments) = read_chain_fragments(context) else {
        warn!("Using only the TPM EK certificate: could not read optional NV chain");
        return chain;
    };
    let Some((candidates, skipped)) = parse_chain(&chain[0], &fragments) else {
        warn!("Using only the TPM EK certificate: malformed optional NV chain");
        return chain;
    };
    if fragments.truncated || skipped > 0 {
        warn!(
            nv_read_limit_reached = fragments.truncated,
            skipped_candidates = skipped,
            retained_candidates = candidates.len(),
            "Optional TPM EK chain exceeded collection limits"
        );
    }
    debug!(
        retained_candidates = candidates.len(),
        "Collected TPM EK issuer certificates"
    );
    chain.extend(candidates);
    chain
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

/// Packs complete, distinct issuer candidates in NV order within Core's limits.
/// Malformed DER invalidates the optional chain even after the output is full.
fn parse_chain(leaf: &[u8], fragments: &ChainFragments) -> Option<(Vec<Vec<u8>>, usize)> {
    let mut bytes = fragments.bytes.as_slice();
    let mut chain = Vec::<Vec<u8>>::new();
    let mut remaining = MAX_CHAIN_BYTES.saturating_sub(leaf.len());
    let mut skipped = 0;
    while !bytes.is_empty() {
        // Only a truncated outer DER sequence can be ignored at the read limit.
        // An invalid certificate in a complete sequence still invalidates the chain.
        let rest = match parse_x509_certificate(bytes) {
            Ok((rest, _)) => rest,
            Err(_)
                if fragments.truncated
                    && bytes[0] == 0x30
                    && matches!(Any::from_der(bytes), Err(nom::Err::Incomplete(_))) =>
            {
                break
            }
            Err(_) => return None,
        };
        let der = &bytes[..bytes.len() - rest.len()];
        bytes = rest;
        if der == leaf || chain.iter().any(|candidate| candidate.as_slice() == der) {
            continue;
        }
        if chain.len() == MAX_CERTIFICATES - 1
            || der.len() > MAX_CERTIFICATE_BYTES
            || der.len() > remaining
        {
            skipped += 1;
            continue;
        }
        // Keep the original DER to preserve the signed bytes.
        remaining -= der.len();
        chain.push(der.to_vec());
    }
    Some((chain, skipped))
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
    use super::{parse_chain, ChainFragments, MAX_CERTIFICATES};

    const LEAF: &[u8] = include_bytes!("../../../tests/fixtures/ek-ecc.der");
    const CANDIDATE: &[u8] = include_bytes!("../../../tests/fixtures/ek-rsa.der");

    #[test]
    fn test_keeps_candidates_up_to_the_certificate_limit() {
        let candidates: Vec<_> = (0..MAX_CERTIFICATES)
            .map(|index| {
                let mut der = CANDIDATE.to_vec();
                // Distinguish the fixtures by signature bytes. Core verifies signatures.
                *der.last_mut().unwrap() = index.try_into().unwrap();
                der
            })
            .collect();
        let fragments = ChainFragments {
            bytes: [LEAF, &candidates.concat()].concat(),
            truncated: false,
        };
        assert_eq!(
            parse_chain(LEAF, &fragments),
            Some((candidates[..MAX_CERTIFICATES - 1].to_vec(), 1))
        );
    }

    #[test]
    fn test_keeps_complete_candidates_only_if_the_read_limit_cut_the_tail() {
        let mut fragments = ChainFragments {
            bytes: [CANDIDATE, &CANDIDATE[..100]].concat(),
            truncated: true,
        };
        assert_eq!(
            parse_chain(LEAF, &fragments),
            Some((vec![CANDIDATE.to_vec()], 0))
        );
        fragments.truncated = false;
        assert_eq!(parse_chain(LEAF, &fragments), None);
    }
}
