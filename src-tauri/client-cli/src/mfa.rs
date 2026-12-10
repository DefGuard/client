//! Connect-time VPN MFA thin wrapper over `defguard_core::mfa`.
//!
//! Supports TOTP, email, OIDC, and mobile-approve methods for single- and
//! multi-step verification. The CLI reports FIDO2 and biometric steps, which
//! it cannot run, and stops.
//!
//! CLI-specific code (method resolution from flags, browser-open, QR
//! rendering, TTY prompting) stays here; all HTTP, WebSocket, and poll
//! logic delegates to `defguard_core::mfa`.

use std::{
    future::Future,
    io::{stderr, stdin, Write},
};

use clap::builder::{PossibleValue, PossibleValuesParser};
use defguard_client_proto::defguard::{
    client_types::MfaMethod, enterprise::posture::v2::DevicePostureData,
};
use defguard_core::{
    database::{
        models::{
            instance::Instance,
            location::{
                infer_mfa_method, Location, LocationMfaMethod, LocationMfaMode, LocationMfaStep,
            },
            wireguard_keys::WireguardKeys,
            Id,
        },
        DbPool,
    },
    mfa,
    mfa_contract::MfaContract,
    proto::client_types::mfa_step_result,
};
use secrecy::{ExposeSecret, SecretString};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use url::Url;

use crate::{
    mfa_code::{obtain_code, CodeSource, MfaContext, MfaStepContext},
    mfa_qr,
    state::CliError,
};

/// Convert a `defguard_core::mfa::MfaError` into a [`CliError`].
fn into_cli(err: mfa::MfaError) -> CliError {
    let msg = err.to_string();
    match err {
        mfa::MfaError::NetworkError { .. }
        | mfa::MfaError::ProxyError { .. }
        | mfa::MfaError::Other { .. } => CliError::Other(msg),
        mfa::MfaError::MfaRejected { .. }
        | mfa::MfaError::PostureRejected { .. }
        | mfa::MfaError::DeviceProofFailed { .. }
        | mfa::MfaError::AttemptLimit { .. }
        | mfa::MfaError::MobileClientOutdated
        | mfa::MfaError::Timeout => CliError::MfaFailed(msg),
        mfa::MfaError::Cancelled => CliError::Cancelled(msg),
    }
}

/// Resolve the effective MFA method for a single-step location.
///
/// When `method_override` is `Some`, parses it into [`MfaMethod`]; otherwise
/// delegates to [`infer_method`] which respects the location's
/// [`LocationMfaMode`].
///
/// Rejects `--mfa-method oidc` on Internal-mode locations.
pub(crate) fn resolve_method(
    location: &Location<Id>,
    method_override: Option<&str>,
) -> Result<MfaMethod, CliError> {
    if let Some(step) = location.mfa_steps.first() {
        if step_candidates(step).is_empty() {
            return Err(CliError::MfaFailed(format!(
                "Location '{}' has no MFA method the CLI can run. \
                 Use the desktop or mobile client.",
                location.name
            )));
        }
    }

    let method = if let Some(raw) = method_override {
        let method = parse_method(raw)?;
        if !is_cli_drivable_method(method) {
            return Err(CliError::InvalidInput(format!(
                "--mfa-method {raw} is not supported by the CLI. \
                 Use the desktop or mobile client."
            )));
        }
        // Edge rejects OIDC for Internal locations, so fail before starting MFA.
        if method == LocationMfaMethod::Oidc
            && location.location_mfa_mode == LocationMfaMode::Internal
        {
            return Err(CliError::InvalidInput(
                "--mfa-method oidc is only valid for locations that use external (OIDC) MFA."
                    .into(),
            ));
        }
        method.into()
    } else {
        infer_method(location)
    };

    Ok(method)
}

