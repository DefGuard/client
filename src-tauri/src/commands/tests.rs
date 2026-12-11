use defguard_client_core::database::models::{
    instance::MfaCapabilities,
    location::{legacy_mfa_steps, LocationMfaStep},
};
use defguard_client_proto::defguard::client_types::{
    mfa_flow_start_response, mfa_step_started, MfaAdvanced, MfaAwaitingExternal, MfaCompleted,
    MfaFido2Challenge, MfaFlowStartAccepted, MfaFlowStartResponse, MfaFlowStepStartResponse,
    MfaStepResult, MfaStepStarted,
};
use serde_json::json;
use sqlx::types::Json;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

use super::*;

#[test]
fn test_fido2_requires_multi_step_contract() {
    assert!(ensure_fido2_supported(MfaContract::Legacy).is_err());
    assert!(ensure_fido2_supported(MfaContract::MultiStep).is_ok());
}
#[sqlx::test(migrations = "./migrations")]
async fn test_build_location_info_uses_effective_mfa_steps(pool: sqlx::SqlitePool) {
    let location = Location {
        id: 1,
        instance_id: 2,
        network_id: 3,
        name: "loc".into(),
        address: "10.0.0.2/24".into(),
        pubkey: "pk".into(),
        endpoint: "1.2.3.4:51820".into(),
        allowed_ips: "0.0.0.0/0".into(),
        dns: None,
        route_all_traffic: false,
        keepalive_interval: 25,
        location_mfa_mode: LocationMfaMode::Internal,
        service_location_mode: crate::database::models::location::ServiceLocationMode::Disabled,
        mfa_method: Some(LocationMfaMethod::Totp),
        posture_check_required: false,
        mfa_steps: Json::default(),
        mfa_step_plan: Json::default(),
        client_mtu: None,
        auto_connect: false,
    };

    assert_eq!(location.mfa_steps.0, [] as [LocationMfaStep; 0]);
    let mut connection = pool.acquire().await.unwrap();
    let auto_connect_context = AutoConnectContext::load(&mut connection).await.unwrap();
    let info = build_location_info(location, &[], &auto_connect_context);
    let expected = legacy_mfa_steps(LocationMfaMode::Internal);
    assert_eq!(info.mfa_steps, expected);
}

fn mock_url(server: &MockServer) -> Url {
    Url::parse(&server.uri()).expect("MockServer URI should be valid")
}

fn start_request() -> mfa::MfaStartRequest {
    start_request_with_method(MfaMethod::Totp)
}

fn start_request_with_method(method: MfaMethod) -> mfa::MfaStartRequest {
    mfa::MfaStartRequest {
        location_id: 1,
        pubkey: "pk".into(),
        posture_data: None,
        selected_methods: vec![method],
    }
}

fn start_response(
    token: &str,
    challenge: Option<&str>,
    _core_version: Option<&str>,
    _proxy_version: Option<&str>,
) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "token": token,
        "challenge": challenge,
    }))
}

fn flow_start_response(token: &str, attempt_id: &str, challenge: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(MfaFlowStartResponse {
        outcome: Some(mfa_flow_start_response::Outcome::Accepted(
            MfaFlowStartAccepted {
                token: token.into(),
                first_step: Some(MfaStepStarted {
                    step_attempt_id: attempt_id.into(),
                    challenge: Some(mfa_step_started::Challenge::Signature(
                        defguard_client_proto::defguard::client_types::MfaSignatureChallenge {
                            challenge: challenge.into(),
                        },
                    )),
                }),
            },
        )),
    })
}

fn fido2_flow_start_response(
    token: &str,
    attempt_id: &str,
    challenge: &str,
    credential_ids: &[&str],
) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(MfaFlowStartResponse {
        outcome: Some(mfa_flow_start_response::Outcome::Accepted(
            MfaFlowStartAccepted {
                token: token.into(),
                first_step: Some(MfaStepStarted {
                    step_attempt_id: attempt_id.into(),
                    challenge: Some(mfa_step_started::Challenge::Fido2(MfaFido2Challenge {
                        challenge: challenge.into(),
                        credential_ids: credential_ids.iter().map(|id| (*id).to_string()).collect(),
                    })),
                }),
            },
        )),
    })
}

fn step_response(attempt_id: &str, challenge: Option<&str>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(MfaFlowStepStartResponse {
        started: Some(MfaStepStarted {
            step_attempt_id: attempt_id.into(),
            challenge: challenge.map(|challenge| {
                mfa_step_started::Challenge::Signature(
                    defguard_client_proto::defguard::client_types::MfaSignatureChallenge {
                        challenge: challenge.into(),
                    },
                )
            }),
        }),
    })
}

