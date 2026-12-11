//! Configuration layer for a tiny service.

pub mod config;
pub mod loader;
pub mod service;
pub mod validator;

pub use config::{Config, ConfigError};
pub use loader::parse_config;
pub use service::describe;
pub use validator::validate;
