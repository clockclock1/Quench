//! End-to-end evaluation harness for the Quench coding agent.
//!
//! The crate loads graded tasks from `evals/tasks`, runs each one against an
//! isolated temporary copy of its project with automatic approval of pending
//! tool calls, then verifies the result with a command plus declarative checks.

mod action_nudge;
pub mod cli;
mod controls;
pub mod report;
pub mod runner;
pub mod task;
pub mod verify;

pub use cli::{CliArgs, DEFAULT_TIMEOUT_SECS, help_text, parse_args};
pub use report::{EvalReport, format_rate, output_paths, utc_timestamp};
pub use runner::{
    DEFAULT_TASK_TIMEOUT, DEFAULT_VERIFY_TIMEOUT, RunOptions, TaskRunResult, ToolCallRecord,
    isolate_project, run_task, run_task_with, run_task_with_provider, verify_baseline,
};
pub use task::{Check, Task, TaskSet, TaskSpec, VerifySpec, default_tasks_dir, safe_relative_path};
pub use verify::{
    CheckOutcome, CommandOutcome, VerifyOutcome, copy_dir_all, crlf_check, inject_hidden_tests,
    run_checks, summarize_failure, verify_task,
};