#[test]
fn test_reusable_mfa_continuation_token_requires_multi_step_contract() {
    assert!(reusable_mfa_continuation_token(MfaContract::Legacy, Some("token-1".into())).is_none());
    assert_eq!(
        reusable_mfa_continuation_token(MfaContract::MultiStep, Some("token-1".into())).as_deref(),
        Some("token-1")
    );
}

#[test]
fn test_existing_mfa_route_keeps_its_contract_after_instance_update() {
    let route = MfaAuthSession {
        contract: MfaContract::Legacy,
        step_attempt_id: None,
        instance_id: 1,
        location_id: 2,
        proxy_url: Url::parse("https://proxy.example.com").unwrap(),
    };
    assert_eq!(
        mfa_contract_for_session(MfaContract::MultiStep, Some(&route)),
        MfaContract::Legacy
    );
    assert_eq!(
        mfa_contract_for_session(MfaContract::MultiStep, None),
        MfaContract::MultiStep
    );
}

#[test]
fn test_mfa_route_is_bound_to_its_location_and_original_proxy() {
    let state = AppState::new(AppConfig::default(), None);
    let proxy_url = Url::parse("https://original-proxy.example.com").unwrap();
    remember_mfa_auth_session(
        &state,
        "token-1".into(),
        MfaAuthSession {
            contract: MfaContract::Legacy,
            step_attempt_id: None,
            instance_id: 1,
            location_id: 2,
            proxy_url: proxy_url.clone(),
        },
    );

    let route = get_mfa_auth_session(&state, "token-1", 1, 2).unwrap();
    assert_eq!(route.proxy_url, proxy_url);
    assert!(get_mfa_auth_session(&state, "token-1", 3, 2).is_err());
    assert!(get_mfa_auth_session(&state, "unknown", 1, 2).is_err());
}

#[test]
fn test_mfa_route_cleanup_does_not_remove_replacement() {
    let state = AppState::new(AppConfig::default(), None);
    let route = || MfaAuthSession {
        contract: MfaContract::MultiStep,
        step_attempt_id: Some("attempt-1".into()),
        instance_id: 1,
        location_id: 2,
        proxy_url: Url::parse("https://proxy.example.com").unwrap(),
    };
    let first = remember_mfa_auth_session(&state, "token-1".into(), route());
    let replacement = remember_mfa_auth_session(&state, "token-1".into(), route());

    let completed = Ok(MfaTaskOutcome::Completed {
        preshared_key: "key".into(),
    });
    assert!(!cleanup_mfa_route_for_outcome(
        &state,
        Some(("token-1", &first)),
        &completed,
    ));
    let current = get_mfa_auth_session(&state, "token-1", 1, 2).unwrap();
    assert!(Arc::ptr_eq(&current, &replacement));
    assert!(forget_mfa_auth_session_if_current(
        &state,
        "token-1",
        &replacement
    ));
    assert!(get_mfa_auth_session(&state, "token-1", 1, 2).is_err());
}

#[test]
fn test_mfa_route_cleanup_follows_task_outcome() {
    let state = AppState::new(AppConfig::default(), None);
    let route = || MfaAuthSession {
        contract: MfaContract::MultiStep,
        step_attempt_id: Some("attempt-1".into()),
        instance_id: 1,
        location_id: 2,
        proxy_url: Url::parse("https://proxy.example.com").unwrap(),
    };

    let cancelled = remember_mfa_auth_session(&state, "token-1".into(), route());
    let cancelled_result = Err(mfa::MfaError::Cancelled);
    assert!(cleanup_mfa_route_for_outcome(
        &state,
        Some(("token-1", &cancelled)),
        &cancelled_result,
    ));

    let terminal = remember_mfa_auth_session(&state, "token-1".into(), route());
    let terminal_result = Err(mfa::MfaError::AttemptLimit {
        message: "attempt limit reached".into(),
    });
    assert!(cleanup_mfa_route_for_outcome(
        &state,
        Some(("token-1", &terminal)),
        &terminal_result,
    ));

    let retryable = remember_mfa_auth_session(&state, "token-1".into(), route());
    let retryable_result = Err(mfa::MfaError::Timeout);
    assert!(!cleanup_mfa_route_for_outcome(
        &state,
        Some(("token-1", &retryable)),
        &retryable_result,
    ));
    assert!(get_mfa_auth_session(&state, "token-1", 1, 2).is_ok());

    let advanced_result = Ok(MfaTaskOutcome::Advanced {
        next_step: 1,
        token: Some("token-1".into()),
    });
    assert!(!cleanup_mfa_route_for_outcome(
        &state,
        Some(("token-1", &retryable)),
        &advanced_result,
    ));

    let completed_result = Ok(MfaTaskOutcome::Completed {
        preshared_key: "key".into(),
    });
    assert!(cleanup_mfa_route_for_outcome(
        &state,
        Some(("token-1", &retryable)),
        &completed_result,
    ));
    assert!(get_mfa_auth_session(&state, "token-1", 1, 2).is_err());
}

