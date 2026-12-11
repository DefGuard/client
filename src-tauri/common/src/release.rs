use semver::Version;

/// The version ends up in a URL and a file name, so only a plain release version is accepted.
pub fn parse_release_version(value: &str) -> Result<Version, String> {
    let version = Version::parse(value).map_err(|_| format!("invalid version {value}"))?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err(format!("refusing pre-release version {value}"));
    }
    Ok(version)
}

/// Shared by the client and the Windows service so they agree on whether to update.
#[must_use]
pub fn is_update_available(latest: &str, current: &str) -> bool {
    let (Ok(latest), Ok(current)) = (parse_release_version(latest), Version::parse(current)) else {
        return false;
    };
    latest > current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_release_versions() {
        assert_eq!(
            parse_release_version("2.4.0").unwrap(),
            Version::new(2, 4, 0)
        );
    }

    #[test]
    fn rejects_versions_unsafe_for_urls_and_paths() {
        for value in [
            "2.4.0-rc1",
            "2.4.0+build",
            "2.4.0/../../x",
            "v2.4.0",
            "",
            "2.4",
        ] {
            assert!(parse_release_version(value).is_err(), "accepted {value:?}");
        }
    }

    #[test]
    fn update_available_only_for_newer_releases() {
        assert!(is_update_available("2.4.0", "2.3.0"));
        assert!(is_update_available("2.3.1", "2.3.0"));
        assert!(is_update_available("2.3.0", "2.3.0-rc1"));
        assert!(!is_update_available("2.3.0", "2.3.0"));
        assert!(!is_update_available("2.2.9", "2.3.0"));
        assert!(!is_update_available("2.4.0-rc1", "2.3.0"));
        assert!(!is_update_available("garbage", "2.3.0"));
        assert!(!is_update_available("2.4.0", "garbage"));
    }
}
