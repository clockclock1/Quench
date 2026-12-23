//! The two-phase [`Tool`] contract shared by every built-in tool.

use std::path::PathBuf;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::error::ToolError;
use crate::sandbox::WorkspaceRoot;

/// Description of a tool as advertised to the model (OpenAI `tools` schema).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Unique tool name, e.g. `read_file`.
    pub name: String,
    /// Natural-language description of what the tool does.
    pub description: String,
    /// JSON Schema for the tool arguments.
    pub parameters_schema: Value,
}

/// Which OS stream a [`CommandOutputChunk`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// A coalesced chunk of live command output forwarded to the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandOutputChunk {
    /// Tool call this output belongs to.
    pub call_id: String,
    /// Origin stream.
    pub stream: OutputStream,
    /// Text payload (already lossily decoded).
    pub text: String,
}

/// A preview of a file mutation, shown to the user before anything is written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffPreview {
    /// Workspace-relative path with forward slashes.
    pub display_path: String,
    /// Unified diff text produced by `similar`.
    pub unified_diff: String,
    /// Number of inserted lines.
    pub additions: usize,
    /// Number of removed lines.
    pub deletions: usize,
    /// SHA-256 of the original file, `None` when the file does not exist yet.
    pub base_sha256: Option<String>,
}

/// A fully materialised write, held back until the user approves it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StagedWrite {
    /// Absolute, sandbox-validated target path.
    pub target_path: PathBuf,
    /// Exact bytes to write (newline style already normalised).
    pub new_content: String,
    /// SHA-256 of the original file, `None` for a new file.
    pub base_sha256: Option<String>,
    /// Whether missing parent directories must be created on write.
    pub create_parents: bool,
}

/// Result of the non-mutating `prepare` phase.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolPreparation {
    /// Nothing to approve; `execute` may run immediately.
    Ready,
    /// The tool performs an externally visible action (e.g. a shell command).
    NeedsExecutionApproval {
        /// One-line summary shown to the user.
        summary: String,
        /// Structured detail (arguments, cwd, timeout, ...).
        detail: Value,
    },
    /// The tool wants to mutate a file; the user reviews the diff first.
    NeedsDiffApproval {
        /// Rendered diff plus statistics.
        preview: DiffPreview,
        /// The write that will be performed on approval.
        staged: StagedWrite,
    },
}

/// Everything a tool needs at call time.
#[derive(Clone)]
pub struct ToolContext {
    /// Identifier of the model's tool call.
    pub call_id: String,
    /// Sandbox for every filesystem access.
    pub workspace: WorkspaceRoot,
    /// Cancellation token for the surrounding turn.
    pub cancel: CancellationToken,
    /// Optional sink for live command output.
    pub output_tx: Option<mpsc::UnboundedSender<CommandOutputChunk>>,
}

impl std::fmt::Debug for ToolContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolContext")
            .field("call_id", &self.call_id)
            .field("workspace", &self.workspace)
            .field("cancel", &self.cancel)
            .field("output_tx", &self.output_tx.as_ref().map(|_| "<sender>"))
            .finish()
    }
}

/// What the model receives back after a tool call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolOutput {
    /// Text handed to the model (may be truncated with an explicit note).
    pub content: String,
    /// Whether the content describes a failure.
    pub is_error: bool,
    /// Optional structured metadata for the UI.
    pub metadata: Option<Value>,
}

/// A two-phase tool: `prepare` must not mutate anything, `execute` performs the effect.
#[async_trait]
pub trait Tool: Send + Sync + std::any::Any {
    /// Static description of the tool.
    fn spec(&self) -> ToolSpec;

    /// Opt in only for independent, side-effect-free reads with no live output or
    /// cleanup. Preparation must be Ready (or reject); this never grants approval.
    /// Other tools, including external integrations, are ordered barriers by default.
    fn parallel_read(&self) -> bool {
        false
    }

    /// Whether the runtime should briefly poll an already-started execution on
    /// cancellation so it can release external resources (for example a process tree).
    /// Other tools are dropped immediately. This does not grant execution approval.
    fn needs_cancel_cleanup(&self) -> bool {
        false
    }

    /// Validate input and decide whether the user has to approve something.
    ///
    /// This phase must never write to disk.
    async fn prepare(&self, input: &Value, ctx: &ToolContext)
    -> Result<ToolPreparation, ToolError>;

    /// Perform the approved action. For `NeedsDiffApproval` the staged write must be
    /// re-validated against the disk before it is applied.
    async fn execute(
        &self,
        input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError>;
}
