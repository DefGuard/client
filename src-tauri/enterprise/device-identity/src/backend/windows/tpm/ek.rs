use std::{mem::size_of, ptr::null_mut, slice};

use picky_asn1::{bit_string::BitString, wrapper::IntegerAsn1};
use picky_asn1_x509::{
    oids, AlgorithmIdentifierParameters, Certificate, EcParameters, PublicKey, SubjectPublicKeyInfo,
};
use tpm2_protocol::{
    basic::{TpmHandle, TpmUint16, TpmUint32},
    data::{
        Tpm2bDigest, Tpm2bEccParameter, Tpm2bPublicKeyRsa, TpmAlgId, TpmEccCurve, TpmPt, TpmRc,
        TpmRcBase, TpmRh, TpmaNv, TpmaObject, TpmsEccParms, TpmsEccPoint, TpmsRsaParms,
        TpmtEccScheme, TpmtKdfScheme, TpmtPublic, TpmtRsaScheme, TpmuAsymScheme, TpmuPublicId,
        TpmuPublicParms,
    },
    frame::{
        TpmNvReadCommand, TpmNvReadPublicCommand, TpmNvReadPublicResponse, TpmNvReadResponse,
        TpmReadPublicCommand, TpmReadPublicResponse,
    },
};
use tracing::debug;
use windows_sys::Win32::{
    Foundation::{GetLastError, SetLastError, CRYPT_E_NOT_FOUND, NTE_NOT_FOUND},
    Security::Cryptography::{
        CertCloseStore, CertEnumCertificatesInStore, CertFreeCertificateContext, NCryptFreeObject,
        NCryptGetProperty, NCryptOpenStorageProvider, CERT_CONTEXT, HCERTSTORE,
        MS_PLATFORM_CRYPTO_PROVIDER, NCRYPT_PCP_EKCERT_PROPERTY, NCRYPT_PROV_HANDLE,
    },
};

use super::{
    keys, map_tpm_rc, marshal, password_auth, raw_capabilities, receive, send_frame,
    send_with_sessions_and_tpm_error, with_primary, Transport,
};
use crate::{
    ek_chain::{
        certificate_chain, read_chain_fragments, ChainFragments, ChainReadError,
        MAX_CERTIFICATE_BYTES,
    },
    DeviceIdentityError, TpmEndorsementKey,
};

const ECC_EK_CERTIFICATE_INDEX: u32 = 0x01c0_000a;
const RSA_EK_CERTIFICATE_INDEX: u32 = 0x01c0_0002;
const MAX_NV_READ_SIZE: usize = 1024;
const MIN_NV_BUFFER_MAX: u32 = 256;
// This is the SHA-256 authorization policy from the TCG default EK template.
const EK_AUTH_POLICY_SHA256: [u8; 32] = [
    0x83, 0x71, 0x97, 0x67, 0x44, 0x84, 0xb3, 0xf8, 0x1a, 0x90, 0xcc, 0x8d, 0x46, 0xa5, 0xd7, 0x24,
    0xfd, 0x52, 0xd7, 0x6e, 0x06, 0x52, 0x0b, 0x64, 0xf2, 0xa1, 0xda, 0x1b, 0x33, 0x14, 0x69, 0xaa,
];

#[derive(Clone, Copy)]
enum Profile {
    EccP256,
    Rsa2048,
}

impl Profile {
    fn certificate_index(self) -> u32 {
        match self {
            Self::EccP256 => ECC_EK_CERTIFICATE_INDEX,
            Self::Rsa2048 => RSA_EK_CERTIFICATE_INDEX,
        }
    }
}

