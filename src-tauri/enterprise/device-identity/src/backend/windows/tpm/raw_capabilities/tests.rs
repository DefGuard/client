use std::collections::VecDeque;

use super::{
    super::{test_response_frame, TpmSt, TPM_HEADER_CODE_OFFSET, TPM_HEADER_SIZE},
    *,
};

struct FakeTransport {
    responses: VecDeque<Vec<u8>>,
    requested_properties: Vec<u32>,
}

impl Transport for FakeTransport {
    fn submit(&mut self, command: &[u8]) -> Result<Vec<u8>, DeviceIdentityError> {
        if command.get(TPM_HEADER_CODE_OFFSET..TPM_HEADER_SIZE)
            == Some(&TpmCc::TestParms.value().to_be_bytes())
        {
            return self
                .responses
                .pop_front()
                .ok_or(DeviceIdentityError::BackendFailure);
        }
        let property = command
            .get(TPM_HEADER_SIZE + TpmCap::SIZE..TPM_HEADER_SIZE + TpmCap::SIZE + TpmUint32::SIZE)
            .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            .map(u32::from_be_bytes)
            .ok_or(DeviceIdentityError::BackendFailure)?;
        self.requested_properties.push(property);
        self.responses
            .pop_front()
            .ok_or(DeviceIdentityError::BackendFailure)
    }
}

fn response(more_data: bool, capability: TpmCap, entries: &[[u8; 6]]) -> Vec<u8> {
    let payload: Vec<_> = entries.iter().flatten().copied().collect();
    response_with_payload(more_data, capability, entries.len() as u32, &payload)
}

fn response_with_payload(
    more_data: bool,
    capability: TpmCap,
    count: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut body = vec![u8::from(more_data)];
    body.extend_from_slice(&capability.value().to_be_bytes());
    body.extend_from_slice(&count.to_be_bytes());
    body.extend_from_slice(payload);
    test_response_frame(TpmSt::NoSessions, 0, &body)
}

#[test]
fn test_parameter_transport_error_propagates() {
    struct UnavailableTransport;
    impl Transport for UnavailableTransport {
        fn submit(&mut self, _: &[u8]) -> Result<Vec<u8>, DeviceIdentityError> {
            Err(DeviceIdentityError::TemporarilyUnavailable)
        }
    }
    assert_eq!(
        check_parameters(&mut UnavailableTransport, rsa_parameters()),
        Err(DeviceIdentityError::TemporarilyUnavailable)
    );
}

#[test]
fn test_parameter_response_mapping() {
    const PARAMETER_ONE: u32 = 0x140;
    for (code, expected) in [
        (TpmRcBase::Success.value(), Ok(SupportStatus::Supported)),
        (
            TpmRcBase::Symmetric.value() | PARAMETER_ONE,
            Ok(SupportStatus::Unsupported),
        ),
        (
            TpmRcBase::Failure.value(),
            Err(DeviceIdentityError::BackendFailure),
        ),
        (
            TpmRcBase::Retry.value(),
            Err(DeviceIdentityError::TemporarilyUnavailable),
        ),
    ] {
        let mut transport = FakeTransport {
            responses: VecDeque::from([test_response_frame(TpmSt::NoSessions, code, &[])]),
            requested_properties: Vec::new(),
        };
        assert_eq!(
            check_parameters(&mut transport, rsa_parameters()),
            expected,
            "{code:#x}"
        );
    }
}

#[test]
fn test_attestation_requires_storage_parameters() {
    for (srk_code, expected) in [
        (0, Some(AttestationMethod::TpmKeyAttestation)),
        (0x1d6, None),
    ] {
        let mut transport = FakeTransport {
            responses: VecDeque::from([
                response(false, TpmCap::Algs, &[]),
                response_with_payload(false, TpmCap::EccCurves, 0, &[]),
                response_with_payload(false, TpmCap::TpmProperties, 0, &[]),
                response_with_payload(false, TpmCap::TpmProperties, 0, &[]),
                response_with_payload(false, TpmCap::Commands, 0, &[]),
                response_with_payload(false, TpmCap::Pcrs, 0, &[]),
                test_response_frame(TpmSt::NoSessions, 0, &[]),
                test_response_frame(TpmSt::NoSessions, 0, &[]),
                test_response_frame(TpmSt::NoSessions, srk_code, &[]),
            ]),
            requested_properties: Vec::new(),
        };
        let capabilities = read(&mut transport).expect("capabilities");
        assert_eq!(capabilities.attestation_method, expected);
        let PlatformCapabilities::Tpm(details) = capabilities.details else {
            panic!("TPM details expected")
        };
        assert!(details
            .profiles
            .iter()
            .all(|profile| profile.support == SupportStatus::Supported));
        assert!(transport.responses.is_empty());
    }
}

