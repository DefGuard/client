use super::*;

#[test]
fn only_active_stages_count_as_running() {
    assert!(!UpdateState::Idle.is_running());
    assert!(!UpdateState::Failed {
        version: "2.4.0".into(),
        message: String::new(),
        retryable: true,
    }
    .is_running());
    assert!(UpdateState::Active(ActiveStage::Checking).is_running());
    assert!(UpdateState::Active(ActiveStage::Installing {
        version: "2.4.0".into()
    })
    .is_running());
}

#[test]
fn launched_after_update_is_taken_once() {
    let updater = Updater::new(true);
    assert!(updater.take_launched_after_update());
    assert!(!updater.take_launched_after_update());
}

#[test]
fn serializes_active_states_with_phase_and_stage_tags() {
    let json = serde_json::to_value(UpdateState::Active(ActiveStage::Downloading {
        version: "2.4.0".into(),
        downloaded: 10,
        total: Some(100),
    }))
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "phase": "active",
            "stage": "downloading",
            "version": "2.4.0",
            "downloaded": 10,
            "total": 100,
        })
    );
}

#[test]
fn serializes_failure_with_retryable_flag() {
    let json = serde_json::to_value(UpdateState::Failed {
        version: "2.4.0".into(),
        message: "download failed".into(),
        retryable: true,
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "phase": "failed",
            "version": "2.4.0",
            "message": "download failed",
            "retryable": true,
        })
    );
}

#[test]
fn serializes_idle_with_only_a_phase() {
    let json = serde_json::to_value(UpdateState::Idle).unwrap();
    assert_eq!(json, serde_json::json!({ "phase": "idle" }));
}

#[cfg(any(windows, all(target_os = "macos", feature = "macos_installer")))]
#[test]
fn failures_keep_the_release_the_platform_picked() {
    let failure = |version: Option<&str>| UpdateFailure {
        message: String::new(),
        retryable: false,
        version: version.map(str::to_owned),
    };
    assert_eq!(
        failure(None).for_release(Some("2.4.1")).version.as_deref(),
        Some("2.4.1")
    );
    assert_eq!(
        failure(Some("2.4.1"))
            .for_release(Some("2.4.0"))
            .version
            .as_deref(),
        Some("2.4.1")
    );
    assert_eq!(failure(None).for_release(None).version, None);
}
