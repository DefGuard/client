//! Collects optional TPM issuer candidates without deciding whether to trust them.

use tracing::{debug, warn};
use x509_parser::{
    asn1_rs::{Any, FromDer},
    nom, parse_x509_certificate,
};

use crate::DeviceIdentityError;

// TCG EK Credential Profile reserves this range for the optional issuer chain.
pub(crate) const CHAIN_FIRST: u32 = 0x01C0_0100;
pub(crate) const CHAIN_LAST: u32 = 0x01C0_01FF;
const MAX_CERTIFICATES: usize = 8;
pub(crate) const MAX_CERTIFICATE_BYTES: usize = 32 * 1024;
const MAX_CHAIN_BYTES: usize = 128 * 1024;

// Allow room for duplicates and candidates that will not fit the wire budget.
const MAX_NV_CHAIN_BYTES: usize = 2 * MAX_CHAIN_BYTES;

pub(crate) struct ChainFragments {
    pub(crate) bytes: Vec<u8>,
    pub(crate) truncated: bool,
}

#[derive(Debug)]
pub(crate) enum ChainReadError {
    Enumeration(DeviceIdentityError),
    Fragment(DeviceIdentityError),
    UnreadableIndex,
}

/// Joins ordered NV fragments before parsing because a certificate can span indices.
/// Keeps the prefix at the read limit, but discards it if any listed index is unreadable.
pub(crate) fn read_chain_fragments<I>(
    indices: impl IntoIterator<Item = I>,
    mut read_prefix: impl FnMut(I, usize) -> Result<Option<ChainFragments>, DeviceIdentityError>,
) -> Result<ChainFragments, ChainReadError> {
    let mut bytes = Vec::new();
    for index in indices {
        let fragment = read_prefix(index, MAX_NV_CHAIN_BYTES - bytes.len())
            .map_err(ChainReadError::Fragment)?
            .ok_or(ChainReadError::UnreadableIndex)?;
        bytes.extend(fragment.bytes);
        if fragment.truncated {
            return Ok(ChainFragments {
                bytes,
                truncated: true,
            });
        }
    }
    Ok(ChainFragments {
        bytes,
        truncated: false,
    })
}

/// Returns the EK certificate first, followed by the issuer candidates that fit.
/// If NV cannot be read or contains malformed DER, returns only the EK certificate.
pub(crate) fn certificate_chain(
    leaf: Vec<u8>,
    read_fragments: impl FnOnce() -> Result<ChainFragments, ChainReadError>,
) -> Vec<Vec<u8>> {
    debug!("Reading optional TPM EK issuer certificates from NV");
    let mut chain = vec![leaf];
    let fragments = match read_fragments() {
        Ok(fragments) => fragments,
        Err(ChainReadError::UnreadableIndex) => {
            warn!("Using only the TPM EK certificate: an optional NV index is unreadable");
            return chain;
        }
        Err(ChainReadError::Enumeration(error)) => {
            warn!(%error, "Using only the TPM EK certificate: could not enumerate optional NV indices");
            return chain;
        }
        Err(ChainReadError::Fragment(error)) => {
            warn!(%error, "Using only the TPM EK certificate: failed to read an optional NV fragment");
            return chain;
        }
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

#[cfg(test)]
mod tests;
