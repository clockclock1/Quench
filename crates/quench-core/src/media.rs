//! AI image generation (`/images/generations`) and audio transcription (`/audio/transcriptions`).
//!
//! Both operations reuse [`crate::llm::build_http_client`] so configured HTTP/SOCKS5 proxies and
//! custom headers apply uniformly, and API keys are never logged.

use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use quench_tools::WorkspaceRoot;
use serde_json::{Value, json};

use crate::config::NetworkProxyConfig;
use crate::error::CoreError;
use crate::llm::build_http_client;
use crate::settings::ProviderProfile;

/// Outcome of generating an AI image and saving it inside `<workspace>/.quench/generated/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedImage {
    /// Workspace-relative forward-slashed path where the PNG was saved.
    pub relative_path: String,
    /// `data:image/png;base64,...` URL ready for immediate GPUI rendering.
    pub data_url: String,
    /// Revised prompt returned by the model, if any.
    pub revised_prompt: Option<String>,
}

/// Calls `<api_base>/images/generations` and saves the resulting image inside `workspace`.
pub async fn generate_image(
    profile: &ProviderProfile,
    proxy: Option<&NetworkProxyConfig>,
    workspace: &WorkspaceRoot,
    prompt: &str,
    size: &str,
) -> Result<GeneratedImage, CoreError> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err(CoreError::Config("image prompt must not be empty".into()));
    }
    let client = build_http_client(proxy, Some(Duration::from_secs(90)))
        .map_err(|e| CoreError::Config(e.to_string()))?;
    let base = profile.api_base.trim().trim_end_matches('/');
    let url = format!("{base}/images/generations");

    let mut req = client.post(&url).json(&json!({
        "model": "gpt-image-1",
        "prompt": prompt,
        "n": 1,
        "size": if size.trim().is_empty() { "1024x1024" } else { size.trim() },
        "response_format": "b64_json",
    }));
    if !profile.api_key.trim().is_empty() {
        req = req.bearer_auth(profile.api_key.trim());
    }
    for (k, v) in profile.header_pairs() {
        req = req.header(k, v);
    }

    let resp = req
        .send()
        .await
        .map_err(|err| CoreError::Config(format!("image generation request failed: {err}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(CoreError::Config(format!(
            "image generation failed ({status}): {}",
            body.chars().take(240).collect::<String>()
        )));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|err| CoreError::Config(format!("invalid image generation JSON: {err}")))?;
    let first = payload
        .get("data")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .ok_or_else(|| CoreError::Config("image response contained no `data` items".into()))?;
    let revised_prompt = first
        .get("revised_prompt")
        .and_then(Value::as_str)
        .map(str::to_string);

    let bytes = if let Some(b64) = first.get("b64_json").and_then(Value::as_str) {
        base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|err| CoreError::Config(format!("invalid base64 image payload: {err}")))?
    } else if let Some(img_url) = first.get("url").and_then(Value::as_str) {
        let fetched = client
            .get(img_url)
            .send()
            .await
            .map_err(|err| CoreError::Config(format!("failed to download image: {err}")))?;
        fetched
            .bytes()
            .await
            .map_err(|err| CoreError::Config(format!("failed to read image bytes: {err}")))?
            .to_vec()
    } else {
        return Err(CoreError::Config(
            "image response had neither `b64_json` nor `url`".into(),
        ));
    };

    let stamp = crate::scheduler::now_epoch_ms();
    let rel = format!(".quench/generated/img-{stamp}.png");
    let dest: PathBuf = workspace
        .resolve_for_write(&rel)
        .map_err(|err| CoreError::Config(err.to_string()))?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            CoreError::Config(format!("failed to create `{}`: {err}", parent.display()))
        })?;
    }
    std::fs::write(&dest, &bytes)
        .map_err(|err| CoreError::Config(format!("failed to save `{}`: {err}", dest.display())))?;
    let data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    );
    Ok(GeneratedImage {
        relative_path: rel,
        data_url,
        revised_prompt,
    })
}

/// Calls OpenAI-compatible `<api_base>/audio/transcriptions` (Whisper) on raw WAV/MP3/WebM bytes.
pub async fn transcribe_audio_bytes(
    profile: &ProviderProfile,
    proxy: Option<&NetworkProxyConfig>,
    audio_bytes: Vec<u8>,
    filename: &str,
) -> Result<String, CoreError> {
    if audio_bytes.is_empty() {
        return Err(CoreError::Config("recorded audio is empty".into()));
    }
    let client = build_http_client(proxy, Some(Duration::from_secs(60)))
        .map_err(|e| CoreError::Config(e.to_string()))?;
    let base = profile.api_base.trim().trim_end_matches('/');
    let url = format!("{base}/audio/transcriptions");

    let file_part = reqwest::multipart::Part::bytes(audio_bytes)
        .file_name(filename.to_string())
        .mime_str("audio/wav")
        .map_err(|err| CoreError::Config(format!("failed to build audio upload: {err}")))?;
    let form = reqwest::multipart::Form::new()
        .text("model", "whisper-1")
        .part("file", file_part);

    let mut req = client.post(&url).multipart(form);
    if !profile.api_key.trim().is_empty() {
        req = req.bearer_auth(profile.api_key.trim());
    }
    for (k, v) in profile.header_pairs() {
        req = req.header(k, v);
    }

    let resp = req
        .send()
        .await
        .map_err(|err| CoreError::Config(format!("audio transcription request failed: {err}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(CoreError::Config(format!(
            "transcription failed ({status}): {}",
            body.chars().take(240).collect::<String>()
        )));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|err| CoreError::Config(format!("invalid transcription JSON: {err}")))?;
    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok(text)
}
