use super::*;

fn apple(key_id: &str) -> DeviceIdentityMaterial {
    DeviceIdentityMaterial {
        backend: Some(Backend::AppleAppAttestKeyId(key_id.into())),
    }
}

#[test]
fn test_app_attest_material_needs_a_key_id() {
    assert!(validate_material(&apple("a2V5")).is_ok());
    assert!(matches!(
        validate_material(&apple("")),
        Err(DeviceIdentityError::InvalidState(_))
    ));
}