#[test]
fn test_mfa_error_cleanup_keeps_retryable_errors() {
    assert!(mfa_error_is_terminal(&mfa::MfaError::MobileClientOutdated));
    assert!(mfa_error_is_terminal(&mfa::MfaError::Cancelled));
    assert!(mfa_error_is_terminal(&mfa::MfaError::AttemptLimit {
        message: "attempt limit reached".into(),
    }));
    assert!(mfa_error_is_terminal(&mfa::MfaError::MfaRejected {
        message: "Unauthorized".into(),
    }));
    assert!(!mfa_code_error_is_terminal(&mfa::MfaError::MfaRejected {
        message: "Unauthorized".into(),
    }));
    assert!(!mfa_code_error_is_terminal(&mfa::MfaError::MfaRejected {
        message: "unauthorized".into(),
    }));
    assert!(!mfa_error_is_terminal(&mfa::MfaError::NetworkError {
        message: "proxy unavailable".into(),
    }));
    assert!(!mfa_error_is_terminal(&mfa::MfaError::ProxyError {
        status: 503,
        message: "unavailable".into(),
    }));
    assert!(!mfa_error_is_terminal(&mfa::MfaError::Timeout));
}

#[test]
fn test_mfa_code_rejection_keeps_route_for_retry() {
    let state = AppState::new(AppConfig::default(), None);
    let route = MfaAuthSession {
        contract: MfaContract::MultiStep,
        step_attempt_id: Some("attempt-1".into()),
        instance_id: 1,
        location_id: 2,
        proxy_url: Url::parse("https://proxy.example.com").unwrap(),
    };
    let current = remember_mfa_auth_session(&state, "code-token".into(), route);

    for message in [
        "Unauthorized",
        " unauthorized ",
        "invalid code",
        " Invalid Code ",
    ] {
        let rejected = mfa::MfaError::MfaRejected {
            message: message.into(),
        };
        assert!(!mfa_code_error_is_terminal(&rejected));
        if mfa_code_error_is_terminal(&rejected) {
            forget_mfa_auth_session_if_current(&state, "code-token", &current);
        }
        assert!(get_mfa_auth_session(&state, "code-token", 1, 2).is_ok());
    }

    let session_expired = mfa::MfaError::MfaRejected {
        message: "invalid code: session expired".into(),
    };
    assert!(mfa_code_error_is_terminal(&session_expired));

    let attempt_limit = mfa::MfaError::AttemptLimit {
        message: "Too many failed MFA attempts".into(),
    };
    assert!(mfa_code_error_is_terminal(&attempt_limit));
    forget_mfa_auth_session_if_current(&state, "code-token", &current);
    assert!(get_mfa_auth_session(&state, "code-token", 1, 2).is_err());
}

#[test]
fn test_mfa_route_uses_stored_attempt_and_rejects_conflicts() {
    let route = MfaAuthSession {
        contract: MfaContract::MultiStep,
        step_attempt_id: Some("attempt-1".into()),
        instance_id: 1,
        location_id: 2,
        proxy_url: Url::parse("https://proxy.example.com").unwrap(),
    };
    assert_eq!(
        mfa_route_step_attempt_id(&route, None).unwrap().as_deref(),
        Some("attempt-1")
    );
    assert_eq!(
        mfa_route_step_attempt_id(&route, Some("attempt-1".into()))
            .unwrap()
            .as_deref(),
        Some("attempt-1")
    );
    assert!(mfa_route_step_attempt_id(&route, Some("stale".into())).is_err());
}