pub(super) fn read(
    transport: &mut impl Transport,
    nv_buffer_max: Option<u32>,
) -> Result<TpmEndorsementKey, DeviceIdentityError> {
    let (profile, certificates) = select_profile(transport, nv_buffer_max, || {
        read_cached_certificates().unwrap_or_else(|error| {
            debug!(?error, "Could not read cached EK certificates");
            Vec::new()
        })
    })?;
    let template = ek_template(profile)?;
    let template_bytes = marshal(&template)?;
    let public_bytes = with_primary(
        transport,
        TpmRh::Endorsement,
        template,
        map_tpm_rc,
        |transport, handle| {
            let command = TpmReadPublicCommand { handles: [handle] };
            let response: TpmReadPublicResponse = send_frame(transport, &command)?;
            marshal(&response.out_public.inner)
        },
    )?;
    let certificate_chain_der = if certificates.is_empty() {
        Vec::new()
    } else {
        let mut matching_certificate = None;
        for certificate in certificates {
            if certificate_matches(&public_bytes, &certificate)? {
                matching_certificate = Some(certificate);
                break;
            }
        }
        let leaf = matching_certificate.ok_or(DeviceIdentityError::Unsupported)?;
        if leaf.len() > MAX_CERTIFICATE_BYTES {
            tracing::warn!("TPM EK certificate exceeds the per-certificate size limit");
            return Err(DeviceIdentityError::Unsupported);
        }
        certificate_chain(leaf, || {
            let mut transport = NvChainTransport(transport);
            let indices = raw_capabilities::ek_chain_indices(&mut transport)
                .map_err(ChainReadError::Enumeration)?;
            read_chain_fragments(indices, |index, budget| {
                read_nv_prefix(&mut transport, index, nv_buffer_max, budget)
            })
        })
    };
    Ok(TpmEndorsementKey {
        template: template_bytes,
        public: public_bytes,
        certificate_chain_der,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NvReadStage {
    Public,
    Data,
}

fn allow_unreadable_nv_error<T>(
    result: Result<Result<T, TpmRc>, DeviceIdentityError>,
    stage: NvReadStage,
) -> Result<Option<T>, DeviceIdentityError> {
    match result? {
        Ok(response) => Ok(Some(response)),
        Err(TpmRc::Fmt1(code)) if code.base == TpmRcBase::Handle => Ok(None),
        Err(TpmRc::Fmt0(
            TpmRcBase::NvLocked | TpmRcBase::NvAuthorization | TpmRcBase::NvUninitialized,
        )) if stage == NvReadStage::Data => Ok(None),
        Err(TpmRc::Fmt1(code))
            if stage == NvReadStage::Data
                && matches!(
                    code.base,
                    TpmRcBase::AuthFail | TpmRcBase::BadAuth | TpmRcBase::PolicyFail
                ) =>
        {
            Ok(None)
        }
        Err(response_code) => Err(map_tpm_rc(response_code)),
    }
}

// With no certificate anywhere, use the ECC EK and leave the trust decision to Core.
fn select_profile(
    transport: &mut impl Transport,
    nv_buffer_max: Option<u32>,
    load_cached_certificates: impl FnOnce() -> Vec<Vec<u8>>,
) -> Result<(Profile, Vec<Vec<u8>>), DeviceIdentityError> {
    let cached_certificates = std::cell::LazyCell::new(load_cached_certificates);
    for profile in [Profile::EccP256, Profile::Rsa2048] {
        if let Some(certificate) =
            read_nv_certificate(transport, profile.certificate_index(), nv_buffer_max)?
        {
            return Ok((profile, vec![certificate]));
        }
        let certificates = find_profile_certificates(&cached_certificates, profile);
        if !certificates.is_empty() {
            return Ok((profile, certificates));
        }
    }
    Ok((Profile::EccP256, Vec::new()))
}

/// Retries only commands issued while collecting optional NV fragments.
struct NvChainTransport<'a, T>(&'a mut T);

impl<T: Transport> Transport for NvChainTransport<'_, T> {
    fn submit(&mut self, command: &[u8]) -> Result<Vec<u8>, DeviceIdentityError> {
        const MAX_RETRIES: usize = 2;
        for _ in 0..MAX_RETRIES {
            let response = self.0.submit(command)?;
            let (_, code) = super::checked_response_code(&response)?;
            // Retry an explicit TPM resubmission request, never transport
            // failures or authorization errors (including TPM lockout).
            if !matches!(code, TpmRc::Warn(TpmRcBase::Retry | TpmRcBase::Yielded)) {
                return Ok(response);
            }
            debug!(
                ?code,
                "Retrying TPM command while reading optional EK chain"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        self.0.submit(command)
    }
}

fn read_nv_certificate(
    transport: &mut impl Transport,
    index: u32,
    nv_buffer_max: Option<u32>,
) -> Result<Option<Vec<u8>>, DeviceIdentityError> {
    Ok(read_nv_prefix(transport, index, nv_buffer_max, usize::MAX)?.map(|fragment| fragment.bytes))
}

fn read_nv_prefix(
    transport: &mut impl Transport,
    index: u32,
    nv_buffer_max: Option<u32>,
    budget: usize,
) -> Result<Option<ChainFragments>, DeviceIdentityError> {
    let index_handle = TpmHandle::from(index);
    let public_command = TpmNvReadPublicCommand {
        handles: [index_handle],
    };
    let Some(public): Option<TpmNvReadPublicResponse> = allow_unreadable_nv_error(
        send_with_sessions_and_tpm_error(transport, &public_command, &[]),
        NvReadStage::Public,
    )?
    else {
        return Ok(None);
    };
    let nv_public = public.nv_public.inner;
    if nv_public.nv_index != index_handle {
        return Err(DeviceIdentityError::BackendFailure);
    }
    if !nv_public
        .attributes
        .contains(TpmaNv::AUTHREAD | TpmaNv::NO_DA)
    {
        return Ok(None);
    }
    let data_size = usize::from(u16::from(nv_public.data_size));
    if data_size == 0 {
        return Err(DeviceIdentityError::BackendFailure);
    }
    let Some(nv_buffer_max) = nv_buffer_max.filter(|value| *value >= MIN_NV_BUFFER_MAX) else {
        debug!(
            property = format_args!("{:#010x}", TpmPt::NvBufferMax.value()),
            value = ?nv_buffer_max.map(|value| format!("{value:#010x}")),
            minimum = MIN_NV_BUFFER_MAX,
            "TPM_PT_NV_BUFFER_MAX is missing or below minimum"
        );
        return Err(DeviceIdentityError::BackendFailure);
    };
    let read_limit = usize::try_from(nv_buffer_max)
        .map_err(|_| DeviceIdentityError::BackendFailure)?
        .min(MAX_NV_READ_SIZE);
    let to_read = data_size.min(budget);
    let mut bytes = Vec::with_capacity(to_read);
    let mut offset = 0;
    while offset < to_read {
        let read_size = read_limit.min(to_read - offset);
        let command = TpmNvReadCommand {
            handles: [index_handle, index_handle],
            size: TpmUint16::from(
                u16::try_from(read_size).map_err(|_| DeviceIdentityError::BackendFailure)?,
            ),
            offset: TpmUint16::from(
                u16::try_from(offset).map_err(|_| DeviceIdentityError::BackendFailure)?,
            ),
        };
        let Some(response): Option<TpmNvReadResponse> = allow_unreadable_nv_error(
            send_with_sessions_and_tpm_error(transport, &command, &[password_auth()]),
            NvReadStage::Data,
        )?
        else {
            return Ok(None);
        };
        let chunk = response.data.as_ref();
        if chunk.len() != read_size {
            return Err(DeviceIdentityError::BackendFailure);
        }
        bytes.extend_from_slice(chunk);
        offset += read_size;
    }
    Ok(Some(ChainFragments {
        bytes,
        truncated: to_read < data_size,
    }))
}

fn find_profile_certificates(certificates: &[Vec<u8>], profile: Profile) -> Vec<Vec<u8>> {
    let mut matching = Vec::new();
    for der in certificates {
        match certificate_has_profile(der, profile) {
            Ok(true) => matching.push(der.clone()),
            Ok(false) => {}
            Err(error) => debug!(?error, "Could not parse cached EK certificate"),
        }
    }
    matching
}

fn certificate_has_profile(der: &[u8], profile: Profile) -> Result<bool, DeviceIdentityError> {
    let certificate: Certificate =
        picky_asn1_der::from_bytes(der).map_err(|_| DeviceIdentityError::BackendFailure)?;
    let info = &certificate.tbs_certificate.subject_public_key_info;
    Ok(match profile {
        Profile::EccP256 => {
            info.algorithm.is_a(oids::ec_public_key())
                && matches!(
                    (info.algorithm.parameters(), &info.subject_public_key),
                    (
                        AlgorithmIdentifierParameters::Ec(EcParameters::NamedCurve(curve)),
                        PublicKey::Ec(_)
                    ) if curve.0 == oids::secp256r1()
                )
        }
        Profile::Rsa2048 => {
            info.algorithm.is_a(oids::rsa_encryption())
                && matches!(
                    &info.subject_public_key,
                    PublicKey::Rsa(key)
                        if key.0.modulus.as_unsigned_bytes_be().len() == 256
                )
        }
    })
}

struct ProviderHandle(NCRYPT_PROV_HANDLE);

impl Drop for ProviderHandle {
    fn drop(&mut self) {
        unsafe { NCryptFreeObject(self.0) };
    }
}

struct CertificateStore(HCERTSTORE);

impl Drop for CertificateStore {
    fn drop(&mut self) {
        unsafe { CertCloseStore(self.0, 0) };
    }
}

fn read_cached_certificates() -> Result<Vec<Vec<u8>>, DeviceIdentityError> {
    let mut provider = NCRYPT_PROV_HANDLE::default();
    let status =
        unsafe { NCryptOpenStorageProvider(&mut provider, MS_PLATFORM_CRYPTO_PROVIDER, 0) };
    if status == NTE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if status != 0 {
        return Err(DeviceIdentityError::BackendFailure);
    }
    let provider = ProviderHandle(provider);
    let mut store: HCERTSTORE = null_mut();
    let mut returned = 0;
    let status = unsafe {
        NCryptGetProperty(
            provider.0,
            NCRYPT_PCP_EKCERT_PROPERTY,
            (&mut store as *mut HCERTSTORE).cast(),
            u32::try_from(size_of::<HCERTSTORE>())
                .map_err(|_| DeviceIdentityError::BackendFailure)?,
            &mut returned,
            0,
        )
    };
    let store = if store.is_null() {
        None
    } else {
        Some(CertificateStore(store))
    };
    if status == NTE_NOT_FOUND {
        return Ok(Vec::new());
    }
    if status != 0 || returned as usize != size_of::<HCERTSTORE>() {
        return Err(DeviceIdentityError::BackendFailure);
    }
    let store = store.ok_or(DeviceIdentityError::BackendFailure)?;
    let mut certificates = Vec::new();
    let mut previous = null_mut();
    // Each context from CertEnumCertificatesInStore stays valid until it is passed to the next
    // call, which frees it, so the encoded certificate is copied out before then.
    loop {
        unsafe { SetLastError(0) };
        let current = unsafe { CertEnumCertificatesInStore(store.0, previous) };
        if current.is_null() {
            if unsafe { GetLastError() } == CRYPT_E_NOT_FOUND as u32 {
                break;
            }
            return Err(DeviceIdentityError::BackendFailure);
        }
        previous = current;
        let context: &CERT_CONTEXT = unsafe { &*current };
        let length = context.cbCertEncoded as usize;
        if length == 0 || context.pbCertEncoded.is_null() {
            // No further enumeration call will free this context.
            unsafe { CertFreeCertificateContext(current) };
            return Err(DeviceIdentityError::BackendFailure);
        }
        certificates.push(unsafe { slice::from_raw_parts(context.pbCertEncoded, length) }.to_vec());
    }
    Ok(certificates)
}

fn ek_template(profile: Profile) -> Result<TpmtPublic, DeviceIdentityError> {
    let auth_policy = Tpm2bDigest::try_from(EK_AUTH_POLICY_SHA256.as_slice())
        .map_err(|_| DeviceIdentityError::BackendFailure)?;
    let object_attributes = TpmaObject::FIXED_TPM
        | TpmaObject::FIXED_PARENT
        | TpmaObject::SENSITIVE_DATA_ORIGIN
        | TpmaObject::ADMIN_WITH_POLICY
        | TpmaObject::RESTRICTED
        | TpmaObject::DECRYPT;
    let symmetric = keys::aes_128_cfb();
    Ok(match profile {
        Profile::EccP256 => {
            let zero_coordinate = Tpm2bEccParameter::try_from([0; 32].as_slice())
                .map_err(|_| DeviceIdentityError::BackendFailure)?;
            TpmtPublic {
                object_type: TpmAlgId::Ecc,
                name_alg: TpmAlgId::Sha256,
                object_attributes,
                auth_policy,
                parameters: TpmuPublicParms::Ecc(TpmsEccParms {
                    symmetric,
                    scheme: TpmtEccScheme::default(),
                    curve_id: TpmEccCurve::NistP256,
                    kdf: TpmtKdfScheme::default(),
                }),
                unique: TpmuPublicId::Ecc(TpmsEccPoint {
                    x: zero_coordinate,
                    y: zero_coordinate,
                }),
            }
        }
        Profile::Rsa2048 => {
            let zero_modulus = Tpm2bPublicKeyRsa::try_from([0; 256].as_slice())
                .map_err(|_| DeviceIdentityError::BackendFailure)?;
            TpmtPublic {
                object_type: TpmAlgId::Rsa,
                name_alg: TpmAlgId::Sha256,
                object_attributes,
                auth_policy,
                parameters: TpmuPublicParms::Rsa(TpmsRsaParms {
                    symmetric,
                    scheme: TpmtRsaScheme {
                        scheme: TpmAlgId::Null,
                        details: TpmuAsymScheme::Null,
                    },
                    key_bits: TpmUint16::from(2048),
                    exponent: TpmUint32::from(0),
                }),
                unique: TpmuPublicId::Rsa(zero_modulus),
            }
        }
    })
}

pub(super) fn decode_stored_template(bytes: &[u8]) -> Result<TpmtPublic, DeviceIdentityError> {
    let template = keys::decode_public(bytes)?;
    let template_bytes = marshal(&template)?;
    let ecc_template = marshal(&ek_template(Profile::EccP256)?)?;
    let rsa_template = marshal(&ek_template(Profile::Rsa2048)?)?;
    if template_bytes == ecc_template || template_bytes == rsa_template {
        Ok(template)
    } else {
        Err(DeviceIdentityError::IdentityLost)
    }
}

fn certificate_matches(
    public_bytes: &[u8],
    certificate_der: &[u8],
) -> Result<bool, DeviceIdentityError> {
    let certificate: Certificate = picky_asn1_der::from_bytes(certificate_der)
        .map_err(|_| DeviceIdentityError::BackendFailure)?;
    let public: TpmtPublic = receive(public_bytes)?;
    let public = subject_public_key_info(&public)?;
    Ok(certificate.tbs_certificate.subject_public_key_info == public)
}

fn subject_public_key_info(
    public: &TpmtPublic,
) -> Result<SubjectPublicKeyInfo, DeviceIdentityError> {
    match (&public.object_type, &public.parameters, &public.unique) {
        (TpmAlgId::Ecc, TpmuPublicParms::Ecc(parameters), TpmuPublicId::Ecc(point))
            if parameters.curve_id == TpmEccCurve::NistP256
                && point.x.as_ref().len() == 32
                && point.y.as_ref().len() == 32 =>
        {
            let mut point_bytes = Vec::with_capacity(65);
            point_bytes.push(0x04);
            point_bytes.extend_from_slice(point.x.as_ref());
            point_bytes.extend_from_slice(point.y.as_ref());
            Ok(SubjectPublicKeyInfo::new_ec_key(
                oids::secp256r1(),
                BitString::with_bytes(point_bytes),
            ))
        }
        (TpmAlgId::Rsa, TpmuPublicParms::Rsa(parameters), TpmuPublicId::Rsa(modulus))
            if u16::from(parameters.key_bits) == 2048 && modulus.as_ref().len() == 256 =>
        {
            let exponent = u32::from(parameters.exponent);
            let exponent = if exponent == 0 { 65_537 } else { exponent };
            Ok(SubjectPublicKeyInfo::new_rsa_key(
                IntegerAsn1::from_bytes_be_unsigned(modulus.as_ref().to_vec()),
                IntegerAsn1::from_bytes_be_unsigned(exponent.to_be_bytes().to_vec()),
            ))
        }
        _ => Err(DeviceIdentityError::BackendFailure),
    }
}

#[cfg(test)]
mod tests;
