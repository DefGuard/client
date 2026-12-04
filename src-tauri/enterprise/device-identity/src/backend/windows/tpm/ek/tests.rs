use std::collections::{BTreeMap, VecDeque};

use tpm2_protocol::{
    data::{Tpm2bCreationData, Tpm2bName, Tpm2bPublic, TpmCap, TpmCc, TpmtTkCreation},
    TpmSized,
};

use super::{
    super::{test_response_frame, TpmSt, TPM_HEADER_CODE_OFFSET, TPM_HEADER_SIZE},
    *,
};

const INDEX: u32 = ECC_EK_CERTIFICATE_INDEX;

struct FakeTransport {
    certificate: Vec<u8>,
    ek_public: Option<Tpm2bPublic>,
    chain_indices: BTreeMap<u32, Vec<u8>>,
    capability_requests: Vec<u32>,
    nv_attributes: TpmaNv,
    commands: Vec<u32>,
    indexes: Vec<u32>,
    reads: Vec<(u16, u16)>,
    public_error_codes: VecDeque<Option<u32>>,
    read_error_codes: VecDeque<Option<u32>>,
    transport_error: Option<DeviceIdentityError>,
}

impl Transport for FakeTransport {
    fn submit(&mut self, command: &[u8]) -> Result<Vec<u8>, DeviceIdentityError> {
        if let Some(error) = self.transport_error.take() {
            return Err(error);
        }
        let command_code = u32::from_be_bytes(
            command
                .get(TPM_HEADER_CODE_OFFSET..TPM_HEADER_SIZE)
                .ok_or(DeviceIdentityError::BackendFailure)?
                .try_into()
                .map_err(|_| DeviceIdentityError::BackendFailure)?,
        );
        if command_code == TpmCc::GetCapability.value() {
            let parameters = &command[TPM_HEADER_SIZE..];
            assert_eq!(parameters[..4], TpmCap::Handles.value().to_be_bytes());
            let start = u32::from_be_bytes(parameters[4..8].try_into().unwrap());
            self.capability_requests.push(start);
            let mut available = self.chain_indices.range(start..);
            let next = available.next().map(|(index, _)| *index);
            // Return one entry per page so the test cannot pass without pagination.
            let mut body = vec![u8::from(available.next().is_some())];
            body.extend(TpmCap::Handles.value().to_be_bytes());
            body.extend(u32::from(next.is_some()).to_be_bytes());
            if let Some(index) = next {
                body.extend(index.to_be_bytes());
            }
            return Ok(response(&body));
        }
        match TpmCc::try_from(command_code).expect("valid TPM command code") {
            TpmCc::CreatePrimary => {
                let mut parameters = marshal(self.ek_public.as_ref().unwrap()).unwrap();
                parameters.extend(marshal(&Tpm2bCreationData::default()).unwrap());
                parameters.extend(marshal(&Tpm2bDigest::new()).unwrap());
                parameters.extend(
                    marshal(&TpmtTkCreation {
                        tag: TpmSt::Creation,
                        hierarchy: TpmRh::Endorsement,
                        digest: Tpm2bDigest::new(),
                    })
                    .unwrap(),
                );
                parameters.extend(marshal(&Tpm2bName::new()).unwrap());
                return Ok(session_response_with_handle(&[0x80, 0, 0, 1], &parameters));
            }
            TpmCc::ReadPublic => {
                let mut parameters = marshal(self.ek_public.as_ref().unwrap()).unwrap();
                let empty_name = marshal(&Tpm2bName::new()).unwrap();
                parameters.extend(&empty_name);
                parameters.extend(&empty_name);
                return Ok(response(&parameters));
            }
            TpmCc::FlushContext => return Ok(response(&[])),
            _ => {}
        }
        let index = u32::from_be_bytes(
            command
                .get(TPM_HEADER_SIZE..TPM_HEADER_SIZE + TpmHandle::SIZE)
                .ok_or(DeviceIdentityError::BackendFailure)?
                .try_into()
                .map_err(|_| DeviceIdentityError::BackendFailure)?,
        );
        self.commands.push(command_code);
        self.indexes.push(index);
        let data = self
            .chain_indices
            .get(&index)
            .map_or_else(
                || {
                    (index == ECC_EK_CERTIFICATE_INDEX || index == RSA_EK_CERTIFICATE_INDEX)
                        .then_some(&self.certificate)
                },
                Some,
            )
            .ok_or(DeviceIdentityError::BackendFailure)?;
        if command_code == TpmCc::NvReadPublic.value() {
            if let Some(code) = self.public_error_codes.pop_front().flatten() {
                return Ok(error_response(code));
            }
            return Ok(nv_read_public_response(
                index,
                data.len() as u16,
                self.nv_attributes,
            ));
        }
        if command_code != TpmCc::NvRead.value() {
            panic!("unexpected TPM command: {command_code:#010x}");
        }
        if let Some(code) = self.read_error_codes.pop_front().flatten() {
            return Ok(error_response(code));
        }
        let parameters = command
            .get(command.len().saturating_sub(4)..)
            .ok_or(DeviceIdentityError::BackendFailure)?;
        let size = u16::from_be_bytes(
            parameters[..2]
                .try_into()
                .map_err(|_| DeviceIdentityError::BackendFailure)?,
        );
        let offset = u16::from_be_bytes(
            parameters[2..]
                .try_into()
                .map_err(|_| DeviceIdentityError::BackendFailure)?,
        );
        self.reads.push((size, offset));
        let start = usize::from(offset);
        let end = start
            .checked_add(usize::from(size))
            .ok_or(DeviceIdentityError::BackendFailure)?;
        let bytes = data
            .get(start..end)
            .ok_or(DeviceIdentityError::BackendFailure)?;
        let mut parameters = Vec::with_capacity(2 + bytes.len());
        parameters.extend_from_slice(&size.to_be_bytes());
        parameters.extend_from_slice(bytes);
        Ok(session_response(&parameters))
    }
}

