//! Real-time microphone recording, RIFF WAV encoding, RMS metering, and local/remote
//! speech-to-text (`VoiceRecorder`, `VoiceConfig`, `LocalVoiceModel`).
//!
//! On Windows, live microphone capture uses the built-in `winmm.dll` MCI waveaudio API
//! directly (zero external binaries or C build toolchains required). On Unix platforms
//! it uses `rec` / `arecord` subprocesses with `kill_on_drop(true)`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::error::CoreError;

pub mod managed;

/// Default OpenAI-compatible speech-to-text model name.
pub const DEFAULT_STT_MODEL: &str = "whisper-1";
/// Subdirectory under `<data_root>` where local whisper.cpp models are stored.
pub const VOICE_MODELS_SUBDIR: &str = "voice_models";

/// Persisted speech-to-text & live-voice settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceConfig {
    /// Enable the composer microphone. Absent keeps microphone capture opt-in.
    #[serde(default)]
    pub microphone_enabled: bool,
    /// Bind remote speech-to-text to one provider; absent uses the active chat provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_profile_id: Option<String>,
    /// Model name sent to `/audio/transcriptions` (default `whisper-1`).
    #[serde(default = "default_stt_model")]
    pub stt_model: String,
    /// Optional ISO-639-1 language hint (`en`, `zh`, `ja`, ...).
    #[serde(default)]
    pub language: String,
    /// When `true`, prefer local `whisper-cli` / `whisper.cpp` over remote API.
    #[serde(default)]
    pub use_local_whisper: bool,
    /// Use the app-managed pinned runtime/model, leaving manual paths untouched.
    #[serde(default)]
    pub use_managed_whisper: bool,
    /// Path to local `whisper-cli` executable (defaults to `whisper-cli` on `PATH`).
    #[serde(default)]
    pub local_whisper_bin: String,
    /// Path to a local `.bin` / `.gguf` whisper model file.
    #[serde(default)]
    pub local_model_path: String,
}

fn default_stt_model() -> String {
    DEFAULT_STT_MODEL.to_string()
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            microphone_enabled: false,
            provider_profile_id: None,
            stt_model: default_stt_model(),
            language: String::new(),
            use_local_whisper: false,
            use_managed_whisper: false,
            local_whisper_bin: String::new(),
            local_model_path: String::new(),
        }
    }
}

/// One local offline Whisper model file discovered under `<data_root>/voice_models/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalVoiceModel {
    /// File stem (e.g. `ggml-base.en`).
    pub name: String,
    /// Absolute path on disk.
    pub path: PathBuf,
    /// File size in bytes.
    pub bytes: u64,
}

/// Discovers local `.bin` / `.gguf` voice models inside `dir`.
pub fn list_local_voice_models(dir: &Path) -> Vec<LocalVoiceModel> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut models = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if ext != "bin" && ext != "gguf" {
            continue;
        }
        let bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("model")
            .to_string();
        models.push(LocalVoiceModel { name, path, bytes });
    }
    models.sort_by(|a, b| a.name.cmp(&b.name));
    models
}

/// Encodes mono 16-bit signed PCM samples into a standard RIFF WAVE byte buffer.
pub fn encode_pcm16_wav(samples: &[i16], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let byte_rate = sample_rate.saturating_mul(2);
    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    out.extend_from_slice(&1u16.to_le_bytes()); // NumChannels = 1
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // BlockAlign
    out.extend_from_slice(&16u16.to_le_bytes()); // BitsPerSample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Computes normalized RMS loudness (`0.0..=1.0`) from 16-bit PCM samples.
pub fn pcm16_rms_level(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let norm = f64::from(s) / 32768.0;
            norm * norm
        })
        .sum();
    (sum_sq / samples.len() as f64).sqrt().clamp(0.0, 1.0) as f32
}

/// Active live-microphone recording session.
pub struct LiveVoiceRecorder {
    temp_wav: PathBuf,
    _temp_dir: tempfile::TempDir,
    #[cfg(not(windows))]
    child: Option<std::process::Child>,
}

