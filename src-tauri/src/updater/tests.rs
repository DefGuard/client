use super::*;

#[test]
fn only_active_stages_count_as_running() {
    assert!(!UpdateState::Idle.is_running());
    assert!(!UpdateState::Failed {
        message: String::new(),
        retryable: true,
    }
    .is_running());
    assert!(UpdateState::Checking.is_running());
    assert!(UpdateState::Installing {
        version: "2.4.0".into()
    }
    .is_running());
}

#[test]
fn launched_after_update_is_taken_once() {
    let updater = Updater::new(true);
    assert!(updater.take_launched_after_update());
    assert!(!updater.take_launched_after_update());
}

#[test]
fn serializes_states_with_a_stage_tag() {
    let json = serde_json::to_value(UpdateState::Downloading {
        version: "2.4.0".into(),
        downloaded: 10,
        total: Some(100),
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({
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
        message: "download failed".into(),
        retryable: true,
    })
    .unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "stage": "failed",
            "message": "download failed",
            "retryable": true,
        })
    );
}