#[tokio::test]
async fn test_mfa_begin_step_starts_multi_step_first_step() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/mfa-flow/start"))
        .respond_with(flow_start_response(
            "token-1",
            "attempt-1",
            "step-challenge",
        ))
        .expect(1)
        .mount(&server)
        .await;

    let result = begin_mfa_step(
        MfaContract::MultiStep,
        mock_url(&server),
        MfaMethod::Totp,
        MfaBeginStepInput::Start(Box::new(start_request())),
        1,
    )
    .await
    .unwrap();

    assert_eq!(result.token, "token-1");
    assert_eq!(result.challenge.as_deref(), Some("step-challenge"));
    assert_eq!(result.step_attempt_id.as_deref(), Some("attempt-1"));
    server.verify().await;
}

#[tokio::test]
async fn test_mfa_begin_step_starts_multi_step_fido2_with_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/mfa-flow/start"))
        .respond_with(fido2_flow_start_response(
            "token-1",
            "attempt-1",
            "fido2-challenge",
            &["credential-1"],
        ))
        .expect(1)
        .mount(&server)
        .await;

    let result = begin_mfa_step(
        MfaContract::MultiStep,
        mock_url(&server),
        MfaMethod::Fido2,
        MfaBeginStepInput::Start(Box::new(start_request_with_method(MfaMethod::Fido2))),
        1,
    )
    .await
    .unwrap();

    assert_eq!(result.token, "token-1");
    assert_eq!(result.challenge.as_deref(), Some("fido2-challenge"));
    assert_eq!(result.step_attempt_id.as_deref(), Some("attempt-1"));
    assert_eq!(result.credential_ids, vec!["credential-1"]);
    server.verify().await;
}

#[tokio::test]
async fn test_mfa_begin_step_rejects_legacy_fido2_before_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/client-mfa/start"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;

    let err = begin_mfa_step(
        MfaContract::Legacy,
        mock_url(&server),
        MfaMethod::Fido2,
        MfaBeginStepInput::Start(Box::new(start_request_with_method(MfaMethod::Fido2))),
        1,
    )
    .await
    .unwrap_err();

    assert!(err
        .to_string()
        .contains("FIDO2 requires the multi-step MFA contract"));
    server.verify().await;
}

#[tokio::test]
async fn test_mfa_begin_step_keeps_legacy_step_zero() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/client-mfa/start"))
        .respond_with(start_response(
            "token-1",
            Some("start-challenge"),
            None,
            None,
        ))
        .expect(1)
        .mount(&server)
        .await;

    let result = begin_mfa_step(
        MfaContract::Legacy,
        mock_url(&server),
        MfaMethod::Totp,
        MfaBeginStepInput::Start(Box::new(start_request())),
        1,
    )
    .await
    .unwrap();

    assert_eq!(result.token, "token-1");
    assert_eq!(result.challenge.as_deref(), Some("start-challenge"));
    assert!(result.step_attempt_id.is_none());
    server.verify().await;
}

#[tokio::test]
async fn test_mfa_begin_step_rejects_missing_multi_step_first_step() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/mfa-flow/start"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(MfaFlowStartResponse {
                outcome: Some(mfa_flow_start_response::Outcome::Accepted(
                    MfaFlowStartAccepted {
                        token: "token-1".into(),
                        first_step: None,
                    },
                )),
            }),
        )
        .expect(1)
        .mount(&server)
        .await;

    let err = begin_mfa_step(
        MfaContract::MultiStep,
        mock_url(&server),
        MfaMethod::Totp,
        MfaBeginStepInput::Start(Box::new(start_request())),
        1,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("first step"));
    server.verify().await;
}

#[tokio::test]
async fn test_mfa_begin_step_continues_existing_token_without_start() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/mfa-flow/step-start"))
        .respond_with(step_response("attempt-2", Some("step-challenge")))
        .expect(1)
        .mount(&server)
        .await;

    let result = begin_mfa_step(
        MfaContract::MultiStep,
        mock_url(&server),
        MfaMethod::Email,
        MfaBeginStepInput::Continue("token-2".into()),
        1,
    )
    .await
    .unwrap();

    assert_eq!(result.token, "token-2");
    assert_eq!(result.challenge.as_deref(), Some("step-challenge"));
    assert_eq!(result.step_attempt_id.as_deref(), Some("attempt-2"));
    server.verify().await;
}

#[tokio::test]
async fn test_mfa_begin_step_rejects_legacy_continuation() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/mfa-flow/step-start"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;

    let err = begin_mfa_step(
        MfaContract::Legacy,
        mock_url(&server),
        MfaMethod::Totp,
        MfaBeginStepInput::Continue("token-1".into()),
        1,
    )
    .await
    .unwrap_err();

    assert!(err
        .to_string()
        .contains("The legacy MFA contract does not support step start"));
    server.verify().await;
}