#[cfg(windows)]
mod win_mci {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "winmm")]
    unsafe extern "system" {
        fn mciSendStringW(
            lpsz_command: *const u16,
            lpsz_return_string: *mut u16,
            cch_return: u32,
            hwnd_callback: *mut std::ffi::c_void,
        ) -> u32;
    }

    pub fn send(cmd: &str) -> Result<(), String> {
        let wide: Vec<u16> = OsStr::new(cmd)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let rc =
            unsafe { mciSendStringW(wide.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut()) };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("Windows MCI error code {rc} for `{cmd}`"))
        }
    }
}

impl LiveVoiceRecorder {
    /// Starts capturing live microphone audio into a temporary WAV file.
    pub fn start() -> Result<Self, CoreError> {
        let temp_dir = tempfile::tempdir()
            .map_err(|_| CoreError::Config("Cannot allocate private audio directory".into()))?;
        let temp_wav = temp_dir.path().join("voice.wav");

        #[cfg(windows)]
        {
            let _ = win_mci::send("close quenchmic");
            win_mci::send("open new type waveaudio alias quenchmic").map_err(CoreError::Config)?;
            if let Err(err) = win_mci::send(
                "set quenchmic time format ms bitspersample 16 channels 1 samplespersec 16000",
            ) {
                let _ = win_mci::send("close quenchmic");
                return Err(CoreError::Config(err));
            }
            if let Err(err) = win_mci::send("record quenchmic") {
                let _ = win_mci::send("close quenchmic");
                return Err(CoreError::Config(err));
            }
            Ok(Self {
                temp_wav,
                _temp_dir: temp_dir,
            })
        }

        #[cfg(not(windows))]
        {
            let child = std::process::Command::new("arecord")
                .args([
                    "-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "wav", "-d", "300",
                ])
                .arg(&temp_wav)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .or_else(|_| {
                    std::process::Command::new("rec")
                        .args(["-q", "-r", "16000", "-c", "1", "-b", "16"])
                        .arg(&temp_wav)
                        .args(["trim", "0", "300"])
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .spawn()
                })
                .map_err(|e| {
                    CoreError::Config(format!(
                        "failed to start microphone capture (`arecord`/`rec`): {e}"
                    ))
                })?;
            Ok(Self {
                temp_wav,
                _temp_dir: temp_dir,
                child: Some(child),
            })
        }
    }

    /// Stops recording, reads the captured WAV bytes, and removes the temporary file.
    #[allow(unused_mut)]
    pub fn stop_and_read(mut self) -> Result<Vec<u8>, CoreError> {
        #[cfg(windows)]
        {
            let _ = win_mci::send("stop quenchmic");
            let save_cmd = format!("save quenchmic \"{}\"", self.temp_wav.display());
            let save_res = win_mci::send(&save_cmd);
            let _ = win_mci::send("close quenchmic");
            save_res.map_err(CoreError::Config)?;
        }

        #[cfg(not(windows))]
        {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }

        if std::fs::metadata(&self.temp_wav).map_or(true, |m| m.len() > 25 * 1024 * 1024) {
            return Err(CoreError::Config(
                "Audio is missing or exceeds 25 MiB".into(),
            ));
        }
        let bytes = std::fs::read(&self.temp_wav).map_err(|e| {
            CoreError::Config(format!(
                "failed to read recorded audio `{}`: {e}",
                self.temp_wav.display()
            ))
        })?;
        let _ = std::fs::remove_file(&self.temp_wav);
        Ok(bytes)
    }
}

impl Drop for LiveVoiceRecorder {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let _ = win_mci::send("close quenchmic");
        }
        #[cfg(not(windows))]
        {
            if let Some(mut child) = self.child.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        let _ = std::fs::remove_file(&self.temp_wav);
    }
}

