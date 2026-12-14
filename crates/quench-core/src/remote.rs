//! Remote SSH host definitions and connectivity probes.
//!
//! Uses the system `ssh` binary in non-interactive `BatchMode=yes` with `kill_on_drop(true)`
//! and a strict timeout so probing unreachable hosts never hangs the background worker.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

/// One configured SSH remote development host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHost {
    /// Stable slug identifier.
    pub id: String,
    /// Display name shown in Settings -> Automation & Remote.
    pub name: String,
    /// Hostname or IP address.
    pub host: String,
    /// SSH port (default 22).
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    /// SSH username.
    #[serde(default)]
    pub user: String,
    /// Default remote workspace directory.
    #[serde(default)]
    pub remote_path: String,
}

fn default_ssh_port() -> u16 {
    22
}

impl RemoteHost {
    /// Formats `user@host` (or `host` when `user` is blank).
    pub fn destination(&self) -> String {
        let user = self.user.trim();
        let host = self.host.trim();
        if user.is_empty() {
            host.to_string()
        } else {
            format!("{user}@{host}")
        }
    }
}

/// Result of probing one [`RemoteHost`] over SSH.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteProbeResult {
    /// Host identifier that was tested.
    pub host_id: String,
    /// `true` when SSH connected and echoed the probe sentinel.
    pub ok: bool,
    /// Short status or error message.
    pub message: String,
}

/// Tests non-interactive SSH connectivity to `host` with a 6-second hard timeout.
pub async fn probe_remote_host(host: &RemoteHost) -> RemoteProbeResult {
    let dest = host.destination();
    if dest.is_empty() {
        return RemoteProbeResult {
            host_id: host.id.clone(),
            ok: false,
            message: "host address is empty".to_string(),
        };
    }
    let mut cmd = Command::new("ssh");
    cmd.kill_on_drop(true)
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ConnectTimeout=5")
        .arg("-p")
        .arg(host.port.max(1).to_string())
        .arg(&dest)
        .arg("echo quench-ssh-ok && pwd");

    let run = tokio::time::timeout(Duration::from_secs(7), cmd.output()).await;
    match run {
        Ok(Ok(output)) => {
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            if output.status.success() && stdout.contains("quench-ssh-ok") {
                RemoteProbeResult {
                    host_id: host.id.clone(),
                    ok: true,
                    message: format!("Connected ({dest})"),
                }
            } else {
                let err = if !stderr.is_empty() { stderr } else { stdout };
                RemoteProbeResult {
                    host_id: host.id.clone(),
                    ok: false,
                    message: if err.is_empty() {
                        format!("SSH exited with status {:?}", output.status.code())
                    } else {
                        err.lines().next().unwrap_or("SSH failed").to_string()
                    },
                }
            }
        }
        Ok(Err(err)) => RemoteProbeResult {
            host_id: host.id.clone(),
            ok: false,
            message: format!("failed to launch ssh: {err}"),
        },
        Err(_) => RemoteProbeResult {
            host_id: host.id.clone(),
            ok: false,
            message: "SSH probe timed out after 7s".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_host_destination_formats_with_and_without_user() {
        let with_user = RemoteHost {
            id: "prod".into(),
            name: "Prod".into(),
            host: "10.0.0.8".into(),
            port: 2222,
            user: "ubuntu".into(),
            remote_path: "/srv/app".into(),
        };
        assert_eq!(with_user.destination(), "ubuntu@10.0.0.8");

        let bare = RemoteHost {
            user: String::new(),
            ..with_user
        };
        assert_eq!(bare.destination(), "10.0.0.8");
    }
}