#[test]
fn test_read_uses_variable_properties_for_permanent_auth_bits() {
    let mut transport = FakeTransport {
        responses: VecDeque::from([
            response(
                false,
                TpmCap::Algs,
                &[
                    [0x00, 0x0b, 0, 0, 0, 4],
                    [0x00, 0x18, 0, 0, 1, 0],
                    [0x00, 0x23, 0, 0, 0, 9],
                ],
            ),
            response_with_payload(false, TpmCap::EccCurves, 1, &[0x00, 0x03]),
            response_with_payload(
                false,
                TpmCap::TpmProperties,
                2,
                &[
                    0x00, 0x00, 0x01, 0x00, 0x31, 0x2e, 0x30, 0x00, 0x00, 0x00, 0x01, 0x2c, 0x00,
                    0x00, 0x02, 0x00,
                ],
            ),
            response_with_payload(
                false,
                TpmCap::TpmProperties,
                1,
                &[0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x03],
            ),
            response_with_payload(false, TpmCap::Commands, 0, &[]),
            response_with_payload(false, TpmCap::Pcrs, 0, &[]),
            test_response_frame(TpmSt::NoSessions, 0, &[]),
            test_response_frame(TpmSt::NoSessions, 0, &[]),
            test_response_frame(TpmSt::NoSessions, 0, &[]),
        ]),
        requested_properties: Vec::new(),
    };

    let capabilities = read(&mut transport).expect("complete capability inventory");
    assert_eq!(
        capabilities.attestation_method,
        Some(AttestationMethod::TpmKeyAttestation)
    );
    let PlatformCapabilities::Tpm(details) = capabilities.details else {
        panic!("TPM details expected");
    };
    assert_eq!(details.fixed_properties.len(), 2);
    assert_eq!(
        details.fixed_properties[0].id,
        TpmPt::FamilyIndicator.value()
    );
    assert_eq!(details.fixed_properties[1].id, TpmPt::NvBufferMax.value());
    assert_eq!(details.variable_properties.len(), 1);
    assert_eq!(details.variable_properties[0].id, TpmPt::Permanent.value());
    assert!(details.profiles.iter().any(|profile| {
        profile.profile == ProfileId::EcdsaP256Sha256 && profile.support == SupportStatus::Supported
    }));
    assert!(transport.responses.is_empty());
}

#[test]
fn test_read_properties_skips_parameter_checks() {
    for (permanent, owner_auth, endorsement_auth) in [
        (0, false, Ok(())),
        (OWNER_AUTH_SET, true, Ok(())),
        (
            ENDORSEMENT_AUTH_SET,
            false,
            Err(DeviceIdentityError::Unsupported),
        ),
        (
            OWNER_AUTH_SET | ENDORSEMENT_AUTH_SET,
            true,
            Err(DeviceIdentityError::Unsupported),
        ),
    ] {
        let mut variable = vec![0x00, 0x00, 0x02, 0x00];
        variable.extend_from_slice(&permanent.to_be_bytes());
        let mut transport = FakeTransport {
            responses: VecDeque::from([
                response_with_payload(
                    false,
                    TpmCap::TpmProperties,
                    1,
                    &[0x00, 0x00, 0x01, 0x2c, 0x00, 0x00, 0x02, 0x00],
                ),
                response_with_payload(false, TpmCap::TpmProperties, 1, &variable),
            ]),
            requested_properties: Vec::new(),
        };

        let properties = read_properties(&mut transport).expect("property pages");
        assert_eq!(properties.owner_auth_set(), Ok(owner_auth));
        assert_eq!(
            properties.require_empty_endorsement_auth(),
            endorsement_auth
        );
        assert_eq!(properties.nv_buffer_max(), Some(512));
        assert_eq!(transport.requested_properties, [0x100, 0x200]);
        assert!(transport.responses.is_empty());
    }
}

