//! Configuration types.

/// Service configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Request timeout in seconds.
    pub timeout_sec: u64,
    /// Number of retries per request.
    pub retries: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            timeout_sec: 30,
            retries: 3,
        }
    }
}

/// Configuration failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    /// A line is not `key = value`.
    InvalidLine(String),
    /// A value failed to parse.
    InvalidValue(String),
    /// An unknown key was provided.
    UnknownKey(String),
    /// The timeout is outside the supported range.
    InvalidTimeout(u64),
    /// Too many retries were requested.
    TooManyRetries(u32),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::InvalidLine(line) => write!(f, "invalid configuration line `{line}`"),
            ConfigError::InvalidValue(value) => write!(f, "invalid value `{value}`"),
            ConfigError::UnknownKey(key) => write!(f, "unknown configuration key `{key}`"),
            ConfigError::InvalidTimeout(timeout) => write!(f, "invalid timeout {timeout}"),
            ConfigError::TooManyRetries(retries) => write!(f, "too many retries: {retries}"),
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_stable() {
        let config = Config::default();
        assert_eq!(config.timeout_sec, 30);
        assert_eq!(config.retries, 3);
    }

    #[test]
    fn errors_render() {
        assert!(ConfigError::UnknownKey("nope".into())
            .to_string()
            .contains("nope"));
    }
}
