//! AI image generation (`/images/generations`), Agent `generate_image` tool, and audio
//! transcription (`/audio/transcriptions`).
//!
//! Both operations reuse [`crate::llm::build_http_client`] so configured HTTP/SOCKS5 proxies and
//! custom headers apply uniformly, and API keys are never logged.

use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use quench_tools::{
    Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolSpec, WorkspaceRoot,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::NetworkProxyConfig;
use crate::error::CoreError;
use crate::llm::build_http_client;
use crate::settings::ProviderProfile;
use crate::voice::{DEFAULT_STT_MODEL, VoiceConfig};

/// Default image generation model when the user has not customized [`ImageGenConfig`].
pub const DEFAULT_IMAGE_GEN_MODEL: &str = "gpt-image-1";
/// Default image dimensions.
pub const DEFAULT_IMAGE_GEN_SIZE: &str = "1024x1024";

/// Persisted dedicated image generation configuration (model, size, quality, optional profile).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageGenConfig {
    /// Image generation model name (e.g. `gpt-image-1`, `dall-e-3`, `flux-pro`, ...).
    #[serde(default = "default_image_model")]
    pub model: String,
    /// Output image size (e.g. `1024x1024`, `1536x1024`).
    #[serde(default = "default_image_size")]
    pub size: String,
    /// Optional quality preset (`standard`, `hd`, `medium`, `high`).
    #[serde(default)]
    pub quality: String,
    /// Optional provider profile id dedicated to image generation (`None` = active profile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
}

fn default_image_model() -> String {
    DEFAULT_IMAGE_GEN_MODEL.to_string()
}

fn default_image_size() -> String {
    DEFAULT_IMAGE_GEN_SIZE.to_string()
}

impl Default for ImageGenConfig {
    fn default() -> Self {
        Self {
            model: default_image_model(),
            size: default_image_size(),
            quality: String::new(),
            profile_id: None,
        }
    }
}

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

/// Calls `<api_base>/images/generations` with default model and saves the resulting image.
pub async fn generate_image(
    profile: &ProviderProfile,
    proxy: Option<&NetworkProxyConfig>,
    workspace: &WorkspaceRoot,
    prompt: &str,
    size: &str,
) -> Result<GeneratedImage, CoreError> {
    generate_image_with_config(
        profile,
        proxy,
        workspace,
        prompt,
        &ImageGenConfig {
            size: if size.trim().is_empty() {
                DEFAULT_IMAGE_GEN_SIZE.to_string()
            } else {
                size.trim().to_string()
            },
            ..ImageGenConfig::default()
        },
    )
    .await
}

/// Calls `<api_base>/images/generations` using explicit [`ImageGenConfig`] (model, size, quality).
pub async fn generate_image_with_config(
    profile: &ProviderProfile,
    proxy: Option<&NetworkProxyConfig>,
    workspace: &WorkspaceRoot,
    prompt: &str,
    config: &ImageGenConfig,
) -> Result<GeneratedImage, CoreError> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err(CoreError::Config("image prompt must not be empty".into()));
    }
    let client = build_http_client(proxy, Some(Duration::from_secs(90)))
        .map_err(|e| CoreError::Config(e.to_string()))?;
    let base = profile.api_base.trim().trim_end_matches('/');
    let url = format!("{base}/images/generations");

    let model = if config.model.trim().is_empty() {
        DEFAULT_IMAGE_GEN_MODEL
    } else {
        config.model.trim()
    };
    let size = if config.size.trim().is_empty() {
        DEFAULT_IMAGE_GEN_SIZE
    } else {
        config.size.trim()
    };
    let mut body_json = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "size": size,
        "response_format": "b64_json",
    });
    if !config.quality.trim().is_empty()
        && let Some(obj) = body_json.as_object_mut()
    {
        obj.insert("quality".to_string(), json!(config.quality.trim()));
    }

    let mut req = client.post(&url).json(&body_json);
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

/// Agent-callable `generate_image` tool wired to the user's configured [`ProviderProfile`]
/// and [`ImageGenConfig`].
pub struct GenerateImageTool {
    profile: ProviderProfile,
    proxy: Option<NetworkProxyConfig>,
    config: ImageGenConfig,
}

