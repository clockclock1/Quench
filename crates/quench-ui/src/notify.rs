//! Non-blocking native OS desktop & system-tray notifications.
//!
//! Always invoked from the background Tokio thread (`bridge.rs`), never on the GPUI render thread.

use std::process::Stdio;
use tokio::process::Command;

/// Sends a native OS desktop notification (Windows tray balloon / macOS notification / Linux notify-send).
///
/// Fails softly with a debug log if the OS notification daemon is unavailable.
pub async fn send_desktop_notification(title: &str, body: &str) {
    let title = sanitize_single_line(title, 80);
    let body = sanitize_single_line(body, 220);

    #[cfg(windows)]
    {
        let title_ps = title.replace('\'', "''");
        let body_ps = body.replace('\'', "''");
        let script = format!(
            "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); \
             Add-Type -AssemblyName System.Windows.Forms; \
             $n = New-Object System.Windows.Forms.NotifyIcon; \
             $n.Icon = [System.Drawing.SystemIcons]::Information; \
             $n.BalloonTipTitle = '{title_ps}'; \
             $n.BalloonTipText = '{body_ps}'; \
             $n.Visible = $true; \
             $n.ShowBalloonTip(4000); \
             Start-Sleep -Milliseconds 4200; \
             $n.Dispose();"
        );
        let mut cmd = Command::new("powershell.exe");
        cmd.creation_flags(0x0800_0000);
        cmd.kill_on_drop(true)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Err(err) = cmd.status().await {
            tracing::debug!(error = %err, "desktop notification failed");
        }
    }

    #[cfg(target_os = "macos")]
    {
        let escaped_title = title.replace('"', "\\\"");
        let escaped_body = body.replace('"', "\\\"");
        let script =
            format!("display notification \"{escaped_body}\" with title \"{escaped_title}\"");
        let mut cmd = Command::new("osascript");
        cmd.kill_on_drop(true)
            .args(["-e", &script])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = cmd.status().await;
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut cmd = Command::new("notify-send");
        cmd.kill_on_drop(true)
            .args([&title, &body])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = cmd.status().await;
    }
}

fn sanitize_single_line(text: &str, max_chars: usize) -> String {
    text.replace(['\r', '\n', '\0'], " ")
        .trim()
        .chars()
        .take(max_chars)
        .collect()
}