fn finish_response(outcome: Option<mfa_step_result::Outcome>) -> mfa::MfaFinishResponse {
    mfa::MfaFinishResponse::MultiStep {
        result: MfaStepResult { outcome },
    }
}

#[test]
fn test_classify_mfa_response_advanced() {
    let response = finish_response(Some(mfa_step_result::Outcome::Advanced(MfaAdvanced {
        next_step: 2,
    })));

    assert!(matches!(
        classify_mfa_response(response, MfaContract::MultiStep),
        Ok(MfaTaskOutcome::Advanced {
            next_step: 2,
            token: None,
        })
    ));
}

#[test]
fn test_classify_fido2_response_preserves_token_on_advanced() {
    let response = finish_response(Some(mfa_step_result::Outcome::Advanced(MfaAdvanced {
        next_step: 2,
    })));

    assert!(matches!(
        classify_fido2_response(response, "fido2-token".into(), MfaContract::MultiStep),
        Ok(MfaTaskOutcome::Advanced {
            next_step: 2,
            token: Some(token),
        }) if token == "fido2-token"
    ));
}

#[test]
fn test_classify_mfa_response_completed() {
    let response = finish_response(Some(mfa_step_result::Outcome::Completed(MfaCompleted {
        preshared_key: "completed-key".into(),
    })));

    assert!(matches!(
        classify_mfa_response(response, MfaContract::MultiStep),
        Ok(MfaTaskOutcome::Completed { preshared_key }) if preshared_key == "completed-key"
    ));
}

#[test]
fn test_classify_mfa_response_rejects_missing_multi_step_outcome() {
    let response = finish_response(None);
    assert!(matches!(
        classify_mfa_response(response, MfaContract::MultiStep),
        Err(mfa::MfaError::Other { message })
            if message == "MFA flow response did not include an outcome"
    ));
}

#[test]
fn test_classify_mfa_response_legacy_completion() {
    let response = mfa::MfaFinishResponse::Legacy {
        preshared_key: "legacy-key".into(),
    };

    assert!(matches!(
        classify_mfa_response(response, MfaContract::Legacy),
        Ok(MfaTaskOutcome::Completed { preshared_key }) if preshared_key == "legacy-key"
    ));
}

#[test]
fn test_classify_mfa_response_rejects_contract_mismatch() {
    assert!(matches!(
        classify_mfa_response(
            mfa::MfaFinishResponse::Legacy {
                preshared_key: "legacy-key".into(),
            },
            MfaContract::MultiStep,
        ),
        Err(mfa::MfaError::Other { message })
            if message == "MFA finish response did not match the selected contract"
    ));
    assert!(matches!(
        classify_mfa_response(
            finish_response(Some(mfa_step_result::Outcome::Advanced(MfaAdvanced {
                next_step: 1,
            }))),
            MfaContract::Legacy,
        ),
        Err(mfa::MfaError::Other { message })
            if message == "MFA finish response did not match the selected contract"
    ));
}

#[test]
fn test_classify_mfa_response_rejects_awaiting_external() {
    let response = finish_response(Some(mfa_step_result::Outcome::AwaitingExternal(
        MfaAwaitingExternal {},
    )));

    assert!(matches!(
        classify_mfa_response(response, MfaContract::MultiStep),
        Err(mfa::MfaError::Other { message })
            if message == "The server returned an unexpected verification state"
    ));
}

fn config_session(deadline_timestamp: i64) -> MfaConfigSession {
    MfaConfigSession {
        instance_id: 1,
        proxy_url: Url::parse("https://proxy.example.com").expect("valid proxy URL"),
        session_token: "session-token".into(),
        deadline_timestamp,
        capabilities: MfaCapabilities::default(),
        email_fallback: false,
    }
}

fn store_config_session(state: &AppState, uid: Uuid, deadline_timestamp: i64) {
    state
        .mfa_config_sessions
        .lock()
        .expect("mfa_config_sessions mutex poisoned")
        .insert(uid, config_session(deadline_timestamp));
}

fn live_session(state: &AppState) -> Uuid {
    let uid = Uuid::new_v4();
    store_config_session(state, uid, Utc::now().timestamp() + 600);
    uid
}

fn sessions_are_empty(state: &AppState) -> bool {
    state
        .mfa_config_sessions
        .lock()
        .expect("mfa_config_sessions mutex poisoned")
        .is_empty()
}

