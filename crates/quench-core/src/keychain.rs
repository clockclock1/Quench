//! OS Keychain credential storage (native Windows Credential Manager FFI + Unix fallback),
//! startup crash recovery sentinel, and session Markdown export.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::session::{SessionMeta, SessionRecord};

const CRASH_SENTINEL_FILE: &str = ".running.lock";

/// Prefix applied to every secret stored inside the OS credential manager.
pub const KEYCHAIN_TARGET_PREFIX: &str = "Quench:";

/// Builds the canonical OS keychain target identifier for a secret key name.
pub fn keychain_target_name(secret_id: &str) -> String {
    format!("{KEYCHAIN_TARGET_PREFIX}{}", secret_id.trim())
}

#[cfg(windows)]
mod win_cred {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    const CRED_TYPE_GENERIC: u32 = 1;
    const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct CredentialW {
        flags: u32,
        kind: u32,
        target_name: *const u16,
        comment: *const u16,
        last_written: FileTime,
        credential_blob_size: u32,
        credential_blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut std::ffi::c_void,
        target_alias: *const u16,
        user_name: *const u16,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn CredWriteW(credential: *const CredentialW, flags: u32) -> i32;
        fn CredReadW(
            target_name: *const u16,
            kind: u32,
            flags: u32,
            credential: *mut *mut CredentialW,
        ) -> i32;
        fn CredDeleteW(target_name: *const u16, kind: u32, flags: u32) -> i32;
        fn CredFree(buffer: *mut std::ffi::c_void);
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn write(target: &str, secret: &str) -> Result<(), String> {
        let target_w = to_wide(target);
        let user_w = to_wide("quench");
        let mut blob = secret.as_bytes().to_vec();
        let cred = CredentialW {
            flags: 0,
            kind: CRED_TYPE_GENERIC,
            target_name: target_w.as_ptr(),
            comment: ptr::null(),
            last_written: FileTime { low: 0, high: 0 },
            credential_blob_size: blob.len() as u32,
            credential_blob: blob.as_mut_ptr(),
            persist: CRED_PERSIST_LOCAL_MACHINE,
            attribute_count: 0,
            attributes: ptr::null_mut(),
            target_alias: ptr::null(),
            user_name: user_w.as_ptr(),
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        if ok != 0 {
            Ok(())
        } else {
            Err(format!(
                "CredWriteW failed: {}",
                std::io::Error::last_os_error()
            ))
        }
    }

    pub fn read(target: &str) -> Result<Option<String>, String> {
        let target_w = to_wide(target);
        let mut out_ptr: *mut CredentialW = ptr::null_mut();
        let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut out_ptr) };
        if ok == 0 {
            return Ok(None);
        }
        let result = unsafe {
            let cred = &*out_ptr;
            let slice = std::slice::from_raw_parts(
                cred.credential_blob,
                cred.credential_blob_size as usize,
            );
            String::from_utf8(slice.to_vec()).map_err(|e| e.to_string())
        };
        unsafe { CredFree(out_ptr.cast()) };
        result.map(Some)
    }

    pub fn delete(target: &str) -> Result<(), String> {
        let target_w = to_wide(target);
        let _ = unsafe { CredDeleteW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0) };
        Ok(())
    }
}

