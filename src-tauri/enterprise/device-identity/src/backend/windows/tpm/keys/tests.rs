use super::*;

fn encoded_attributes(template: &TpmtPublic) -> u32 {
    let bytes = marshal(template).expect("marshal public template");
    u32::from_be_bytes(bytes[4..8].try_into().expect("four attribute bytes"))
}

#[test]
fn test_storage_template_has_expected_attributes() {
    assert_eq!(encoded_attributes(&storage_template()), 0x0003_0472);
}

#[test]
fn test_signing_templates_have_expected_attributes() {
    assert_eq!(
        encoded_attributes(&signing_template(SigningKey::Attestation)),
        0x0005_0472
    );
    assert_eq!(
        encoded_attributes(&signing_template(SigningKey::Identity)),
        0x0004_0472
    );
}

#[test]
fn test_persistent_srk_is_checked_before_loading_child_keys() {
    use std::collections::VecDeque;

    use tpm2_protocol::{
        data::{Tpm2bName, Tpm2bPublicKeyRsa, TpmCc, TpmSt, TpmsRsaParms, TpmtRsaScheme},
        frame::TpmCommand,
    };

    use super::super::test_response_frame;

    struct Script(VecDeque<(TpmCc, Vec<u8>)>);
    impl Transport for Script {
        fn submit(&mut self, command: &[u8]) -> Result<Vec<u8>, DeviceIdentityError> {
            let command_code = TpmCommand::cast(command).unwrap().cc().unwrap();
            let (expected, response) = self.0.pop_front().expect("unexpected TPM command");
            assert_eq!(command_code, expected);
            let handle = if expected == TpmCc::FlushContext {
                0x8000_0001_u32
            } else {
                WINDOWS_SRK
            };
            assert_eq!(&command[10..14], &handle.to_be_bytes());
            Ok(response)
        }
    }

    let mut public = storage_template();
    public.object_type = TpmAlgId::Rsa;
    public.parameters = TpmuPublicParms::Rsa(TpmsRsaParms {
        symmetric: aes_128_cfb(),
        scheme: TpmtRsaScheme::default(),
        key_bits: TpmUint16::from(2048),
        exponent: 0_u32.into(),
    });
    public.unique = TpmuPublicId::Rsa(Tpm2bPublicKeyRsa::try_from([1; 256].as_slice()).unwrap());
    let name = sha256_name(&public).unwrap();
    let encoded_name = marshal(&Tpm2bName::try_from(name.as_slice()).unwrap()).unwrap();
    let body = [
        marshal(&Tpm2bPublic { inner: public }).unwrap(),
        encoded_name.clone(),
        encoded_name,
    ]
    .concat();
    let read_public = test_response_frame(TpmSt::NoSessions, 0, &body);
    let blobs = TpmKeyBlobs {
        public: marshal(&signing_template(SigningKey::Identity)).unwrap(),
        private: vec![1],
    };

    let mut changed_name = name.clone();
    changed_name[2] ^= 1;
    let mut transport = Script([(TpmCc::ReadPublic, read_public.clone())].into());
    assert_eq!(
        with_key_under_srk(
            &mut transport,
            &StorageParent::Persistent {
                handle: WINDOWS_SRK,
                name: changed_name
            },
            &blobs,
            |_, _, _| Ok(())
        ),
        Err(DeviceIdentityError::IdentityLost)
    );
    assert!(transport.0.is_empty());

    // Load returns a transient child. Only that child may be flushed.
    let child = 0x8000_0001_u32;
    let load_body = [
        child.to_be_bytes().as_slice(),
        &2_u32.to_be_bytes(),
        &[0; 2],
        &[0; 5],
    ]
    .concat();
    let mut transport = Script(
        [
            (TpmCc::ReadPublic, read_public),
            (
                TpmCc::Load,
                test_response_frame(TpmSt::Sessions, 0, &load_body),
            ),
            (
                TpmCc::FlushContext,
                test_response_frame(TpmSt::NoSessions, 0, &[]),
            ),
        ]
        .into(),
    );
    with_key_under_srk(
        &mut transport,
        &StorageParent::Persistent {
            handle: WINDOWS_SRK,
            name,
        },
        &blobs,
        |_, parent, key| {
            assert_eq!(u32::from(parent), WINDOWS_SRK);
            assert_eq!(u32::from(key), child);
            Ok(())
        },
    )
    .unwrap();
    assert!(transport.0.is_empty());
}
