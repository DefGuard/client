use super::*;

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