/// Validate flags against one method per verification step.
///
/// `--code` accepts one code, so multi-step locations need one code per step.
/// Code input requires TOTP or email; `--qr-file` requires mobile approval.
pub(crate) fn validate_mfa_flags(
    plan: &[MfaMethod],
    location_name: &str,
    code: Option<&str>,
    code_command: Option<&str>,
    qr_file: Option<&str>,
) -> Result<(), CliError> {
    if code.is_some() && plan.len() > 1 {
        return Err(CliError::InvalidInput(
            "--code accepts one code; multi-step locations need one code per step. \
             Use --code-command or a TTY."
                .into(),
        ));
    }

    let takes_code = plan
        .iter()
        .any(|method| matches!(method, MfaMethod::Totp | MfaMethod::Email));
    if !takes_code && (code.is_some() || code_command.is_some()) {
        return Err(CliError::InvalidInput(format!(
            "Location '{location_name}' cannot use --code or --code-command \
             because no verification step accepts a code",
        )));
    }

    if !plan.contains(&MfaMethod::MobileApprove) && qr_file.is_some() {
        return Err(CliError::InvalidInput(
            "--qr-file is only valid with mobile-approve MFA".into(),
        ));
    }

    Ok(())
}

/// Methods the CLI can run. Keep this list aligned with the desktop's
/// `isDesktopDrivable`; FIDO2 and biometric use flows the CLI cannot run.
fn is_cli_drivable_method(method: LocationMfaMethod) -> bool {
    matches!(
        method,
        LocationMfaMethod::Totp
            | LocationMfaMethod::Email
            | LocationMfaMethod::Oidc
            | LocationMfaMethod::MobileApprove
    )
}

fn ensure_multistep_contract(contract: MfaContract) -> Result<(), CliError> {
    if contract == MfaContract::MultiStep {
        Ok(())
    } else {
        Err(CliError::MfaFailed(
            "This location's MFA plan requires the multi-step MFA contract".into(),
        ))
    }
}

/// Format a step prefix such as `[2/4] `.
///
/// Pad the step number so all prefixes in a run have the same width.
fn step_badge(index: usize, total: usize) -> String {
    format!("[{:>w$}/{total}] ", index + 1, w = decimal_digits(total))
}

/// Return the count of decimal digits in `n`.
fn decimal_digits(n: usize) -> usize {
    if n == 0 {
        1
    } else {
        n.ilog10() as usize + 1
    }
}

/// Return the step prefix, or an empty string when no step context exists.
pub(crate) fn opt_step_badge(step: Option<&MfaStepContext>) -> String {
    step.map_or_default(|step| step_badge(step.index, step.total))
}

/// Return the indentation for text below a step prefix.
fn step_indent(badge: &str) -> String {
    " ".repeat(badge.len().max(2))
}

pub(crate) fn step_method_label(method: LocationMfaMethod) -> &'static str {
    match method {
        LocationMfaMethod::Totp => "Authenticator app",
        LocationMfaMethod::Email => "Email",
        LocationMfaMethod::Oidc => "OpenID",
        LocationMfaMethod::MobileApprove => "Mobile App Approval",
        _ => method.as_str(),
    }
}

/// Return methods the CLI can run for one step.
///
/// Prefer configured methods. If none are configured, return every supported
/// method because Edge decides which methods are available.
fn step_candidates(step: &LocationMfaStep) -> Vec<LocationMfaMethod> {
    let configured: Vec<LocationMfaMethod> = step
        .methods
        .iter()
        .filter(|entry| entry.configured && is_cli_drivable_method(entry.method))
        .map(|entry| entry.method)
        .collect();
    if configured.is_empty() {
        return step
            .methods
            .iter()
            .filter(|entry| is_cli_drivable_method(entry.method))
            .map(|entry| entry.method)
            .collect();
    }
    configured
}

