use defguard_core::{
    database::models::location::ServiceLocationMode, proto::client_types::MfaStepResult,
};
use sqlx::types::Json;

use super::*;

#[test]
fn test_outdated_mobile_client_is_mfa_failure() {
    let error = mfa::MfaError::MobileClientOutdated;
    let message = error.to_string();
    assert!(matches!(into_cli(error), CliError::MfaFailed(msg) if msg == message));
}

#[test]
fn test_finish_psk_uses_contract_for_completion() {
    let legacy = mfa::MfaFinishResponse::Legacy {
        preshared_key: "legacy-key".into(),
    };
    assert_eq!(
        finish_psk(legacy, MfaContract::Legacy)
            .unwrap()
            .unwrap()
            .expose_secret(),
        "legacy-key"
    );

    let missing_flow_outcome = mfa::MfaFinishResponse::MultiStep {
        result: MfaStepResult::default(),
    };
    assert!(matches!(
        finish_psk(missing_flow_outcome, MfaContract::MultiStep),
        Err(CliError::Other(message))
            if message == "MFA flow response did not include an outcome"
    ));
}

#[test]
fn decimal_digits_matches_string_length() {
    for n in [0, 1, 9, 10, 99, 100, 999, 1000, usize::MAX] {
        assert_eq!(decimal_digits(n), n.to_string().len());
    }
}

fn location(name: &str, mode: LocationMfaMode) -> Location<Id> {
    Location {
        mfa_steps: Json::default(),
        mfa_step_plan: Json::default(),
        client_mtu: None,
        auto_connect: false,
        id: 1,
        instance_id: 1,
        network_id: 1,
        name: name.into(),
        address: "10.0.0.0/24".into(),
        pubkey: "pk".into(),
        endpoint: "1.2.3.4:51820".into(),
        allowed_ips: "0.0.0.0/0".into(),
        dns: None,
        route_all_traffic: false,
        keepalive_interval: 25,
        location_mfa_mode: mode,
        service_location_mode: ServiceLocationMode::Disabled,
        mfa_method: None,
        posture_check_required: false,
    }
}

#[test]
fn test_multistep_plan_requires_multi_step_contract() {
    assert!(ensure_multistep_contract(MfaContract::Legacy).is_err());
    assert!(ensure_multistep_contract(MfaContract::MultiStep).is_ok());
}

#[test]
fn test_oidc_browser_url_carries_step_attempt_id() {
    let proxy = Url::parse("https://proxy.example.com/").unwrap();
    let url = oidc_browser_url(&proxy, "tok", Some("attempt-1")).unwrap();
    assert_eq!(
        url.as_str(),
        "https://proxy.example.com/openid/mfa?token=tok&step_attempt_id=attempt-1"
    );
}

#[test]
fn test_oidc_browser_url_legacy_omits_step_attempt_id() {
    let proxy = Url::parse("https://proxy.example.com/").unwrap();
    let url = oidc_browser_url(&proxy, "tok", None).unwrap();
    assert_eq!(
        url.as_str(),
        "https://proxy.example.com/openid/mfa?token=tok"
    );
}

#[test]
fn test_check_code_method_rejects_undrivable_as_mfa_failed() {
    for method in [MfaMethod::Biometric, MfaMethod::Fido2] {
        let err = check_code_method(method).unwrap_err();
        assert!(matches!(err, CliError::MfaFailed(_)), "{method:?}");
    }
}

#[test]
fn test_check_code_method_rejects_own_flow_methods_as_internal() {
    for method in [MfaMethod::Oidc, MfaMethod::MobileApprove] {
        let err = check_code_method(method).unwrap_err();
        assert!(matches!(err, CliError::Other(_)), "{method:?}");
    }
    assert!(check_code_method(MfaMethod::Totp).is_ok());
    assert!(check_code_method(MfaMethod::Email).is_ok());
}

#[test]
fn test_oidc_location_resolves_to_oidc() {
    let l = location("office", LocationMfaMode::External);
    let method = resolve_method(&l, None).unwrap();
    assert_eq!(method, MfaMethod::Oidc);
}

#[test]
fn test_internal_location_resolves_to_totp() {
    let l = location("office", LocationMfaMode::Internal);
    let method = resolve_method(&l, None).unwrap();
    assert_eq!(method, MfaMethod::Totp);
}

#[test]
fn test_validate_flags_oidc_rejects_code() {
    let err =
        validate_mfa_flags(&[MfaMethod::Oidc], "office", Some("123456"), None, None).unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("--code"));
}

#[test]
fn test_validate_flags_oidc_rejects_code_command() {
    let err =
        validate_mfa_flags(&[MfaMethod::Oidc], "office", None, Some("pass otp"), None).unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("--code"));
}

#[test]
fn test_validate_flags_mobile_approve_rejects_code() {
    let err = validate_mfa_flags(
        &[MfaMethod::MobileApprove],
        "office",
        Some("123456"),
        None,
        None,
    )
    .unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("--code"));
}