#[test]
fn test_read_properties_requires_permanent_property() {
    let mut transport = FakeTransport {
        responses: VecDeque::from([
            response_with_payload(false, TpmCap::TpmProperties, 0, &[]),
            response_with_payload(false, TpmCap::TpmProperties, 0, &[]),
        ]),
        requested_properties: Vec::new(),
    };

    let properties = read_properties(&mut transport).expect("property pages");
    assert_eq!(
        properties.require_empty_endorsement_auth(),
        Err(DeviceIdentityError::BackendFailure)
    );
    assert_eq!(properties.nv_buffer_max(), None);
}

#[test]
fn test_read_pages_preserves_unknown_algorithm_ids_and_flags() {
    let mut transport = FakeTransport {
        responses: VecDeque::from([
            response(true, TpmCap::Algs, &[[0x00, 0x01, 0, 0, 0, 1]]),
            response(false, TpmCap::Algs, &[[0xff, 0xff, 0xde, 0xad, 0xbe, 0xef]]),
        ]),
        requested_properties: Vec::new(),
    };

    let algorithms = read_pages(
        &mut transport,
        TpmCap::Algs,
        0,
        |reader| {
            Ok(AlgorithmCapability {
                id: AlgorithmId(reader.u16()?),
                flags: reader.u32()?,
            })
        },
        |algorithm| u32::from(algorithm.id.0),
        None,
    )
    .expect("valid capability pages");

    assert_eq!(algorithms[0].id, AlgorithmId(0x0001));
    assert_eq!(algorithms[0].flags, 1);
    assert_eq!(algorithms[1].id, AlgorithmId(0xffff));
    assert_eq!(algorithms[1].flags, 0xdead_beef);
}

#[test]
fn test_read_pages_accepts_out_of_order_pcr_banks() {
    let payload = [
        0x00, 0x0b, 0x03, 0xff, 0xff, 0xff, 0x00, 0x04, 0x03, 0xff, 0xff, 0xff,
    ];
    let mut transport = FakeTransport {
        responses: VecDeque::from([response_with_payload(false, TpmCap::Pcrs, 2, &payload)]),
        requested_properties: Vec::new(),
    };
    let banks = read_pages(
        &mut transport,
        TpmCap::Pcrs,
        0,
        |reader| {
            let hash_algorithm = AlgorithmId(reader.u16()?);
            let selection_len = usize::from(reader.u8()?);
            Ok(PcrBankCapability {
                hash_algorithm,
                selection: reader.bytes(selection_len)?,
            })
        },
        |bank| u32::from(bank.hash_algorithm.0),
        None,
    )
    .expect("valid PCR banks do not require an order");
    assert_eq!(
        banks
            .iter()
            .map(|bank| bank.hash_algorithm.0)
            .collect::<Vec<_>>(),
        [0x000b, 0x0004]
    );
}

