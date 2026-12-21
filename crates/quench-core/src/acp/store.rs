//! Per-session JSON sidecar persistence for Billion-Context (`acp-kernel`) state.
//!
//! Stores `<data_root>/acp/<session_id>.acp.json` using atomic temp-file writes so active
//! compression blocks, message ref ledgers, frozen `<acp>` token snapshots, archived folded
//! messages, and CCR offloaded payloads survive app restarts cleanly.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::session::SessionId;

use super::ccr::MessageContentStore;
use super::types::CompressionState;

/// Subdirectory under `<data_root>` holding per-session ACP state files.
pub const ACP_SUBDIR: &str = "acp";

/// Persisted per-session envelope combining [`CompressionState`] and [`MessageContentStore`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpSessionEnvelope {
    /// Envelope schema version (`1`).
    #[serde(default = "default_version")]
    pub version: u32,
    /// Active compression blocks, monotonic ref map, nudge baselines, and archived originals.
    #[serde(default)]
    pub state: CompressionState,
    /// Content-addressed CCR offload store.
    #[serde(default)]
    pub content_store: MessageContentStore,
}

fn default_version() -> u32 {
    1
}

/// Filesystem sidecar store for per-session ACP compression state.
#[derive(Debug, Clone)]
pub struct AcpStore {
    dir: PathBuf,
}

impl AcpStore {
    /// Opens (creating if needed) the `acp` sidecar directory under `data_root`.
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self, CoreError> {
        let dir = data_root.as_ref().join(ACP_SUBDIR);
        fs::create_dir_all(&dir)
            .map_err(|e| CoreError::Session(format!("could not create ACP directory: {e}")))?;
        Ok(Self { dir })
    }

    /// Path of the JSON file storing `session_id`'s ACP state.
    pub fn session_path(&self, session_id: &SessionId) -> PathBuf {
        self.dir.join(format!("{}.acp.json", session_id.as_str()))
    }

    /// Loads `session_id`'s persisted ACP envelope, returning an empty default if none exists yet.
    pub fn load(&self, session_id: &SessionId) -> Result<AcpSessionEnvelope, CoreError> {
        let path = self.session_path(session_id);
        if !path.exists() {
            return Ok(AcpSessionEnvelope::default());
        }
        let raw = fs::read_to_string(&path)
            .map_err(|e| CoreError::Session(format!("could not read ACP state: {e}")))?;
        match serde_json::from_str::<AcpSessionEnvelope>(&raw) {
            Ok(env) => Ok(env),
            Err(error) => {
                tracing::warn!(
                    session_id = %session_id,
                    %error,
                    "corrupted ACP sidecar state; starting fresh"
                );
                Ok(AcpSessionEnvelope::default())
            }
        }
    }

    /// Atomically persists `envelope` for `session_id`.
    pub fn save(
        &self,
        session_id: &SessionId,
        envelope: &AcpSessionEnvelope,
    ) -> Result<(), CoreError> {
        fs::create_dir_all(&self.dir)
            .map_err(|e| CoreError::Session(format!("could not create ACP directory: {e}")))?;
        let path = self.session_path(session_id);
        let tmp = self
            .dir
            .join(format!(".{}.acp.json.tmp", session_id.as_str()));
        let bytes = serde_json::to_vec_pretty(envelope)
            .map_err(|e| CoreError::Session(format!("could not serialize ACP state: {e}")))?;
        fs::write(&tmp, bytes)
            .map_err(|e| CoreError::Session(format!("could not write ACP temp file: {e}")))?;
        if let Err(rename_err) = fs::rename(&tmp, &path) {
            // Windows rename can fail if destination exists and is transiently busy; replace cleanly.
            let _ = fs::remove_file(&path);
            fs::rename(&tmp, &path).map_err(|_| {
                CoreError::Session(format!("could not rename ACP state file: {rename_err}"))
            })?;
        }
        Ok(())
    }

    /// Removes `session_id`'s ACP sidecar (used when rewinding or deleting a session).
    pub fn delete(&self, session_id: &SessionId) -> Result<(), CoreError> {
        let path = self.session_path(session_id);
        if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| CoreError::Session(format!("could not delete ACP state: {e}")))?;
        }
        Ok(())
    }
}