/// Stores one API key or token in the native OS Keychain (Windows Credential Manager / macOS Keychain).
pub fn keychain_store_secret(secret_id: &str, value: &str) -> Result<(), CoreError> {
    let target = keychain_target_name(secret_id);
    #[cfg(windows)]
    {
        win_cred::write(&target, value).map_err(CoreError::Config)
    }
    #[cfg(target_os = "macos")]
    {
        let status = std::process::Command::new("security")
            .args([
                "add-generic-password",
                "-U",
                "-s",
                &target,
                "-a",
                "quench",
                "-w",
                value,
            ])
            .status()
            .map_err(|e| CoreError::Config(format!("macOS security CLI failed: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(CoreError::Config("macOS keychain write failed".into()))
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = (target, value);
        Err(CoreError::Config(
            "OS keychain unavailable on headless Linux; use Quench encrypted Vault instead".into(),
        ))
    }
}

/// Retrieves one secret from the native OS Keychain (`None` when absent).
pub fn keychain_load_secret(secret_id: &str) -> Result<Option<String>, CoreError> {
    let target = keychain_target_name(secret_id);
    #[cfg(windows)]
    {
        win_cred::read(&target).map_err(CoreError::Config)
    }
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("security")
            .args(["find-generic-password", "-s", &target, "-a", "quench", "-w"])
            .output()
            .map_err(|e| CoreError::Config(format!("macOS security CLI failed: {e}")))?;
        if out.status.success() {
            Ok(Some(
                String::from_utf8_lossy(&out.stdout).trim().to_string(),
            ))
        } else {
            Ok(None)
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = target;
        Ok(None)
    }
}

/// Removes one secret from the native OS Keychain.
pub fn keychain_delete_secret(secret_id: &str) -> Result<(), CoreError> {
    let target = keychain_target_name(secret_id);
    #[cfg(windows)]
    {
        win_cred::delete(&target).map_err(CoreError::Config)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("security")
            .args(["delete-generic-password", "-s", &target, "-a", "quench"])
            .status();
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = target;
        Ok(())
    }
}

/// Details of an unclean previous exit detected on startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrashReportInfo {
    /// PID of the previous process that did not exit cleanly.
    pub previous_pid: u32,
    /// Epoch milliseconds when that session started.
    pub started_at_ms: u64,
    /// App version of the crashed session.
    pub version: String,
}

/// Startup/shutdown lockfile sentinel that detects crashes and single-instance state.
#[derive(Debug)]
pub struct CrashSentinel {
    path: PathBuf,
    unclean_previous: Option<CrashReportInfo>,
}

impl CrashSentinel {
    /// Acquires the sentinel inside `data_root`, recording any previous unclean exit.
    pub fn acquire(data_root: &Path) -> Result<Self, CoreError> {
        std::fs::create_dir_all(data_root).map_err(|e| {
            CoreError::Config(format!(
                "failed to create data root `{}`: {e}",
                data_root.display()
            ))
        })?;
        let path = data_root.join(CRASH_SENTINEL_FILE);
        let unclean_previous = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<CrashReportInfo>(&raw).ok());

        let current = CrashReportInfo {
            previous_pid: std::process::id(),
            started_at_ms: crate::scheduler::now_epoch_ms(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        };
        let json = serde_json::to_string_pretty(&current)
            .map_err(|e| CoreError::Config(format!("serialize crash sentinel: {e}")))?;
        std::fs::write(&path, format!("{json}\n"))
            .map_err(|e| CoreError::Config(format!("write crash sentinel: {e}")))?;

        Ok(Self {
            path,
            unclean_previous,
        })
    }

    /// Returns details of the previous run if it exited uncleanly (crashed / killed).
    pub fn unclean_previous(&self) -> Option<&CrashReportInfo> {
        self.unclean_previous.as_ref()
    }

    /// Marks the current run as cleanly exited by deleting the sentinel file.
    pub fn mark_clean_shutdown(self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Exports one persisted session transcript as clean, shareable GitHub-Flavored Markdown.
pub fn export_session_markdown(meta: &SessionMeta, records: &[SessionRecord]) -> String {
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", meta.title));
    out.push_str(&format!(
        "- **Session ID**: `{}`\n- **Model**: `{}`\n- **Workspace**: `{}`\n- **Tokens**: {} prompt / {} completion\n\n---\n\n",
        meta.id.as_str(),
        meta.model,
        meta.workspace.display(),
        meta.prompt_tokens,
        meta.completion_tokens,
    ));

    for rec in records {
        match rec {
            SessionRecord::UserMessage { content, .. } => {
                out.push_str("## User\n\n");
                out.push_str(content.trim());
                out.push_str("\n\n");
            }
            SessionRecord::Supplement { content, .. } => {
                out.push_str("## User (supplement)\n\n");
                out.push_str(content.trim());
                out.push_str("\n\n");
            }
            SessionRecord::AssistantMessage {
                content,
                reasoning_content,
                ..
            } => {
                out.push_str("## Assistant\n\n");
                if let Some(thinking) = reasoning_content
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    out.push_str("<details><summary>Thinking</summary>\n\n");
                    out.push_str(thinking.trim());
                    out.push_str("\n\n</details>\n\n");
                }
                if !content.trim().is_empty() {
                    out.push_str(content.trim());
                    out.push_str("\n\n");
                }
            }
            SessionRecord::ToolCallFinished {
                tool_name,
                output,
                is_error,
                ..
            } => {
                let status = if *is_error { "error" } else { "ok" };
                let preview: String = output.chars().take(600).collect();
                out.push_str(&format!(
                    "<details><summary>Tool `{tool_name}` ({status})</summary>\n\n```text\n{preview}\n```\n\n</details>\n\n"
                ));
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionId;

    #[test]
    fn crash_sentinel_detects_unclean_exit_and_clears_on_clean_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let first = CrashSentinel::acquire(dir.path()).unwrap();
        assert!(first.unclean_previous().is_none());
        // Simulate crash: drop without calling `mark_clean_shutdown`.
        drop(first);

        let second = CrashSentinel::acquire(dir.path()).unwrap();
        assert!(second.unclean_previous().is_some());
        second.mark_clean_shutdown();

        let third = CrashSentinel::acquire(dir.path()).unwrap();
        assert!(third.unclean_previous().is_none());
        third.mark_clean_shutdown();
    }

    #[test]
    fn exports_session_records_to_readable_markdown() {
        let meta = SessionMeta::new(
            SessionId::new("exp1").unwrap(),
            "Refactor Auth",
            PathBuf::from("d:/code/app"),
            "deepseek-chat",
        );
        let records = vec![
            SessionRecord::UserMessage {
                timestamp_ms: 1,
                turn_id: 1,
                content: "Explain main.rs".into(),
                images: vec![],
            },
            SessionRecord::AssistantMessage {
                timestamp_ms: 2,
                turn_id: 1,
                content: "Here is the summary.".into(),
                reasoning_content: Some("Checking structure".into()),
                tool_calls: vec![],
            },
        ];
        let md = export_session_markdown(&meta, &records);
        assert!(md.contains("# Refactor Auth"));
        assert!(md.contains("Explain main.rs"));
        assert!(md.contains("<details><summary>Thinking</summary>"));
        assert!(md.contains("Here is the summary."));
    }
}
