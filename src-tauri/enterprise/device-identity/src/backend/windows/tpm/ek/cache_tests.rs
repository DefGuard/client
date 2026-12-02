use super::*;

#[test]
fn test_ignores_unparseable_cached_certificates() {
    let certificates = vec![vec![1, 2, 3]];
    for profile in [Profile::EccP256, Profile::Rsa2048] {
        assert!(find_profile_certificates(&certificates, profile).is_empty());
    }
}