pub(crate) fn join_methods(methods: &[LocationMfaMethod]) -> String {
    methods
        .iter()
        .map(LocationMfaMethod::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Parse a selected method and verify that the CLI can run it for this step.
fn pick_step_method(
    raw: &str,
    candidates: &[LocationMfaMethod],
    index: usize,
    location_name: &str,
) -> Result<LocationMfaMethod, CliError> {
    let picked = parse_method(raw)?;
    if !is_cli_drivable_method(picked) {
        return Err(CliError::InvalidInput(format!(
            "MFA method {raw} is not supported by the CLI for step {}. \
             Use the desktop or mobile client.",
            index + 1
        )));
    }
    if !candidates.contains(&picked) {
        return Err(CliError::InvalidInput(format!(
            "'{raw}' is not available for step {} of '{location_name}' (usable: {}).",
            index + 1,
            join_methods(candidates)
        )));
    }
    Ok(picked)
}

/// Resolve one method for each verification step.
///
/// Precedence is one-off flags, the saved plan, the only usable method, and
/// then an interactive choice. Return whether prompting occurred so the caller
/// can show a command to save the plan.
pub(crate) fn resolve_step_plan(
    location: &Location<Id>,
    one_off: &[String],
    interactive: bool,
) -> Result<(Vec<MfaMethod>, bool), CliError> {
    let steps = &location.mfa_steps;
    if one_off.len() > steps.len() {
        return Err(CliError::InvalidInput(format!(
            "Location '{}' has {} verification steps but {} --mfa-step values were given.",
            location.name,
            steps.len(),
            one_off.len()
        )));
    }

    let mut plan = Vec::with_capacity(steps.len());
    let mut interacted = false;
    for (index, step) in steps.iter().enumerate() {
        let candidates = step_candidates(step);
        if candidates.is_empty() {
            return Err(CliError::MfaFailed(format!(
                "Step {} of '{}' has no MFA method the CLI can run. \
                 Use the desktop client.",
                index + 1,
                location.name
            )));
        }

        let saved = location
            .mfa_step_plan
            .get(index)
            .filter(|method| candidates.contains(method));

        let method = if let Some(raw) = one_off.get(index) {
            pick_step_method(raw, &candidates, index, &location.name)?
        } else if let Some(saved) = saved {
            *saved
        } else if candidates.len() == 1 {
            candidates[0]
        } else if interactive {
            interacted = true;
            prompt_step_method(&location.name, index, steps.len(), &candidates)?
        } else {
            return Err(CliError::MfaInputRequired(format!(
                "Step {} of '{}' has multiple methods ({}). \
                 Pass --mfa-step or use a TTY.",
                index + 1,
                location.name,
                join_methods(&candidates)
            )));
        };
        plan.push(method.into());
    }
    Ok((plan, interacted))
}

/// Ask which method to use for one step.
fn prompt_step_method(
    location_name: &str,
    index: usize,
    step_count: usize,
    candidates: &[LocationMfaMethod],
) -> Result<LocationMfaMethod, CliError> {
    let badge = step_badge(index, step_count);
    let indent = step_indent(&badge);
    eprintln!("{badge}Choose an MFA method for '{location_name}':");
    for (n, method) in candidates.iter().enumerate() {
        eprintln!(
            "{indent}  {}) {} ({})",
            n + 1,
            step_method_label(*method),
            method.as_str()
        );
    }
    eprint!("{indent}Enter choice [1-{} or name]: ", candidates.len());
    stderr().flush().ok();

    let mut input = String::new();
    stdin()
        .read_line(&mut input)
        .map_err(|e| CliError::MfaFailed(format!("Failed to read choice: {e}")))?;
    let input = input.trim();

    let numbered = input
        .parse::<usize>()
        .ok()
        .filter(|n| (1..=candidates.len()).contains(n));
    match numbered {
        Some(n) => Ok(candidates[n - 1]),
        None => pick_step_method(input, candidates, index, location_name),
    }
}

/// Start an MFA session using the contract persisted for the instance.
async fn start_session(
    location: &Location<Id>,
    instance: &Instance<Id>,
    selected_methods: Vec<MfaMethod>,
    posture_data: Option<DevicePostureData>,
    pool: &DbPool,
) -> Result<(Url, mfa::MfaStartResponse, MfaContract), CliError> {
    let wireguard_keys = WireguardKeys::find_by_instance_id(pool, instance.id)
        .await
        .map_err(|e| CliError::Other(e.to_string()))?
        .ok_or_else(|| {
            CliError::Other(format!(
                "WireGuard keys not found for instance {}",
                instance.name
            ))
        })?;

    let proxy_url = Url::parse(&instance.proxy_url)
        .map_err(|e| CliError::Other(format!("Invalid proxy URL: {e}")))?;
    check_proxy_scheme(&proxy_url);

    debug!("Starting MFA session for location {}", location.name);
    let contract = instance.mfa_contract;
    let instance_id = instance.id;
    let start = mfa::mfa_start(
        contract,
        proxy_url.clone(),
        mfa::MfaStartRequest {
            location_id: location.network_id,
            pubkey: wireguard_keys.pubkey,
            posture_data,
            selected_methods,
        },
        async move |challenge| {
            defguard_client_posture::possession::solve(instance_id, challenge).await
        },
    )
    .await
    .map_err(into_cli)?;

    Ok((proxy_url, start, contract))
}

/// Reject methods that `authorize` cannot run.
fn check_code_method(method: MfaMethod) -> Result<(), CliError> {
    if !is_cli_drivable_method(method.into()) {
        return Err(CliError::MfaFailed(format!(
            "MFA method {method:?} is not supported by the CLI. Use the desktop or mobile client."
        )));
    }
    if !matches!(method, MfaMethod::Totp | MfaMethod::Email) {
        return Err(CliError::Other(format!(
            "Internal error: {method:?} MFA must use its dedicated flow, not authorize"
        )));
    }
    Ok(())
}

/// Run the VPN MFA handshake for a single-step location (TOTP or email).
///
/// The HTTP calls are handled by `defguard_core::mfa`; this function
/// handles CLI-specific code sourcing (TTY / --code / --code-command).
pub(crate) async fn authorize(
    location: &Location<Id>,
    source: &CodeSource,
    instance: &Instance<Id>,
    method: MfaMethod,
    posture_data: Option<DevicePostureData>,
    pool: &DbPool,
) -> Result<SecretString, CliError> {
    check_code_method(method)?;

    let (proxy_url, info, contract) =
        start_session(location, instance, vec![method], posture_data, pool).await?;

    let ctx = MfaContext {
        instance: instance.name.clone(),
        location: location.name.clone(),
        step: None,
    };
    let code = obtain_code(source, &ctx)?;

    let finish = mfa::mfa_finish(
        contract,
        proxy_url,
        mfa::MfaFinishRequest {
            token: info.token,
            step_attempt_id: info.first_step.step_attempt_id,
            submission: Some(mfa::MfaFinishSubmission::Code(
                code.expose_secret().to_string(),
            )),
        },
    )
    .await
    .map_err(into_cli)?;

    finish_psk(finish, contract)?.ok_or_else(|| {
        CliError::Other("The server returned an unexpected verification state".into())
    })
}

/// Run a multi-step MFA handshake.
///
/// Start one session with `plan`, complete each step, and return the key after
/// the server reports completion. Code steps use `--code-command` or a TTY;
/// OIDC uses the browser, and mobile approval uses a QR code.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn authorize_multistep(
    location: &Location<Id>,
    code_command: Option<&str>,
    plan: &[MfaMethod],
    instance: &Instance<Id>,
    posture_data: Option<DevicePostureData>,
    pool: &DbPool,
    qr_file: Option<&str>,
    json_mode: bool,
) -> Result<SecretString, CliError> {
    if plan.is_empty() {
        return Err(CliError::Other("MFA step plan is empty".into()));
    }
    ensure_multistep_contract(instance.mfa_contract)?;

    debug!(
        "Starting multi-step MFA session for location {} ({} steps)",
        location.name,
        plan.len()
    );
    let (proxy_url, info, contract) =
        start_session(location, instance, plan.to_vec(), posture_data, pool).await?;

    let token = info.token;
    let mut first_step = Some(info.first_step);
    for (index, method) in plan.iter().enumerate() {
        debug!("Running MFA step {}/{} ({method:?})", index + 1, plan.len());

        let step = if contract == MfaContract::MultiStep {
            Some(match first_step.take() {
                Some(step) => step,
                None => step_start(&proxy_url, &token, *method).await?,
            })
        } else {
            None
        };

        let step_ctx = MfaStepContext {
            index,
            total: plan.len(),
            method: LocationMfaMethod::from(*method),
        };

        let finish = match method {
            MfaMethod::Totp | MfaMethod::Email => {
                let source = match code_command {
                    Some(cmd) => CodeSource::Command(cmd.to_string()),
                    // Let obtain_code handle the TTY check and error.
                    None => CodeSource::Interactive,
                };
                let ctx = MfaContext {
                    instance: instance.name.clone(),
                    location: location.name.clone(),
                    step: Some(step_ctx),
                };
                let code = obtain_code(&source, &ctx)?;

                mfa::mfa_finish(
                    contract,
                    proxy_url.clone(),
                    mfa::MfaFinishRequest {
                        token: token.clone(),
                        step_attempt_id: step
                            .as_ref()
                            .and_then(|step| step.step_attempt_id.clone()),
                        submission: Some(mfa::MfaFinishSubmission::Code(
                            code.expose_secret().to_string(),
                        )),
                    },
                )
                .await
                .map_err(into_cli)?
            }
            MfaMethod::Oidc => {
                run_oidc_step(
                    contract,
                    &proxy_url,
                    &token,
                    step.and_then(|step| step.step_attempt_id),
                    Some(&step_ctx),
                    json_mode,
                )
                .await?
            }
            MfaMethod::MobileApprove => {
                let challenge = step
                    .as_ref()
                    .and_then(|step| step.challenge.clone())
                    .ok_or_else(|| {
                        CliError::Other(
                            "Edge did not return a challenge for mobile-approve MFA".into(),
                        )
                    })?;
                run_mobile_step(
                    contract,
                    &proxy_url,
                    &token,
                    step.as_ref()
                        .and_then(|step| step.step_attempt_id.as_deref()),
                    &challenge,
                    &instance.uuid,
                    qr_file,
                    Some(&step_ctx),
                    json_mode,
                )
                .await?
            }
            _ => {
                return Err(CliError::MfaFailed(format!(
                    "MFA method {method:?} is not supported by the CLI for step {}. \
                     Use the desktop or mobile client.",
                    index + 1
                )));
            }
        };

        if let Some(psk) = finish_psk(finish, contract)? {
            return Ok(psk);
        }
    }

    Err(CliError::Other(
        "MFA completed without a preshared key".into(),
    ))
}

/// Open a step on an existing session.
async fn step_start(
    proxy_url: &Url,
    token: &str,
    method: MfaMethod,
) -> Result<mfa::MfaStepStartResponse, CliError> {
    mfa::mfa_step_start(proxy_url.clone(), token.to_string(), method)
        .await
        .map_err(into_cli)
}

/// Extract a preshared key from a finish response.
///
/// Return `None` when the server advanced to another step.
fn finish_psk(
    finish: mfa::MfaFinishResponse,
    contract: MfaContract,
) -> Result<Option<SecretString>, CliError> {
    let outcome = match (&finish, contract) {
        (mfa::MfaFinishResponse::Legacy { .. }, MfaContract::Legacy) => None,
        (mfa::MfaFinishResponse::MultiStep { result }, MfaContract::MultiStep) => {
            let Some(outcome) = result.outcome.as_ref() else {
                return Err(CliError::Other(
                    "MFA flow response did not include an outcome".into(),
                ));
            };
            Some(outcome)
        }
        _ => {
            return Err(CliError::Other(
                "MFA finish response did not match the selected contract".into(),
            ));
        }
    };
    if matches!(outcome, Some(mfa_step_result::Outcome::AwaitingExternal(_))) {
        return Err(CliError::Other(
            "The server returned an unexpected verification state".into(),
        ));
    }
    if let Some(psk) = mfa::completed_preshared_key(&finish) {
        info!("MFA session completed, preshared key obtained");
        Ok(Some(SecretString::from(psk)))
    } else {
        debug!("MFA step passed, the session advanced to the next step");
        Ok(None)
    }
}

/// Run an MFA operation with Ctrl-C cancellation.
async fn with_ctrl_c<T, F>(run: impl FnOnce(CancellationToken) -> F) -> T
where
    F: Future<Output = T>,
{
    let cancel = CancellationToken::new();
    let cancel_clone = cancel.clone();
    let ctrlc_handle = tokio::spawn(async move {
        tokio::signal::ctrl_c().await.ok();
        cancel_clone.cancel();
    });

    let result = run(cancel).await;
    ctrlc_handle.abort();
    result
}

/// Build the browser URL for an OIDC step.
fn oidc_browser_url(
    proxy_url: &Url,
    token: &str,
    step_attempt_id: Option<&str>,
) -> Result<Url, CliError> {
    let mut url = proxy_url
        .join("openid/mfa")
        .map_err(|e| CliError::Other(format!("Failed to build OIDC MFA URL: {e}")))?;
    let mut query = url.query_pairs_mut();
    query.append_pair("token", token);
    if let Some(id) = step_attempt_id {
        query.append_pair("step_attempt_id", id);
    }
    drop(query);
    Ok(url)
}

/// Open the OIDC page and poll for the result.
async fn run_oidc_step(
    contract: MfaContract,
    proxy_url: &Url,
    token: &str,
    step_attempt_id: Option<String>,
    step: Option<&MfaStepContext>,
    json_mode: bool,
) -> Result<mfa::MfaFinishResponse, CliError> {
    let browser_url = oidc_browser_url(proxy_url, token, step_attempt_id.as_deref())?;

    let badge = opt_step_badge(step);
    if !json_mode {
        eprintln!("{badge}Open this URL to authenticate:");
        eprintln!("{}{browser_url}", step_indent(&badge));
        eprintln!("{badge}Waiting for browser authentication... (Ctrl-C to cancel)");
    }
    open_url(browser_url.as_ref(), &badge, json_mode);

    with_ctrl_c(|cancel| {
        mfa::poll_openid_mfa(
            contract,
            proxy_url.clone(),
            token.to_string(),
            step_attempt_id,
            cancel,
        )
    })
    .await
    .map_err(into_cli)
}

/// Show a mobile-approval QR code and wait for the WebSocket result.
#[allow(clippy::too_many_arguments)]
async fn run_mobile_step(
    contract: MfaContract,
    proxy_url: &Url,
    token: &str,
    step_attempt_id: Option<&str>,
    challenge: &str,
    instance_uuid: &str,
    qr_file: Option<&str>,
    step: Option<&MfaStepContext>,
    json_mode: bool,
) -> Result<mfa::MfaFinishResponse, CliError> {
    let ws_url =
        mfa::derive_ws_url(contract, proxy_url, token, step_attempt_id).map_err(into_cli)?;
    let badge = opt_step_badge(step);
    let qr_step_attempt_id = if contract == MfaContract::MultiStep {
        step_attempt_id
    } else {
        None
    };
    let payload = mfa_qr::build_qr_payload(token, challenge, instance_uuid, qr_step_attempt_id);
    mfa_qr::render_qr(&payload, qr_file, &badge, json_mode)?;
    if !json_mode {
        eprintln!("{badge}Waiting for mobile approval... (Ctrl-C to cancel)");
    }

    with_ctrl_c(|cancel| mfa::connect_mobile_approve(contract, &ws_url, cancel))
        .await
        .map_err(into_cli)
}

/// Run the OIDC MFA flow for a single-step external-IdP location.
///
/// Opens the system browser and delegates the HTTP poll to
/// `defguard_core::mfa::poll_openid_mfa`.
///
/// When `json_mode` is true, progress messages on stderr are suppressed so
/// that `--json` output consumers only see the final result/error.
pub(crate) async fn authorize_oidc(
    location: &Location<Id>,
    instance: &Instance<Id>,
    posture_data: Option<DevicePostureData>,
    pool: &DbPool,
    json_mode: bool,
) -> Result<SecretString, CliError> {
    let (proxy_url, info, contract) = start_session(
        location,
        instance,
        vec![MfaMethod::Oidc],
        posture_data,
        pool,
    )
    .await?;

    let finish = run_oidc_step(
        contract,
        &proxy_url,
        &info.token,
        info.first_step.step_attempt_id,
        None,
        json_mode,
    )
    .await?;
    finish_psk(finish, contract)?.ok_or_else(|| {
        CliError::Other("The server returned an unexpected verification state".into())
    })
}

/// Run the mobile-approve MFA flow for a single-step location.
///
/// Displays a QR code (terminal and/or `--qr-file` PNG) and delegates the
/// WebSocket connection to `defguard_core::mfa::connect_mobile_approve`.
///
/// When `json_mode` is true, progress messages on stderr are suppressed so
/// that `--json` output consumers only see the final result/error.
pub(crate) async fn authorize_mobile_approve(
    location: &Location<Id>,
    instance: &Instance<Id>,
    posture_data: Option<DevicePostureData>,
    qr_file: Option<&str>,
    pool: &DbPool,
    json_mode: bool,
) -> Result<SecretString, CliError> {
    let (proxy_url, info, contract) = start_session(
        location,
        instance,
        vec![MfaMethod::MobileApprove],
        posture_data,
        pool,
    )
    .await?;

    let challenge = info.first_step.challenge.ok_or_else(|| {
        CliError::Other("Edge did not return a challenge for mobile-approve MFA".into())
    })?;

    let finish = run_mobile_step(
        contract,
        &proxy_url,
        &info.token,
        info.first_step.step_attempt_id.as_deref(),
        &challenge,
        &instance.uuid,
        qr_file,
        None,
        json_mode,
    )
    .await?;
    finish_psk(finish, contract)?.ok_or_else(|| {
        CliError::Other("The server returned an unexpected verification state".into())
    })
}

/// MFA methods that a CLI flag can name, in `--help` order.
const MFA_METHODS: [LocationMfaMethod; 6] = [
    LocationMfaMethod::Totp,
    LocationMfaMethod::Email,
    LocationMfaMethod::Oidc,
    LocationMfaMethod::Biometric,
    LocationMfaMethod::MobileApprove,
    LocationMfaMethod::Fido2,
];

fn method_value(method: LocationMfaMethod) -> PossibleValue {
    let value = PossibleValue::new(method.as_str());
    if method == LocationMfaMethod::MobileApprove {
        value.alias("mobile_approve")
    } else {
        value
    }
}

/// Value parser that lists the MFA methods in `--help`.
///
/// With `cli_drivable_only`, `--help` omits the methods that the CLI cannot run.
/// The parser still accepts them, so the command can tell the user which client to use.
pub(crate) fn method_parser(cli_drivable_only: bool) -> PossibleValuesParser {
    PossibleValuesParser::new(MFA_METHODS.map(|method| {
        method_value(method).hide(cli_drivable_only && !is_cli_drivable_method(method))
    }))
}

/// Parse an MFA method name from a CLI flag.
pub(crate) fn parse_method(raw: &str) -> Result<LocationMfaMethod, CliError> {
    MFA_METHODS
        .into_iter()
        .find(|method| method_value(*method).matches(raw, true))
        .ok_or_else(|| {
            CliError::Usage(format!(
                "Invalid MFA method '{raw}'. Valid: {}.",
                join_methods(&MFA_METHODS)
            ))
        })
}

/// Determine the MFA method to use for a single-step location.
///
/// Delegates to the core's [`infer_mfa_method`] so that [`LocationMfaMode`]
/// is respected - an External-mode location always uses OIDC, while an
/// Internal-mode location respects the stored preference (defaulting to TOTP).
fn infer_method(location: &Location<Id>) -> MfaMethod {
    // infer_mfa_method returns None only for Disabled mode, and this runs only
    // when MFA is enabled. TOTP is the safe fallback.
    infer_mfa_method(location.location_mfa_mode, location.mfa_method)
        .map_or(MfaMethod::Totp, Into::into)
}

/// Warn if the proxy is not using HTTPS.
///
/// The one-time MFA code and the returned preshared key are sensitive and
/// would travel in cleartext over plain HTTP.
fn check_proxy_scheme(proxy_base: &Url) {
    if proxy_base.scheme() != "https" {
        warn!(
            "Proxy URL '{}' is not HTTPS; secrets will be sent in cleartext.",
            proxy_base.as_str()
        );
    }
}

/// Open a URL in the system browser.
///
/// Production: calls [`webbrowser::open`]; prints a hint to stderr on failure.
/// When `json_mode` is true, the fallback message includes the URL itself since
/// it wasn't already printed above.
/// Tests: no-op (never spawn a browser).
#[cfg(not(test))]
fn open_url(url: &str, badge: &str, json_mode: bool) {
    if webbrowser::open(url).is_err() {
        if json_mode {
            eprintln!("Could not open browser. Open this URL manually: {url}");
        } else {
            eprintln!("{badge}Could not open browser. Open the above URL manually.");
        }
    }
}

#[cfg(test)]
fn open_url(_url: &str, _badge: &str, _json_mode: bool) {
    // no-op: tests must not spawn a browser
}

#[cfg(test)]
mod tests;
