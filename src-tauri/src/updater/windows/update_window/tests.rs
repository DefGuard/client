use super::*;

fn outcome(version: &str, succeeded: bool, finished: bool) -> UpdateOutcome {
    UpdateOutcome {
        version: version.into(),
        succeeded,
        message: String::new(),
        finished,
    }
}

#[test]
fn keeps_waiting_without_an_outcome() {
    assert_eq!(verdict(None, "2.4.0"), None);
}

#[test]
fn fails_on_any_failed_outcome() {
    for failed in [
        outcome("2.4.0", false, false),
        outcome("2.4.0", false, true),
        outcome("", false, false),
        outcome("2.3.0", false, true),
    ] {
        assert_eq!(verdict(Some(&failed), "2.4.0"), Some(Verdict::Failed));
    }
}

#[test]
fn succeeds_once_the_client_is_relaunched() {
    assert_eq!(verdict(Some(&outcome("2.4.0", true, false)), "2.4.0"), None);
    assert_eq!(
        verdict(Some(&outcome("2.4.0", true, true)), "2.4.0"),
        Some(Verdict::Succeeded)
    );
    assert_eq!(verdict(Some(&outcome("2.3.0", true, true)), "2.4.0"), None);
}

#[test]
fn shows_only_when_the_client_asks() {
    assert!(show_requested(&b"show\n"[..]));
    for abandoned in [&b""[..], b"\n", b"sho"] {
        assert!(!show_requested(abandoned));
    }
}
