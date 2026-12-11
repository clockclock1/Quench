//! Dependency planning for a tiny task graph.

pub mod graph;
pub mod planner;

pub use graph::Task;
pub use planner::{PlanError, first_dep, plan, summary};

/// Maps an exit code to a short label.
pub fn severity(code: u8) -> &'static str {
    match code {
        0 => "ok",
        1 => "warn",
    }
}
