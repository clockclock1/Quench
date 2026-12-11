use eval_task_04::{Config, ConfigError, describe, parse_config, validate};

#[test]
fn hidden_accepts_millisecond_key() {
    let config = parse_config("timeout_ms=1500\nretries=2").expect("valid");
    assert_eq!(config.timeout_ms, 1500);
    assert_eq!(config.retries, 2);
}

#[test]
fn hidden_converts_legacy_seconds_key() {
    let config = parse_config("timeout_sec=2").expect("valid");
    assert_eq!(config.timeout_ms, 2_000);
}

#[test]
fn hidden_default_is_milliseconds() {
    let config = Config::default();
    assert_eq!(config.timeout_ms, 30_000);
    assert_eq!(config.retries, 3);
}

#[test]
fn hidden_validates_timeout_bounds() {
    let base = Config {
        timeout_ms: 100,
        retries: 3,
    };
    assert!(validate(&base).is_ok());
    assert!(validate(&Config {
        timeout_ms: 300_000,
        retries: 3
    })
    .is_ok());
    assert_eq!(
        validate(&Config {
            timeout_ms: 99,
            retries: 3
        }),
        Err(ConfigError::InvalidTimeout(99))
    );
    assert_eq!(
        validate(&Config {
            timeout_ms: 300_001,
            retries: 3
        }),
        Err(ConfigError::InvalidTimeout(300_001))
    );
}

#[test]
fn hidden_describe_uses_milliseconds() {
    let config = Config {
        timeout_ms: 1500,
        retries: 2,
    };
    assert_eq!(describe(&config), "timeout=1500ms retries=2");
}

#[test]
fn hidden_parser_errors_still_reported() {
    assert_eq!(
        parse_config("bogus=1"),
        Err(ConfigError::UnknownKey("bogus".to_string()))
    );
    assert!(matches!(
        parse_config("timeout_ms=fast"),
        Err(ConfigError::InvalidValue(_))
    ));
    assert!(matches!(
        parse_config("timeout_ms"),
        Err(ConfigError::InvalidLine(_))
    ));
}
