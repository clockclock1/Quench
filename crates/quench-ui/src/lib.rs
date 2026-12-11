//! Quench desktop shell (Milestone 2): the four-region workbench over the agent kernel.
//!
//! Architectural contract (see `AGENTS.md`):
//! - this crate is the only one allowed to depend on `gpui-kit`;
//! - it talks to the kernel exclusively through [`quench_core::AgentHandle`] channels exposed by
//!   [`bridge::TokioAgentBridge`] — no LLM calls, no file IO, no shell commands here;
//! - the kernel runs on its own OS thread so the GPUI render thread is never blocked;
//! - every piece of view logic that can be unit-tested lives in [`state`], which is GPUI-free.

pub mod app;
pub mod bridge;
pub mod state;
pub mod views;

pub use app::{
    CancelTurn, QuenchApp, WINDOW_HEIGHT, WINDOW_TITLE, WINDOW_WIDTH, init, window_options,
};
pub use bridge::{RUNTIME_THREAD_NAME, TokioAgentBridge};
pub use state::{AppState, ReduceEffect, TimelineItem, ToolCardStatus};