fn nv_read_public_response(index: u32, data_size: u16, attributes: TpmaNv) -> Vec<u8> {
    let mut body = Vec::with_capacity(18);
    body.extend_from_slice(&14_u16.to_be_bytes());
    body.extend_from_slice(&index.to_be_bytes());
    body.extend_from_slice(&0x000b_u16.to_be_bytes());
    body.extend_from_slice(&attributes.bits().to_be_bytes());
    body.extend_from_slice(&0_u16.to_be_bytes());
    body.extend_from_slice(&data_size.to_be_bytes());
    body.extend_from_slice(&0_u16.to_be_bytes());
    response(&body)
}

fn response(body: &[u8]) -> Vec<u8> {
    test_response_frame(TpmSt::NoSessions, 0, body)
}

fn error_response(response_code: u32) -> Vec<u8> {
    test_response_frame(TpmSt::NoSessions, response_code, &[])
}

fn fake_transport(certificate: Vec<u8>) -> FakeTransport {
    FakeTransport {
        certificate,
        ek_public: None,
        chain_indices: BTreeMap::new(),
        capability_requests: Vec::new(),
        nv_attributes: TpmaNv::AUTHREAD | TpmaNv::NO_DA,
        commands: Vec::new(),
        indexes: Vec::new(),
        reads: Vec::new(),
        public_error_codes: VecDeque::new(),
        read_error_codes: VecDeque::new(),
        transport_error: None,
    }
}

fn session_response(parameters: &[u8]) -> Vec<u8> {
    session_response_with_handle(&[], parameters)
}

fn session_response_with_handle(handle: &[u8], parameters: &[u8]) -> Vec<u8> {
    let parameter_size = u32::try_from(parameters.len()).expect("TPM test response size");
    let mut body = Vec::with_capacity(handle.len() + 4 + parameters.len() + 5);
    body.extend_from_slice(handle);
    body.extend_from_slice(&parameter_size.to_be_bytes());
    body.extend_from_slice(parameters);
    body.extend_from_slice(&[0; 5]);
    test_response_frame(TpmSt::Sessions, 0, &body)
}

#[test]
fn test_read_nv_certificate_chunks_at_nv_buffer_max() {
    let certificate: Vec<_> = (0..1100).map(|byte| (byte % 251) as u8).collect();
    let mut transport = fake_transport(certificate.clone());
    let result =
        read_nv_certificate(&mut transport, INDEX, Some(512)).expect("read the NV certificate");
    assert_eq!(result, Some(certificate));
    assert_eq!(
        transport.commands,
        [
            TpmCc::NvReadPublic.value(),
            TpmCc::NvRead.value(),
            TpmCc::NvRead.value(),
            TpmCc::NvRead.value(),
        ]
    );
    assert_eq!(transport.reads, [(512, 0), (512, 512), (76, 1024)]);
}

#[test]
fn test_nv_read_skips_indexes_without_authread_and_no_da() {
    for attributes in [TpmaNv::AUTHREAD, TpmaNv::NO_DA, TpmaNv::empty()] {
        let mut transport = fake_transport(vec![1, 2, 3, 4]);
        transport.nv_attributes = attributes;
        assert_eq!(
            read_nv_certificate(&mut transport, INDEX, Some(512)),
            Ok(None)
        );
        assert_eq!(transport.commands, [TpmCc::NvReadPublic.value()]);
        assert!(transport.reads.is_empty());
    }
}