#[test]
fn test_validate_flags_mobile_approve_rejects_code_command() {
    let err = validate_mfa_flags(
        &[MfaMethod::MobileApprove],
        "office",
        None,
        Some("pass otp"),
        None,
    )
    .unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("--code"));
}

#[test]
fn test_validate_flags_qr_file_only_for_mobile_approve() {
    let err =
        validate_mfa_flags(&[MfaMethod::Totp], "office", None, None, Some("qr.png")).unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("qr-file"));
}

#[test]
fn test_validate_flags_qr_file_ok_for_mobile_approve() {
    validate_mfa_flags(
        &[MfaMethod::MobileApprove],
        "office",
        None,
        None,
        Some("qr.png"),
    )
    .unwrap();
}

#[test]
fn test_validate_flags_pass_through_totp() {
    validate_mfa_flags(&[MfaMethod::Totp], "office", Some("123456"), None, None).unwrap();
}

#[test]
fn test_validate_flags_qr_file_ok_for_mobile_step_of_plan() {
    validate_mfa_flags(
        &[MfaMethod::Totp, MfaMethod::MobileApprove],
        "office",
        None,
        Some("pass otp"),
        Some("qr.png"),
    )
    .unwrap();
}

#[test]
fn test_validate_flags_qr_file_rejected_without_mobile_step() {
    let err = validate_mfa_flags(
        &[MfaMethod::Totp, MfaMethod::Oidc],
        "office",
        None,
        None,
        Some("qr.png"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("qr-file"));
}

#[test]
fn test_validate_flags_code_command_rejected_without_code_step() {
    let err = validate_mfa_flags(
        &[MfaMethod::Oidc, MfaMethod::MobileApprove],
        "office",
        None,
        Some("pass otp"),
        None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("--code"));
}

#[test]
fn test_validate_flags_code_rejected_for_multistep() {
    let err = validate_mfa_flags(
        &[MfaMethod::Totp, MfaMethod::Email],
        "office",
        Some("123456"),
        None,
        None,
    )
    .unwrap_err();
    assert!(err.to_string().contains("one code per step"));
}

#[test]
fn test_no_code_with_oidc_passes() {
    let l = location("office", LocationMfaMode::External);
    let method = resolve_method(&l, None).unwrap();
    assert_eq!(method, MfaMethod::Oidc);
}

#[test]
fn test_mfa_method_oidc_on_internal_rejected() {
    let l = location("office", LocationMfaMode::Internal);
    let err = resolve_method(&l, Some("oidc")).unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("oidc"));
}

use defguard_core::database::models::location::{LocationMfaStep, LocationMfaStepMethod};

fn step(methods: &[(LocationMfaMethod, bool)]) -> LocationMfaStep {
    LocationMfaStep {
        methods: methods
            .iter()
            .map(|(method, configured)| LocationMfaStepMethod {
                method: *method,
                configured: *configured,
            })
            .collect(),
    }
}

fn multistep_location(steps: Vec<LocationMfaStep>, saved: Vec<LocationMfaMethod>) -> Location<Id> {
    let mut l = location("office", LocationMfaMode::Internal);
    l.mfa_steps = Json(steps);
    l.mfa_step_plan = Json(saved);
    l
}

#[test]
fn test_step_badge_pads_to_a_fixed_width() {
    assert_eq!(step_badge(0, 4), "[1/4] ");
    assert_eq!(step_badge(0, 12), "[ 1/12] ");
    assert_eq!(step_badge(9, 12), "[10/12] ");
    assert_eq!(step_badge(0, 12).len(), step_badge(9, 12).len());
}

#[test]
fn test_step_indent_aligns_under_the_badge() {
    assert_eq!(step_indent(""), "  ");
    assert_eq!(step_indent(&step_badge(0, 4)), " ".repeat(6));
}

#[test]
fn test_opt_step_badge_is_empty_for_a_single_step() {
    assert_eq!(opt_step_badge(None), "");
    let step = MfaStepContext {
        index: 1,
        total: 4,
        method: LocationMfaMethod::Email,
    };
    assert_eq!(opt_step_badge(Some(&step)), "[2/4] ");
}

#[test]
fn test_single_step_without_a_drivable_method_is_rejected() {
    let l = multistep_location(vec![step(&[(LocationMfaMethod::Fido2, true)])], vec![]);
    let err = resolve_method(&l, None).unwrap_err();
    assert!(matches!(err, CliError::MfaFailed(_)));
    assert!(err.to_string().contains("desktop"));
}

#[test]
fn test_mfa_method_fido2_override_is_rejected() {
    let l = location("office", LocationMfaMode::Internal);
    let err = resolve_method(&l, Some("fido2")).unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("fido2"));
}

#[test]
fn test_parse_method_accepts_alias_in_any_case() {
    assert_eq!(parse_method("TOTP").unwrap(), LocationMfaMethod::Totp);
    assert_eq!(
        parse_method("Mobile_Approve").unwrap(),
        LocationMfaMethod::MobileApprove
    );
    let err = parse_method("sms").unwrap_err();
    assert!(matches!(err, CliError::Usage(_)));
    assert!(err
        .to_string()
        .contains("Valid: totp, email, oidc, biometric, mobile, fido2."));
}

