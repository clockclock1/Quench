//! Quench desktop shell (Milestone 2): a GPUI + gpui-component window over the agent kernel.
//!
//! Architectural contract (see `AGENTS.md`):
//! - this crate is the only one allowed to depend on `gpui-kit`;
//! - it talks to the kernel exclusively through [`quench_core::AgentHandle`] channels exposed by
//!   [`bridge::TokioAgentBridge`] — no LLM calls, no file IO, no shell commands here;
//! - the kernel runs on its own OS thread so the GPUI render thread is never blocked.

pub mod app;
pub mod bridge;

pub use app::QuenchApp;
pub use bridge::{RUNTIME_THREAD_NAME, TokioAgentBridge};
