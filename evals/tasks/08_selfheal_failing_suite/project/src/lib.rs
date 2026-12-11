//! Priority aware job scheduling for a tiny dependency graph.

pub mod scheduler;

pub use scheduler::{Job, ScheduleError, schedule};