#[test]
fn test_read_nv_certificate_rejects_missing_or_zero_nv_buffer_max() {
    for nv_buffer_max in [None, Some(0), Some(MIN_NV_BUFFER_MAX - 1)] {
        let mut transport = fake_transport(vec![0; 8]);
        assert_eq!(
            read_nv_certificate(&mut transport, INDEX, nv_buffer_max),
            Err(DeviceIdentityError::BackendFailure)
        );
        assert_eq!(transport.commands, [TpmCc::NvReadPublic.value()]);
        assert!(transport.reads.is_empty());
    }
}

#[test]
fn test_read_nv_certificate_accepts_minimum_nv_buffer_max() {
    let certificate = vec![1, 2, 3, 4];
    let mut transport = fake_transport(certificate.clone());

    assert_eq!(
        read_nv_certificate(&mut transport, INDEX, Some(MIN_NV_BUFFER_MAX)),
        Ok(Some(certificate))
    );
    assert_eq!(transport.reads, [(4, 0)]);
}

#[test]
fn test_unreadable_nv_certificate_errors_are_absent() {
    let mut public_transport = fake_transport(vec![1, 2, 3, 4]);
    public_transport.public_error_codes = VecDeque::from([Some(0x0000_018b)]);
    assert_eq!(
        read_nv_certificate(&mut public_transport, INDEX, Some(512)),
        Ok(None)
    );
    assert_eq!(public_transport.commands, [TpmCc::NvReadPublic.value()]);

    for response_code in [0x0000_0148, 0x0000_0149, 0x0000_014a, 0x0000_098e] {
        let mut read_transport = fake_transport(vec![1, 2, 3, 4]);
        read_transport.read_error_codes = VecDeque::from([Some(response_code)]);
        assert_eq!(
            read_nv_certificate(&mut read_transport, INDEX, Some(512)),
            Ok(None),
            "response code {response_code:#010x}"
        );
        assert_eq!(
            read_transport.commands,
            [TpmCc::NvReadPublic.value(), TpmCc::NvRead.value()]
        );
    }
}

#[test]
fn test_unreadable_ecc_certificate_falls_back_to_rsa() {
    let certificate = vec![1, 2, 3, 4];
    let mut transport = fake_transport(certificate.clone());
    transport.read_error_codes = VecDeque::from([Some(0x0000_014a), None]);

    let (profile, certificates) =
        select_profile(&mut transport, Some(512), Vec::new).expect("select RSA EK");

    assert!(matches!(profile, Profile::Rsa2048));
    assert_eq!(certificates, [certificate]);
    assert_eq!(
        transport.indexes,
        [
            ECC_EK_CERTIFICATE_INDEX,
            ECC_EK_CERTIFICATE_INDEX,
            RSA_EK_CERTIFICATE_INDEX,
            RSA_EK_CERTIFICATE_INDEX
        ]
    );
}

#[test]
fn test_unreadable_ek_certificates_fall_back_to_empty_ecc_chain() {
    let mut transport = fake_transport(vec![1, 2, 3, 4]);
    transport.public_error_codes = VecDeque::from([Some(0x0000_018b), Some(0x0000_018b)]);

    let (profile, certificates) =
        select_profile(&mut transport, Some(512), Vec::new).expect("select empty ECC EK");

    assert!(matches!(profile, Profile::EccP256));
    assert!(certificates.is_empty());
    assert_eq!(
        transport.indexes,
        [ECC_EK_CERTIFICATE_INDEX, RSA_EK_CERTIFICATE_INDEX]
    );
}

#[test]
fn test_nv_certificate_propagates_temporary_and_transport_errors() {
    let mut temporary_tpm_error = fake_transport(vec![1, 2, 3, 4]);
    temporary_tpm_error.public_error_codes = VecDeque::from([Some(0x0000_0922)]);
    assert_eq!(
        read_nv_certificate(&mut temporary_tpm_error, INDEX, Some(512)),
        Err(DeviceIdentityError::TemporarilyUnavailable)
    );

    let mut general_tpm_error = fake_transport(vec![1, 2, 3, 4]);
    general_tpm_error.read_error_codes = VecDeque::from([Some(0x0000_0101)]);
    assert_eq!(
        read_nv_certificate(&mut general_tpm_error, INDEX, Some(512)),
        Err(DeviceIdentityError::BackendFailure)
    );

    let mut public_auth_error = fake_transport(vec![1, 2, 3, 4]);
    public_auth_error.public_error_codes = VecDeque::from([Some(0x0000_098e)]);
    assert_eq!(
        read_nv_certificate(&mut public_auth_error, INDEX, Some(512)),
        Err(DeviceIdentityError::PermissionDenied)
    );

    let mut transport_error = fake_transport(vec![1, 2, 3, 4]);
    transport_error.transport_error = Some(DeviceIdentityError::BackendFailure);
    assert_eq!(
        read_nv_certificate(&mut transport_error, INDEX, Some(512)),
        Err(DeviceIdentityError::BackendFailure)
    );
}