/// Runs a local `whisper-cli` / `whisper.cpp` binary on raw WAV bytes when configured.
pub async fn transcribe_with_local_whisper(
    config: &VoiceConfig,
    wav_bytes: &[u8],
) -> Result<String, CoreError> {
    if wav_bytes.len() < 44
        || wav_bytes.len() > 25 * 1024 * 1024
        || &wav_bytes[..4] != b"RIFF"
        || &wav_bytes[8..12] != b"WAVE"
    {
        return Err(CoreError::Config(
            "Local Whisper requires a valid WAV file of at most 25 MiB".into(),
        ));
    }
    let managed = if config.use_managed_whisper {
        let root = managed::existing_root()?.unwrap_or(managed::default_root()?);
        Some(managed::paths(&root)?)
    } else {
        None
    };
    let model = managed
        .as_ref()
        .map(|(_, model)| model.as_os_str())
        .unwrap_or_else(|| std::ffi::OsStr::new(config.local_model_path.trim()));
    if model.is_empty() {
        return Err(CoreError::Config(
            "local whisper model path is not configured".into(),
        ));
    }
    let bin = if let Some((bin, _)) = managed.as_ref() {
        bin.as_os_str()
    } else if config.local_whisper_bin.trim().is_empty() {
        std::ffi::OsStr::new("whisper-cli")
    } else {
        std::ffi::OsStr::new(config.local_whisper_bin.trim())
    };
    let temp_dir = tempfile::tempdir()
        .map_err(|_| CoreError::Config("Cannot allocate private audio directory".into()))?;
    let wav_path = temp_dir.path().join("audio.wav");
    std::fs::write(&wav_path, wav_bytes)
        .map_err(|e| CoreError::Config(format!("failed to write temp wav: {e}")))?;

    let mut cmd = Command::new(bin);
    cmd.kill_on_drop(true)
        .arg("-m")
        .arg(model)
        .arg("-f")
        .arg(&wav_path)
        .arg("--no-timestamps");
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd.arg("-l").arg(if config.language.trim().is_empty() {
        "auto"
    } else {
        config.language.trim()
    });
    let res = tokio::time::timeout(Duration::from_secs(180), cmd.output()).await;
    let _ = std::fs::remove_file(&wav_path);

    match res {
        Ok(Ok(output)) if output.status.success() => {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
        }
        Ok(Ok(output)) => Err(CoreError::Config(format!(
            "local whisper failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
        Ok(Err(_)) => Err(CoreError::Config(
            "failed to launch local Whisper runtime".into(),
        )),
        Err(_) => Err(CoreError::Config(
            "local whisper transcription timed out after 180s".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_riff_wav_header_and_computes_rms() {
        let samples = vec![0i16, 16384, -16384, 16384];
        let wav = encode_pcm16_wav(&samples, 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + samples.len() * 2);

        let rms = pcm16_rms_level(&samples);
        assert!(rms > 0.4 && rms < 0.5, "unexpected rms: {rms}");
        assert_eq!(pcm16_rms_level(&[]), 0.0);
    }

    #[tokio::test]
    async fn local_whisper_fixture_returns_text_without_remote() {
        let dir = tempfile::tempdir().unwrap();
        let model = dir.path().join("fixture.bin");
        std::fs::write(&model, b"fixture model").unwrap();
        #[cfg(windows)]
        let bin = dir.path().join("fixture.cmd");
        #[cfg(unix)]
        let bin = dir.path().join("fixture.sh");
        #[cfg(windows)]
        std::fs::write(&bin, b"@echo off\r\necho fixture transcription\r\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::write(&bin, b"#!/bin/sh\nprintf 'fixture transcription\\n'\n").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let cfg = VoiceConfig {
            use_local_whisper: true,
            local_whisper_bin: bin.to_string_lossy().into_owned(),
            local_model_path: model.to_string_lossy().into_owned(),
            ..VoiceConfig::default()
        };
        assert_eq!(
            transcribe_with_local_whisper(&cfg, &encode_pcm16_wav(&[0; 160], 16000))
                .await
                .unwrap(),
            "fixture transcription"
        );
    }

    #[test]
    fn discovers_local_voice_models_sorted() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ggml-small.bin"), b"1234").unwrap();
        std::fs::write(dir.path().join("ggml-base.gguf"), b"123456").unwrap();
        std::fs::write(dir.path().join("readme.txt"), b"ignore").unwrap();

        let models = list_local_voice_models(dir.path());
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].name, "ggml-base");
        assert_eq!(models[1].name, "ggml-small");
    }
}
