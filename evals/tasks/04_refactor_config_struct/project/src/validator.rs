//! Configuration validation.

use crate::config::{Config, ConfigError};

/// Validates a configuration.
pub fn validate(config: &Config) -> Result<(), ConfigError> {
    if config.timeout_sec == 0 {
        return Err(ConfigError::InvalidTimeout(config.timeout_sec));
    }
    if config.retries > 10 {
        return Err(ConfigError::TooManyRetries(config.retries));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_defaults() {
        assert!(validate(&Config::default()).is_ok());
    }

    #[test]
    fn rejects_zero_timeout() {
        let config = Config {
            timeout_sec: 0,
            retries: 3,
        };
        assert_eq!(validate(&config), Err(ConfigError::InvalidTimeout(0)));
    }

    #[test]
    fn rejects_too_many_retries() {
        let config = Config {
            timeout_sec: 30,
            retries: 11,
        };
        assert_eq!(validate(&config), Err(ConfigError::TooManyRetries(11)));
    }
}