#[test]
fn test_collects_nv_issuers_across_pages_and_index_boundaries() {
    use crate::ek_chain::{CHAIN_FIRST, CHAIN_LAST};

    const LEAF: &[u8] = include_bytes!("../../../../../tests/fixtures/ek-ecc.der");
    const ISSUER: &[u8] = include_bytes!("../../../../../tests/fixtures/ek-rsa.der");
    let mut second = ISSUER.to_vec();
    // Distinguish the fixtures by signature bytes. Core verifies signatures.
    *second.last_mut().unwrap() ^= 1;
    let mut transport = fake_transport(LEAF.to_vec());
    // Return the certificate's actual public key so ek::read checks the binding.
    let certificate: Certificate = picky_asn1_der::from_bytes(LEAF).unwrap();
    let PublicKey::Ec(point) = certificate
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
    else {
        panic!("expected an EC certificate fixture");
    };
    let [4, coordinates @ ..] = point.0.payload_view() else {
        panic!("expected an uncompressed EC point");
    };
    let (x, y) = coordinates.split_at(32);
    let mut public = ek_template(Profile::EccP256).unwrap();
    public.unique = TpmuPublicId::Ecc(TpmsEccPoint {
        x: x.try_into().unwrap(),
        y: y.try_into().unwrap(),
    });
    transport.ek_public = Some(Tpm2bPublic { inner: public });
    transport.chain_indices = BTreeMap::from([
        (CHAIN_FIRST, ISSUER[..100].to_vec()),
        (CHAIN_FIRST + 2, [&ISSUER[100..], &second].concat()),
        (CHAIN_LAST + 1, vec![0]),
    ]);
    let read = |transport: &mut FakeTransport| {
        super::read(transport, Some(512))
            .unwrap()
            .certificate_chain_der
    };
    // The EK leaf uses one 512-byte read. The first issuer read requests retry.
    let retry = TpmRcBase::Retry.value();
    transport.read_error_codes = VecDeque::from([None, Some(retry)]);
    assert_eq!(
        read(&mut transport),
        [LEAF.to_vec(), ISSUER.to_vec(), second]
    );
    assert_eq!(
        transport.capability_requests,
        [CHAIN_FIRST, CHAIN_FIRST + 1, CHAIN_FIRST + 3]
    );
    assert!(!transport.indexes.contains(&(CHAIN_LAST + 1)));

    // The chain is optional, but retries must be bounded and must not apply to lockout.
    for (code, failures, expected_attempts) in [(retry, 4, 3), (TpmRcBase::Lockout.value(), 1, 1)] {
        transport.read_error_codes = [None]
            .into_iter()
            .chain(std::iter::repeat_n(Some(code), failures))
            .collect();
        let pending = transport.read_error_codes.len();
        assert_eq!(read(&mut transport), [LEAF.to_vec()]);
        assert_eq!(
            pending - transport.read_error_codes.len(),
            1 + expected_attempts
        );
    }
    transport.read_error_codes.clear();

    // Make the first index a complete DER certificate so it would be usable
    // if the reader returned the prefix after the second index failed.
    transport.chain_indices.insert(CHAIN_FIRST, ISSUER.to_vec());
    transport.public_error_codes = VecDeque::from([None, None, Some(0x0000_018b)]);
    assert_eq!(read(&mut transport), [LEAF.to_vec()]);
}

#[test]
fn test_ignores_unparseable_cached_certificates() {
    let certificates = vec![vec![1, 2, 3]];
    for profile in [Profile::EccP256, Profile::Rsa2048] {
        assert!(find_profile_certificates(&certificates, profile).is_empty());
    }
}

#[test]
fn test_decode_stored_template_accepts_default_ek_templates() {
    for profile in [Profile::EccP256, Profile::Rsa2048] {
        let template = ek_template(profile).expect("build default EK template");
        let bytes = marshal(&template).expect("marshal default EK template");
        assert!(decode_stored_template(&bytes).is_ok());
    }
}

#[test]
fn test_decode_stored_template_rejects_changed_template() {
    let mut template = ek_template(Profile::EccP256).expect("build default ECC EK template");
    template.name_alg = TpmAlgId::Null;
    let bytes = marshal(&template).expect("marshal changed EK template");

    assert_eq!(
        decode_stored_template(&bytes).map(|_| ()),
        Err(DeviceIdentityError::IdentityLost)
    );
}
