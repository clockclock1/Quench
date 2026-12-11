//! Minimal SemVer 2.0.0 parser and precedence ordering.

use std::cmp::Ordering;

/// Parse failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SemverError {
    /// The input is not a valid version string.
    Invalid(String),
}

impl std::fmt::Display for SemverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SemverError::Invalid(message) => write!(f, "invalid semver: {message}"),
        }
    }
}

impl std::error::Error for SemverError {}

/// A parsed semantic version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// Major version.
    pub major: u64,
    /// Minor version.
    pub minor: u64,
    /// Patch version.
    pub patch: u64,
    /// Optional pre-release identifier list (`1.0.0-alpha.1`).
    pub pre: Option<String>,
    /// Optional build metadata (`1.0.0+build.7`).
    pub build: Option<String>,
}

impl Version {
    /// Parses `major.minor.patch[-pre][+build]`.
    pub fn parse(input: &str) -> Result<Self, SemverError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(SemverError::Invalid("empty version".to_string()));
        }
        let (rest, build) = match trimmed.split_once('+') {
            Some((rest, build)) => {
                if build.is_empty() || build.contains('+') {
                    return Err(SemverError::Invalid(format!(
                        "invalid build metadata in `{input}`"
                    )));
                }
                (rest, Some(build.to_string()))
            }
            None => (trimmed, None),
        };
        let (core, pre) = match rest.split_once('-') {
            Some((core, pre)) => {
                if pre.is_empty() {
                    return Err(SemverError::Invalid(format!(
                        "empty pre-release in `{input}`"
                    )));
                }
                (core, Some(pre.to_string()))
            }
            None => (rest, None),
        };
        let mut parts = core.split('.');
        let major = parse_numeric(parts.next())?;
        let minor = parse_numeric(parts.next())?;
        let patch = parse_numeric(parts.next())?;
        if parts.next().is_some() {
            return Err(SemverError::Invalid(format!(
                "too many numeric components in `{input}`"
            )));
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
            build,
        })
    }
}

fn parse_numeric(part: Option<&str>) -> Result<u64, SemverError> {
    let text = part.ok_or_else(|| SemverError::Invalid("missing numeric component".to_string()))?;
    text.parse::<u64>()
        .map_err(|_| SemverError::Invalid(format!("invalid numeric component `{text}`")))
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then(self.minor.cmp(&other.minor))
            .then(self.patch.cmp(&other.patch))
            .then_with(|| self.pre.cmp(&other.pre))
            .then_with(|| self.build.cmp(&other.build))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release() {
        let version = Version::parse("1.2.3").expect("valid");
        assert_eq!((version.major, version.minor, version.patch), (1, 2, 3));
        assert!(version.pre.is_none());
        assert!(version.build.is_none());
    }

    #[test]
    fn parses_full_version() {
        let version = Version::parse("10.20.30-alpha.1+build.7").expect("valid");
        assert_eq!(version.pre.as_deref(), Some("alpha.1"));
        assert_eq!(version.build.as_deref(), Some("build.7"));
        assert_eq!(version.major, 10);
    }

    #[test]
    fn rejects_leading_zeros() {
        assert!(Version::parse("1.02.3").is_err());
        assert!(Version::parse("01.2.3").is_err());
        assert!(Version::parse("1.2.03").is_err());
        assert!(Version::parse("0.2.3").is_ok());
    }

    #[test]
    fn rejects_malformed_versions() {
        for bad in ["", "1.2", "1.2.3.4", "a.b.c", "1.2.x", "1.2.3-", "1.2.3+"] {
            assert!(Version::parse(bad).is_err(), "`{bad}` should be rejected");
        }
    }

    #[test]
    fn release_outranks_prerelease() {
        let release = Version::parse("1.0.0").expect("valid");
        let alpha = Version::parse("1.0.0-alpha").expect("valid");
        assert_eq!(release.cmp(&alpha), Ordering::Greater);
        assert_eq!(alpha.cmp(&release), Ordering::Less);
    }

    #[test]
    fn numeric_prerelease_identifiers_compare_numerically() {
        let two = Version::parse("1.0.0-alpha.2").expect("valid");
        let ten = Version::parse("1.0.0-alpha.10").expect("valid");
        assert_eq!(two.cmp(&ten), Ordering::Less);
    }

    #[test]
    fn build_metadata_is_ignored() {
        let left = Version::parse("1.0.0+build.1").expect("valid");
        let right = Version::parse("1.0.0+build.2").expect("valid");
        assert_eq!(left, right);
        assert_eq!(left.cmp(&right), Ordering::Equal);
    }

    #[test]
    fn compares_core_components() {
        let older = Version::parse("1.2.3").expect("valid");
        let newer = Version::parse("1.3.0").expect("valid");
        assert_eq!(older.cmp(&newer), Ordering::Less);
    }
}
