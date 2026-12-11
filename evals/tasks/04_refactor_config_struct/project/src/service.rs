//! Human readable configuration summary.

use crate::config::Config;

/// Renders a one-line description of `config`.
pub fn describe(config: &Config) -> String {
    format!("timeout={}s retries={}", config.timeout_sec, config.retries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_timeout_in_seconds() {
        let config = Config {
            timeout_sec: 15,
            retries: 2,
        };
        assert_eq!(describe(&config), "timeout=15s retries=2");
    }
}
