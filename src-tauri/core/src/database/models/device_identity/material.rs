use defguard_client_proto::defguard::client::v1::{
    device_identity_material::Backend, tpm_identity_material::StorageParent,
    DeviceIdentityMaterial, TpmIdentityMaterial,
};

use super::DeviceIdentityError;

pub(super) fn validate_material(
    material: &DeviceIdentityMaterial,
) -> Result<(), DeviceIdentityError> {
    match &material.backend {
        Some(Backend::Tpm(identity)) => validate_tpm(identity),
        Some(Backend::AppleAppAttestKeyId(key_id)) if !key_id.is_empty() => Ok(()),
        Some(Backend::AppleAppAttestKeyId(_)) => Err(DeviceIdentityError::InvalidState(
            "App Attest key ID is empty",
        )),
        None => Err(DeviceIdentityError::InvalidState(
            "identity material is missing",
        )),
    }
}

/// The EK certificate chain may be empty, and the TPM backend checks whether the blobs load.
fn validate_tpm(identity: &TpmIdentityMaterial) -> Result<(), DeviceIdentityError> {
    let (Some(ek), Some(ak), Some(key)) = (&identity.ek, &identity.ak, &identity.identity_key)
    else {
        return Err(DeviceIdentityError::InvalidState(
            "EK, AK and identity key material are required",
        ));
    };
    match &identity.storage_parent {
        Some(StorageParent::SrkTemplate(template)) if !template.is_empty() => {}
        Some(StorageParent::PersistentSrk(srk))
            if srk.handle >> 24 == 0x81 && !srk.name.is_empty() => {}
        _ => {
            return Err(DeviceIdentityError::InvalidState(
                "Missing or invalid TPM storage parent",
            ))
        }
    }
    if [
        &ek.template,
        &ek.public,
        &ak.public,
        &ak.private,
        &key.public,
        &key.private,
    ]
    .iter()
    .any(|bytes| bytes.is_empty())
    {
        return Err(DeviceIdentityError::InvalidState(
            "TPM templates and key blobs must not be empty",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