fn ceremonies_are_empty(state: &AppState) -> bool {
    state
        .mfa_config_ceremonies
        .lock()
        .expect("mfa_config_ceremonies mutex poisoned")
        .is_empty()
}

#[test]
fn test_mfa_config_cancel_before_the_ceremony_expires_the_session() {
    let state = AppState::new(AppConfig::default(), None);
    let uid = live_session(&state);

    cancel_mfa_config_session(&state, uid);

    // The setup claims its ceremony first, then finds the session gone.
    let err = get_mfa_config_session(&state, &uid.to_string()).unwrap_err();
    assert!(err.contains("session_expired"), "{err}");
}

#[test]
fn test_mfa_config_cancel_during_the_ceremony_cancels_the_token() {
    let state = AppState::new(AppConfig::default(), None);
    let uid = live_session(&state);
    let ceremony = CeremonyGuard::register(&state, uid).expect("first ceremony registers");
    assert!(!ceremony.is_cancelled());

    cancel_mfa_config_session(&state, uid);

    // What both the pre-prompt and post-attestation checkpoints read.
    assert!(ceremony.is_cancelled());
    assert!(ceremony.token().is_cancelled());
}

#[test]
fn test_mfa_config_cancel_after_the_ceremony_clears_both_maps() {
    let state = AppState::new(AppConfig::default(), None);
    let uid = live_session(&state);
    drop(CeremonyGuard::register(&state, uid).expect("ceremony registers"));

    cancel_mfa_config_session(&state, uid);

    assert!(sessions_are_empty(&state));
    assert!(ceremonies_are_empty(&state));
}

#[test]
fn test_mfa_config_cancel_of_an_unknown_session_is_harmless() {
    let state = AppState::new(AppConfig::default(), None);

    cancel_mfa_config_session(&state, Uuid::new_v4());

    assert!(sessions_are_empty(&state));
    assert!(ceremonies_are_empty(&state));
}

#[test]
fn test_mfa_config_abort_attempt_cancels_the_token_and_keeps_the_session() {
    let state = AppState::new(AppConfig::default(), None);
    let uid = live_session(&state);
    let attempt = CeremonyGuard::register(&state, uid).expect("attempt registers");

    abort_mfa_config_attempt(&state, uid);

    assert!(attempt.is_cancelled());
    assert!(ceremonies_are_empty(&state));
    assert!(get_mfa_config_session(&state, &uid.to_string()).is_ok());
    drop(CeremonyGuard::register(&state, uid).expect("the slot is free again"));
}

#[test]
fn test_ceremony_guard_rejects_a_second_claim() {
    let state = AppState::new(AppConfig::default(), None);
    let uid = live_session(&state);
    let _first = CeremonyGuard::register(&state, uid).expect("first ceremony registers");

    // The guard is not Debug, so the error comes out by hand.
    let Err(err) = CeremonyGuard::register(&state, uid) else {
        panic!("a second claim must be refused");
    };

    assert!(matches!(err, MfaConfigError::SecurityKey { .. }));
}

#[test]
fn test_ceremony_guard_drop_leaves_a_newer_ceremony_alone() {
    let state = AppState::new(AppConfig::default(), None);
    let uid = live_session(&state);
    let first = CeremonyGuard::register(&state, uid).expect("first ceremony registers");
    cancel_mfa_config_session(&state, uid);
    let second = CeremonyGuard::register(&state, uid).expect("the slot is free again");

    drop(first);

    assert!(!second.is_cancelled());
    // Read out before asserting, or a failure poisons the lock the live guard still needs.
    let held = state
        .mfa_config_ceremonies
        .lock()
        .expect("mfa_config_ceremonies mutex poisoned")
        .get(&uid)
        .map(|ceremony| ceremony.id);
    assert_eq!(held, Some(second.id));
}

#[test]
fn test_parse_mfa_config_session_id_rejects_a_malformed_id() {
    assert!(parse_mfa_config_session_id("not-a-uuid").is_err());
    assert!(parse_mfa_config_session_id(&Uuid::new_v4().to_string()).is_ok());
}

#[test]
fn test_get_mfa_config_session_prunes_an_expired_entry() {
    let state = AppState::new(AppConfig::default(), None);
    let uid = Uuid::new_v4();
    store_config_session(&state, uid, Utc::now().timestamp() - 1);

    let err = get_mfa_config_session(&state, &uid.to_string()).unwrap_err();

    assert!(err.contains("session_expired"), "{err}");
    assert!(sessions_are_empty(&state));
}
