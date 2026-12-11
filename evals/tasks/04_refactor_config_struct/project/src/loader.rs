//! Key/value configuration parsing.

use crate::config::{Config, ConfigError};

/// Parses `key = value` lines, ignoring blank lines and `#` comments.
pub fn parse_config(input: &str) -> Result<Config, ConfigError> {
    let mut config = Config::default();
    for raw in input.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| ConfigError::InvalidLine(line.to_string()))?;
        let key = key.trim();
        let value = value.trim();
        let invalid = || ConfigError::InvalidValue(format!("{key}={value}"));
        match key {
            "timeout_sec" => {
                config.timeout_sec = value.parse().map_err(|_| invalid())?;
            }
            "retries" => {
                config.retries = value.parse().map_err(|_| invalid())?;
            }
            other => return Err(ConfigError::UnknownKey(other.to_string())),
        }
    }
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_timeout_and_retries() {
        let config = parse_config("timeout_sec=2\nretries=5").expect("valid");
        assert_eq!(config.timeout_sec, 2);
        assert_eq!(config.retries, 5);
    }

    #[test]
    fn ignores_comments_and_blank_lines() {
        let config = parse_config("# comment\n\nretries = 1\n").expect("valid");
        assert_eq!(config.retries, 1);
    }

    #[test]
    fn rejects_unknown_keys() {
        assert_eq!(
            parse_config("nope=1"),
            Err(ConfigError::UnknownKey("nope".to_string()))
        );
    }

    #[test]
    fn rejects_invalid_values() {
        assert!(matches!(
            parse_config("retries=abc"),
            Err(ConfigError::InvalidValue(_))
        ));
    }
}