#[test]
fn test_step_plan_one_off_fido2_is_rejected() {
    let l = multistep_location(
        vec![step(&[
            (LocationMfaMethod::Totp, true),
            (LocationMfaMethod::Fido2, true),
        ])],
        vec![],
    );
    let err = resolve_step_plan(&l, &["fido2".to_string()], false).unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("not supported by the CLI"));
}

#[test]
fn test_step_plan_one_off_beats_saved() {
    let l = multistep_location(
        vec![
            step(&[
                (LocationMfaMethod::Totp, true),
                (LocationMfaMethod::Email, true),
            ]),
            step(&[(LocationMfaMethod::Email, true)]),
        ],
        vec![LocationMfaMethod::Totp, LocationMfaMethod::Email],
    );
    let (plan, interacted) = resolve_step_plan(&l, &["email".to_string()], false).unwrap();
    assert_eq!(plan, vec![MfaMethod::Email, MfaMethod::Email]);
    assert!(!interacted);
}

#[test]
fn test_step_plan_saved_used_without_one_off() {
    let l = multistep_location(
        vec![
            step(&[
                (LocationMfaMethod::Totp, true),
                (LocationMfaMethod::Email, true),
            ]),
            step(&[(LocationMfaMethod::Email, true)]),
        ],
        vec![LocationMfaMethod::Email],
    );
    let (plan, interacted) = resolve_step_plan(&l, &[], false).unwrap();
    assert_eq!(plan, vec![MfaMethod::Email, MfaMethod::Email]);
    assert!(!interacted);
}

#[test]
fn test_step_plan_single_usable_auto_picked() {
    let l = multistep_location(vec![step(&[(LocationMfaMethod::Totp, true)])], vec![]);
    let (plan, _) = resolve_step_plan(&l, &[], false).unwrap();
    assert_eq!(plan, vec![MfaMethod::Totp]);
}

#[test]
fn test_step_plan_ambiguous_headless_errors() {
    let l = multistep_location(
        vec![step(&[
            (LocationMfaMethod::Totp, true),
            (LocationMfaMethod::Email, true),
        ])],
        vec![],
    );
    let err = resolve_step_plan(&l, &[], false).unwrap_err();
    assert!(matches!(err, CliError::MfaInputRequired(_)));
    assert!(err.to_string().contains("--mfa-step"));
}

#[test]
fn test_step_plan_too_many_one_offs_rejected() {
    let l = multistep_location(vec![step(&[(LocationMfaMethod::Totp, true)])], vec![]);
    let err = resolve_step_plan(&l, &["totp".to_string(), "email".to_string()], false).unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
}

#[test]
fn test_step_plan_unavailable_one_off_rejected() {
    let l = multistep_location(vec![step(&[(LocationMfaMethod::Totp, true)])], vec![]);
    let err = resolve_step_plan(&l, &["email".to_string()], false).unwrap_err();
    assert!(matches!(err, CliError::InvalidInput(_)));
    assert!(err.to_string().contains("step 1"));
}

#[test]
fn test_step_plan_no_cli_method_uses_desktop() {
    let l = multistep_location(vec![step(&[(LocationMfaMethod::Biometric, true)])], vec![]);
    let err = resolve_step_plan(&l, &[], false).unwrap_err();
    assert!(matches!(err, CliError::MfaFailed(_)));
    assert!(err.to_string().contains("desktop"));
}

#[test]
fn test_step_plan_oidc_and_mobile_are_candidates() {
    let l = multistep_location(
        vec![step(&[
            (LocationMfaMethod::Totp, true),
            (LocationMfaMethod::Email, true),
            (LocationMfaMethod::Oidc, true),
            (LocationMfaMethod::MobileApprove, true),
        ])],
        vec![LocationMfaMethod::Oidc],
    );
    let (plan, _) = resolve_step_plan(&l, &[], false).unwrap();
    assert_eq!(plan, vec![MfaMethod::Oidc]);
}

#[test]
fn test_step_plan_one_off_oidc_accepted() {
    let l = multistep_location(
        vec![step(&[
            (LocationMfaMethod::Totp, true),
            (LocationMfaMethod::Oidc, true),
        ])],
        vec![],
    );
    let (plan, _) = resolve_step_plan(&l, &["oidc".to_string()], false).unwrap();
    assert_eq!(plan, vec![MfaMethod::Oidc]);
}

#[test]
fn test_step_plan_headless_lists_all_usable() {
    let l = multistep_location(
        vec![step(&[
            (LocationMfaMethod::Totp, true),
            (LocationMfaMethod::Email, true),
            (LocationMfaMethod::Oidc, true),
            (LocationMfaMethod::MobileApprove, true),
        ])],
        vec![],
    );
    let err = resolve_step_plan(&l, &[], false).unwrap_err();
    assert!(matches!(err, CliError::MfaInputRequired(_)));
    let msg = err.to_string();
    assert!(msg.contains("totp"));
    assert!(msg.contains("oidc"));
    assert!(msg.contains("mobile"));
}