impl GenerateImageTool {
    /// Creates a `generate_image` tool backed by `profile` and `config`.
    pub fn new(
        profile: ProviderProfile,
        proxy: Option<NetworkProxyConfig>,
        config: ImageGenConfig,
    ) -> Self {
        Self {
            profile,
            proxy,
            config,
        }
    }
}

#[async_trait]
impl Tool for GenerateImageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "generate_image".to_string(),
            description: "Generate a PNG image from a text prompt using the configured image \
                          generation model and save it under `.quench/generated/`."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Detailed visual prompt for the image." },
                    "size": { "type": "string", "description": "Optional image size (e.g. `1024x1024`)." },
                    "model": { "type": "string", "description": "Optional image model override." }
                },
                "required": ["prompt"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        let prompt = input
            .get("prompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if prompt.is_empty() {
            return Err(ToolError::InvalidInput(
                "`prompt` must not be empty".to_string(),
            ));
        }
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let prompt = input["prompt"].as_str().unwrap_or("").trim();
        let mut cfg = self.config.clone();
        if let Some(size) = input
            .get("size")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            cfg.size = size.trim().to_string();
        }
        if let Some(model) = input
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            cfg.model = model.trim().to_string();
        }
        let img = generate_image_with_config(
            &self.profile,
            self.proxy.as_ref(),
            &ctx.workspace,
            prompt,
            &cfg,
        )
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))?;
        Ok(ToolOutput {
            content: format!(
                "Generated image saved to `{}`{}",
                img.relative_path,
                img.revised_prompt
                    .as_deref()
                    .map(|p| format!("\nRevised prompt: {p}"))
                    .unwrap_or_default()
            ),
            is_error: false,
            metadata: Some(json!({
                "path": img.relative_path,
                "revised_prompt": img.revised_prompt,
            })),
        })
    }
}

/// Calls OpenAI-compatible `<api_base>/audio/transcriptions` (Whisper) on raw WAV/MP3/WebM bytes.
pub async fn transcribe_audio_bytes(
    profile: &ProviderProfile,
    proxy: Option<&NetworkProxyConfig>,
    audio_bytes: Vec<u8>,
    filename: &str,
) -> Result<String, CoreError> {
    transcribe_audio_with_config(
        profile,
        proxy,
        audio_bytes,
        filename,
        &VoiceConfig::default(),
    )
    .await
}

/// Transcribes raw audio bytes via local whisper.cpp (when enabled) or `<api_base>/audio/transcriptions`.
pub async fn transcribe_audio_with_config(
    profile: &ProviderProfile,
    proxy: Option<&NetworkProxyConfig>,
    audio_bytes: Vec<u8>,
    filename: &str,
    voice: &VoiceConfig,
) -> Result<String, CoreError> {
    if voice.use_local_whisper {
        if voice.local_model_path.trim().is_empty() {
            return Err(CoreError::Config(
                "Set a local Whisper model in Settings > Voice (audio was not uploaded)".into(),
            ));
        }
        return crate::voice::transcribe_with_local_whisper(voice, &audio_bytes).await;
    }
    if audio_bytes.is_empty() {
        return Err(CoreError::Config("recorded audio is empty".into()));
    }
    let client = build_http_client(proxy, Some(Duration::from_secs(60)))
        .map_err(|e| CoreError::Config(e.to_string()))?;
    let base = profile.api_base.trim().trim_end_matches('/');
    let url = format!("{base}/audio/transcriptions");

    let model = if voice.stt_model.trim().is_empty() {
        DEFAULT_STT_MODEL
    } else {
        voice.stt_model.trim()
    };
    let file_part = reqwest::multipart::Part::bytes(audio_bytes)
        .file_name(filename.to_string())
        .mime_str("audio/wav")
        .map_err(|err| CoreError::Config(format!("failed to build audio upload: {err}")))?;
    let mut form = reqwest::multipart::Form::new()
        .text("model", model.to_string())
        .part("file", file_part);
    if !voice.language.trim().is_empty() {
        form = form.text("language", voice.language.trim().to_string());
    }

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
