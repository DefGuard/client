fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=../proto");

    tonic_prost_build::configure()
        // Suppress generated Debug output for messages carrying protected key
        // material or activation secrets, including their enclosing requests.
        .skip_debug([
            "SaveServiceLocationsRequest",
            "DeviceIdentityMaterial",
            "TpmIdentityMaterial",
            "TpmKeyBlobs",
            "CreateDeviceIdentityResponse",
            "AttestDeviceIdentityRequest",
            "ProveDeviceIdentityPossessionRequest",
            "AttestationChallengeSolution",
            "TpmAttestationResponse",
            "AttestationFinishRequest",
        ])
        // Enable optional fields.
        .protoc_arg("--experimental_allow_proto3_optional")
        // Make sure empty DNS is deserialized correctly as `None`.
        .type_attribute(".defguard.client_types.DeviceConfig", "#[serde_with::serde_as]")
        .field_attribute(
            ".defguard.client_types.DeviceConfig.dns",
            "#[serde(default)] #[serde_as(deserialize_as = \"serde_with::NoneAsEmptyString\")]",
        )
        // Make all messages serde-serializable.
        .type_attribute(".", "#[derive(serde::Serialize,serde::Deserialize)]")
        // `ServiceLocation` is persisted as JSON by the daemon. Tolerate these fields being absent
        // in files written by older clients. Deliberately per-field rather than a container-level
        // `#[serde(default)]`, so a truncated or corrupt file still fails to deserialize instead of
        // quietly becoming "no locations".
        .field_attribute(
            ".defguard.client.v1.ServiceLocation.core_location_id",
            "#[serde(default)]",
        )
        .field_attribute(
            ".defguard.client.v1.ServiceLocation.posture_check_required",
            "#[serde(default)]",
        )
        // [2.2] These repeated fields are absent in responses from pre-2.2 edges.
        .field_attribute(
            ".defguard.client_types.DeviceConfig.steps",
            "#[serde(default)]",
        )
        .field_attribute(
            ".defguard.client_types.MfaConfigStartResponse.available_methods",
            "#[serde(default)]",
        )
        .field_attribute(
            ".defguard.client_types.MfaConfigFido2ChallengeResponse.credential_ids",
            "#[serde(default)]",
        )
        // [2.2] FIDO2 setup fields and the email fallback's recovery codes, absent on older edges.
        .field_attribute(
            ".defguard.client_types.MfaConfigAuthorizeResponse.recovery_codes",
            "#[serde(default)]",
        )
        .field_attribute(
            ".defguard.client_types.CodeMfaSetupStartResponse.fido2_creation_challenge",
            "#[serde(default)]",
        )
        .field_attribute(
            ".defguard.client_types.CodeMfaSetupFinishRequest.name",
            "#[serde(default)]",
        )
        .field_attribute(
            ".defguard.client_types.CodeMfaSetupFinishRequest.fido2_attestation",
            "#[serde(default)]",
        )
        // Use proto defaults for missing fields in enrollment types that
        // may differ across proxy versions.
        .type_attribute(".defguard.client_types.AdminInfo", "#[serde(default)]")
        .type_attribute(
            ".defguard.client_types.InitialUserInfo",
            "#[serde(default)]",
        )
        .type_attribute(
            ".defguard.client_types.EnrollmentSettings",
            "#[serde(default)]",
        )
        .type_attribute(".defguard.client_types.InstanceInfo", "#[serde(default)]")
        .type_attribute(
            ".defguard.client_types.MfaCapabilities",
            "#[serde(default)]",
        )
        .type_attribute(
            ".defguard.client_types.EnrollmentStartResponse",
            "#[serde(default)]",
        )
        // [2.3] Device identity proofs, skipped when empty so requests stay identical for older
        // Edges.
        .field_attribute(
            ".defguard.client_types.InstanceInfoRequest.possession_challenge_solution",
            "#[serde(default, skip_serializing_if = \"Option::is_none\")]",
        )
        .field_attribute(
            ".defguard.client_types.MfaFlowStartRequest.possession_challenge_solution",
            "#[serde(default, skip_serializing_if = \"Option::is_none\")]",
        )
        .field_attribute(
            ".defguard.enterprise.posture.v2.DevicePostureCheckRequest.possession_challenge_solution",
            "#[serde(default, skip_serializing_if = \"Option::is_none\")]",
        )
        .compile_protos(
            &[
                "../proto/v1/client/client.proto",
                "../proto/v1/core/proxy.proto",
                "../proto/enterprise/v2/posture/posture.proto",
                "../proto/common/client_types.proto",
                "../proto/enterprise/v2/attestation/device_identity.proto",
            ],
            &["../proto"],
        )?;

    Ok(())
}
