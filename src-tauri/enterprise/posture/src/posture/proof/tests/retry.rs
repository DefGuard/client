use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

#[tokio::test]
async fn test_posture_retries_a_rejected_proof_once_with_a_new_challenge() {
    let rejection = || {
        ResponseTemplate::new(403)
            .set_body_json(json!({"error": "invalid posture possession proof"}))
    };
    let approval =
        ResponseTemplate::new(200).set_body_json(json!({"preshared_key": "session-key"}));
    for (last, approved) in [(approval, true), (rejection(), false)] {
        let server = MockServer::start().await;
        // Wiremock answers with the first mounted mock that has responses left, so these run in order.
        for response in [
            challenge_response(),
            rejection(),
            challenge_response(),
            last,
        ] {
            Mock::given(method("POST"))
                .and(path(POSTURE_ENDPOINT))
                .respond_with(response)
                .up_to_n_times(1)
                .expect(1)
                .mount(&server)
                .await;
        }
        let proofs = AtomicUsize::new(0);
        let result = authorize_with_proof(&server.uri(), original_request(), async |received| {
            proofs.fetch_add(1, Ordering::Relaxed);
            Ok(proof(received))
        })
        .await;
        if approved {
            assert_eq!(result.unwrap().as_deref(), Some("session-key"));
        } else {
            assert!(matches!(result, Err(Error::PostureCheckFailed(reason))
                if reason == "invalid posture possession proof"));
        }
        assert_eq!(proofs.into_inner(), 2);
        let requests = server.received_requests().await.unwrap();
        let retry: DevicePostureCheckRequest = requests[2].body_json().unwrap();
        assert_eq!(retry, original_request());
    }
}
