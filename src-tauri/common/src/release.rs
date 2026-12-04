use semver::Version;

#[derive(Debug, PartialEq, Eq)]
pub enum ReleaseVersionError {
    Invalid(String),
    PreRelease(String),
}

impl std::fmt::Display for ReleaseVersionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(value) => write!(f, "invalid version {value}"),
            Self::PreRelease(value) => write!(f, "refusing pre-release version {value}"),
        }
    }
}

impl std::error::Error for ReleaseVersionError {}

/// The version ends up in a URL and a file name, so only a plain release version is accepted.
pub fn parse_release_version(value: &str) -> Result<Version, ReleaseVersionError> {
    let version =
        Version::parse(value).map_err(|_| ReleaseVersionError::Invalid(value.to_owned()))?;
    if !version.pre.is_empty() || !version.build.is_empty() {
        return Err(ReleaseVersionError::PreRelease(value.to_owned()));
    }
    Ok(version)
}

/// Whether `latest` is a release that can replace `current`.
///
/// Shared by the client and the Windows service so they never disagree about an update.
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