#[test]
fn test_read_pages_keeps_vendor_bit_in_command_paging_key() {
    let standard_commands: Vec<_> = (1_u32..=CAPABILITY_PAGE_SIZE)
        .flat_map(|command| command.to_be_bytes())
        .collect();
    let vendor_command_1 = (TPMA_CC_V | 1).to_be_bytes();
    let vendor_command_2 = (TPMA_CC_V | 2).to_be_bytes();
    let mut transport = FakeTransport {
        responses: VecDeque::from([
            response(false, TpmCap::Algs, &[]),
            response_with_payload(false, TpmCap::EccCurves, 0, &[]),
            response_with_payload(false, TpmCap::TpmProperties, 0, &[]),
            response_with_payload(false, TpmCap::TpmProperties, 0, &[]),
            response_with_payload(
                true,
                TpmCap::Commands,
                CAPABILITY_PAGE_SIZE,
                &standard_commands,
            ),
            response_with_payload(true, TpmCap::Commands, 1, &vendor_command_1),
            response_with_payload(false, TpmCap::Commands, 1, &vendor_command_2),
            response_with_payload(false, TpmCap::Pcrs, 0, &[]),
            test_response_frame(TpmSt::NoSessions, 0, &[]),
            test_response_frame(TpmSt::NoSessions, 0, &[]),
            test_response_frame(TpmSt::NoSessions, 0, &[]),
        ]),
        requested_properties: Vec::new(),
    };

    let capabilities = read(&mut transport).expect("page standard and vendor commands");
    let PlatformCapabilities::Tpm(details) = capabilities.details else {
        panic!("TPM details expected");
    };
    let commands = details.commands;

    assert_eq!(commands.len(), 66);
    assert_eq!(commands[64].attributes, TPMA_CC_V | 1);
    assert_eq!(commands[65].attributes, TPMA_CC_V | 2);
    assert_eq!(
        transport.requested_properties,
        [0, 0, 0x100, 0x200, 0, 65, TPMA_CC_V | 2, 0]
    );
}

#[test]
fn test_read_pages_filters_properties_from_another_group() {
    let mut transport = FakeTransport {
        responses: VecDeque::from([response_with_payload(
            true,
            TpmCap::TpmProperties,
            2,
            &[
                0x00, 0x00, 0x01, 0xff, 0, 0, 0, 1, 0x00, 0x00, 0x02, 0x00, 0, 0, 0, 2,
            ],
        )]),
        requested_properties: Vec::new(),
    };

    let properties = read_pages(
        &mut transport,
        TpmCap::TpmProperties,
        TpmPt::FamilyIndicator.value(),
        |reader| {
            Ok(TpmProperty {
                id: reader.u32()?,
                value: reader.u32()?,
            })
        },
        |property| property.id,
        Some(TPM_PT_GROUP),
    )
    .expect("fixed property page");

    assert_eq!(
        properties
            .iter()
            .map(|property| property.id)
            .collect::<Vec<_>>(),
        [0x1ff]
    );
    assert_eq!(
        transport.requested_properties,
        [TpmPt::FamilyIndicator.value()]
    );
    assert!(transport.responses.is_empty());
}

#[test]
fn test_read_pages_stops_when_next_property_leaves_group() {
    let mut transport = FakeTransport {
        responses: VecDeque::from([response_with_payload(
            true,
            TpmCap::TpmProperties,
            1,
            &[0x00, 0x00, 0x01, 0xff, 0, 0, 0, 1],
        )]),
        requested_properties: Vec::new(),
    };
    let properties = read_pages(
        &mut transport,
        TpmCap::TpmProperties,
        TpmPt::FamilyIndicator.value(),
        |reader| {
            Ok(TpmProperty {
                id: reader.u32()?,
                value: reader.u32()?,
            })
        },
        |property| property.id,
        Some(TPM_PT_GROUP),
    )
    .expect("stop at group boundary");

    assert_eq!(properties.len(), 1);
    assert_eq!(properties[0].id, 0x1ff);
    assert_eq!(
        transport.requested_properties,
        [TpmPt::FamilyIndicator.value()]
    );
}

#[test]
fn test_read_pages_rejects_empty_or_non_advancing_pages() {
    for pages in [
        vec![response(true, TpmCap::Algs, &[])],
        vec![
            response(true, TpmCap::Algs, &[[0x00, 0x01, 0, 0, 0, 1]]),
            response(false, TpmCap::Algs, &[[0x00, 0x01, 0, 0, 0, 1]]),
        ],
    ] {
        let mut transport = FakeTransport {
            responses: VecDeque::from(pages),
            requested_properties: Vec::new(),
        };
        let result = read_pages(
            &mut transport,
            TpmCap::Algs,
            0,
            |reader| {
                Ok(AlgorithmCapability {
                    id: AlgorithmId(reader.u16()?),
                    flags: reader.u32()?,
                })
            },
            |algorithm| u32::from(algorithm.id.0),
            None,
        );
        assert_eq!(result, Err(DeviceIdentityError::BackendFailure));
    }
}
