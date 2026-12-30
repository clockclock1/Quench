//! Per-session JSON sidecar persistence for Billion-Context (`acp-kernel`) state.
//!
//! Stores `<data_root>/acp/<session_id>.acp.json` using atomic temp-file writes so active
//! compression blocks, message ref ledgers, frozen `<acp>` token snapshots, archived folded
//! messages, and CCR offloaded payloads survive app restarts cleanly.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::session::SessionId;

use super::ccr::MessageContentStore;
use super::types::CompressionState;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Subdirectory under `<data_root>` holding per-session ACP state files.
pub const ACP_SUBDIR: &str = "acp";

/// Persisted per-session envelope combining [`CompressionState`] and [`MessageContentStore`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

impl Default for AcpSessionEnvelope {
    fn default() -> Self {
        Self {
            version: default_version(),
            state: CompressionState::default(),
            content_store: MessageContentStore::default(),
        }
    }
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

    fn backup_path(&self, session_id: &SessionId) -> PathBuf {
        self.dir
            .join(format!("{}.acp.json.bak", session_id.as_str()))
    }

    fn corrupt_path(&self, session_id: &SessionId) -> PathBuf {
        self.dir
            .join(format!("{}.acp.json.corrupt", session_id.as_str()))
    }

    fn read_valid_envelope(path: &Path) -> Result<AcpSessionEnvelope, String> {
        let raw = fs::read_to_string(path).map_err(|e| format!("read error: {e}"))?;
        serde_json::from_str::<AcpSessionEnvelope>(&raw).map_err(|e| format!("parse error: {e}"))
    }

    /// Loads `session_id`'s persisted ACP envelope.
    ///
    /// If the primary file is missing or corrupt, attempts recovery from the `.bak` snapshot
    /// and preserves any corrupt primary as `.corrupt` rather than silently overwriting it
    /// with an empty envelope.
    pub fn load(&self, session_id: &SessionId) -> Result<AcpSessionEnvelope, CoreError> {
        let path = self.session_path(session_id);
        let bak = self.backup_path(session_id);

        if path.exists() {
            match Self::read_valid_envelope(&path) {
                Ok(env) => return Ok(env),
                Err(error) => {
                    tracing::warn!(
                        session_id = %session_id,
                        %error,
                        "corrupted ACP sidecar state; attempting backup recovery"
                    );
                    let corrupt = self.corrupt_path(session_id);
                    let _ = fs::rename(&path, &corrupt);
                }
            }
        }

        if bak.exists() {
            match Self::read_valid_envelope(&bak) {
                Ok(env) => {
                    tracing::info!(
                        session_id = %session_id,
                        blocks = env.state.blocks.len(),
                        "recovered ACP sidecar state from backup"
                    );
                    return Ok(env);
                }
                Err(error) => {
                    tracing::warn!(
                        session_id = %session_id,
                        %error,
                        "ACP backup sidecar also unreadable; starting fresh"
                    );
                }
            }
        }

        Ok(AcpSessionEnvelope::default())
    }

    /// Atomically persists `envelope` for `session_id`, maintaining a `.bak` copy of the
    /// previous valid state so a crash or transient Windows rename failure never wipes
    /// active compression blocks back to empty.
    pub fn save(
        &self,
        session_id: &SessionId,
        envelope: &AcpSessionEnvelope,
    ) -> Result<(), CoreError> {
        fs::create_dir_all(&self.dir)
            .map_err(|e| CoreError::Session(format!("could not create ACP directory: {e}")))?;
        let path = self.session_path(session_id);
        let bak = self.backup_path(session_id);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = self.dir.join(format!(
            ".{}.{}.{seq}.acp.json.tmp",
            session_id.as_str(),
            std::process::id()
        ));
        let bytes = serde_json::to_vec_pretty(envelope)
            .map_err(|e| CoreError::Session(format!("could not serialize ACP state: {e}")))?;

        let mut file = File::create(&tmp)
            .map_err(|e| CoreError::Session(format!("could not create ACP temp file: {e}")))?;
        file.write_all(&bytes)
            .map_err(|e| CoreError::Session(format!("could not write ACP temp file: {e}")))?;
        file.sync_all()
            .map_err(|e| CoreError::Session(format!("could not flush ACP temp file: {e}")))?;
        drop(file);

        // Preserve the existing primary file into `.bak` only when it parses cleanly, so a
        // valid backup is never clobbered by a damaged file.
        if path.exists()
            && let Ok(existing) = Self::read_valid_envelope(&path)
        {
            if !existing.state.blocks.is_empty() && envelope.state.blocks.is_empty() {
                tracing::warn!(
                    session_id = %session_id,
                    previous_blocks = existing.state.blocks.len(),
                    "ACP save would replace non-empty compression blocks with empty state; preserving .bak"
                );
            }
            let bak_tmp = self.dir.join(format!(
                ".{}.{}.{seq}.acp.bak.tmp",
                session_id.as_str(),
                std::process::id()
            ));
            if fs::copy(&path, &bak_tmp).is_ok() && fs::rename(&bak_tmp, &bak).is_err() {
                let _ = fs::remove_file(&bak);
                let _ = fs::rename(&bak_tmp, &bak);
            }
            let _ = fs::remove_file(&bak_tmp);
        }

        if let Err(rename_err) = fs::rename(&tmp, &path) {
            // Windows rename can fail when destination exists; `.bak` is already safely written.
            let _ = fs::remove_file(&path);
            fs::rename(&tmp, &path).map_err(|_| {
                let _ = fs::remove_file(&tmp);
                CoreError::Session(format!("could not rename ACP state file: {rename_err}"))
            })?;
        }
        Ok(())
    }

    /// Removes `session_id`'s ACP sidecar and backup (used when rewinding, hard-compacting,
    /// or deleting a session).
    pub fn delete(&self, session_id: &SessionId) -> Result<(), CoreError> {
        let path = self.session_path(session_id);
        if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| CoreError::Session(format!("could not delete ACP state: {e}")))?;
        }
        let bak = self.backup_path(session_id);
        if bak.exists() {
            let _ = fs::remove_file(&bak);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_recovers_from_backup_when_primary_is_corrupt_or_missing() {
        let dir = tempfile::tempdir().unwrap();
        let store = AcpStore::open(dir.path()).unwrap();
        let sid = SessionId::generate();

        let mut env = AcpSessionEnvelope::default();
        env.state.next_block_id = 5;
        env.state.next_ref_index = 42;
        env.state.stats.compression_count = 3;
        env.state.stats.tokens_compressed = 50_000;
        store.save(&sid, &env).unwrap();

        // Second save creates `.bak` holding the valid previous state.
        let mut env2 = env.clone();
        env2.state.next_ref_index = 55;
        store.save(&sid, &env2).unwrap();
        assert!(store.backup_path(&sid).exists());

        // Corrupt primary; load must recover backup and preserve `.corrupt`.
        fs::write(store.session_path(&sid), b"{truncated").unwrap();
        let recovered = store.load(&sid).unwrap();
        assert!(recovered.version == 1);
        assert_eq!(recovered.state.next_block_id, 5);
        assert_eq!(recovered.state.stats.compression_count, 3);
        assert_eq!(recovered.state.stats.tokens_compressed, 50_000);
        assert!(store.corrupt_path(&sid).exists());

        // Delete removes both primary and backup.
        store.save(&sid, &env2).unwrap();
        store.delete(&sid).unwrap();
        assert!(!store.session_path(&sid).exists());
        assert!(!store.backup_path(&sid).exists());
    }
}
