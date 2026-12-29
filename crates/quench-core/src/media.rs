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

/// Default image generation model when neither configured nor auto-detected.
pub const DEFAULT_IMAGE_GEN_MODEL: &str = "gpt-image-1";
/// Default image dimensions.
pub const DEFAULT_IMAGE_GEN_SIZE: &str = "1024x1024";
/// Default video resolution.
pub const DEFAULT_VIDEO_GEN_SIZE: &str = "1280x720";

/// Persisted dedicated image generation configuration (model, size, quality, optional profile).
///
/// Leaving `model` empty and `profile_id` as `None` enables **auto-detection**: Quench
/// automatically picks the first image generation model discovered across configured providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageGenConfig {
    /// Image generation model name (`""` = auto-detect from added providers).
    #[serde(default)]
    pub model: String,
    /// Output image size (e.g. `1024x1024`, `1536x1024`).
    #[serde(default = "default_image_size")]
    pub size: String,
    /// Optional quality preset (`standard`, `hd`, `medium`, `high`).
    #[serde(default)]
    pub quality: String,
    /// Optional provider profile id dedicated to image generation (`None` = auto / active profile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
}

fn default_image_size() -> String {
    DEFAULT_IMAGE_GEN_SIZE.to_string()
}

impl Default for ImageGenConfig {
    fn default() -> Self {
        Self {
            model: String::new(),
            size: default_image_size(),
            quality: String::new(),
            profile_id: None,
        }
    }
}

/// Persisted dedicated video generation configuration (model, resolution, duration, optional profile).
///
/// Leaving `model` empty and `profile_id` as `None` enables **auto-detection**: Quench
/// automatically picks the first video generation model discovered across configured providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoGenConfig {
    /// Video generation model name (`""` = auto-detect from added providers).
    #[serde(default)]
    pub model: String,
    /// Output video resolution / aspect (e.g. `1280x720`, `1920x1080`).
    #[serde(default = "default_video_size")]
    pub size: String,
    /// Optional duration in seconds (provider default when `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_secs: Option<u32>,
    /// Optional provider profile id dedicated to video generation (`None` = auto / active profile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
}

fn default_video_size() -> String {
    DEFAULT_VIDEO_GEN_SIZE.to_string()
}

impl Default for VideoGenConfig {
    fn default() -> Self {
        Self {
            model: String::new(),
            size: default_video_size(),
            duration_secs: None,
            profile_id: None,
        }
    }
}

/// A model discovered across configured providers that supports image or video generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedMediaModel {
    /// Owning provider profile ID.
    pub profile_id: String,
    /// Display name of the owning provider profile.
    pub profile_name: String,
    /// Exact model ID exposed by the provider.
    pub model: String,
}

/// Returns `true` when `model` matches mainstream image generation model naming conventions.
pub fn is_image_gen_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    if m.is_empty() {
        return false;
    }
    // Reject obvious video / embedding / audio / pure chat-vision models.
    if m.contains("video")
        || m.contains("embed")
        || m.contains("whisper")
        || m.contains("tts")
        || m.contains("rerank")
    {
        return false;
    }
    // Strong explicit image-generation families (domestic + international).
    const IMAGE_PATTERNS: &[&str] = &[
        "gpt-image",
        "dall-e",
        "dalle",
        "imagen",
        "flux",
        "kontext",
        "stable-diffusion",
        "sdxl",
        "sd3",
        "sd-3",
        "cogview",
        "kolors",
        "qwen-image",
        "hunyuan-image",
        "jimeng",
        "seedream",
        "recraft",
        "ideogram",
        "midjourney",
        "grok-2-image",
        "grok-image",
        "aura-flow",
        "auraflow",
        "kandinsky",
        "playground-v",
        "hidream",
        "z-image",
        "-image-gen",
        "image-generation",
        "image-preview",
        "gemini-2.0-flash-exp-image",
        "nano-banana",
    ];
    if IMAGE_PATTERNS.iter().any(|p| m.contains(p)) {
        return true;
    }
    // Match `wanx` image models only when not a video variant (`wanx2.1-t2v`, `wanx-v...`).
    if m.contains("wanx")
        && !m.contains("t2v")
        && !m.contains("i2v")
        && (m.contains("t2i") || m.contains("image") || m.contains("v1"))
    {
        return true;
    }
    // Match explicit text-to-image suffixes like `t2i`.
    m.split(['-', '_', '/', '.']).any(|tok| tok == "t2i")
}

/// Returns `true` when `model` matches mainstream video generation model naming conventions.
pub fn is_video_gen_model(model: &str) -> bool {
    let m = model.trim().to_ascii_lowercase();
    if m.is_empty() {
        return false;
    }
    if m.contains("embed")
        || m.contains("whisper")
        || m.contains("tts")
        || m.contains("rerank")
        || m.contains("imagen")
        || m.contains("t2i")
    {
        return false;
    }
    const VIDEO_PATTERNS: &[&str] = &[
        "sora",
        "veo",
        "kling",
        "runway",
        "pika",
        "luma",
        "dream-machine",
        "haiper",
        "hailuo",
        "minimax-video",
        "video-01",
        "cogvideo",
        "hunyuan-video",
        "hunyuanvideo",
        "seedance",
        "vidu",
        "jimeng-video",
        "mochi",
        "ltx-video",
        "ltxv",
        "step-video",
        "skyreels",
        "pixverse",
        "wan2",
        "wan-2",
        "wanx-v",
        "wanx2",
        "-video",
        "_video",
    ];
    if VIDEO_PATTERNS.iter().any(|p| m.contains(p)) {
        return true;
    }
    m.split(['-', '_', '/', '.']).any(|tok| {
        matches!(
            tok,
            "t2v" | "i2v" | "v2v" | "video" | "gen2" | "gen3" | "gen4"
        )
    }) || m.starts_with("gen-2")
        || m.starts_with("gen-3")
        || m.starts_with("gen-4")
        || m.contains("-gen-2")
        || m.contains("-gen-3")
        || m.contains("-gen-4")
}

fn scan_media_models(
    settings: &crate::settings::AppSettings,
    matcher: fn(&str) -> bool,
) -> Vec<DetectedMediaModel> {
    let active_id = settings.active_profile_id.as_deref();
    let mut profiles: Vec<&ProviderProfile> = settings.profiles.iter().collect();
    // Prefer the active profile first while preserving user order otherwise.
    profiles.sort_by_key(|p| Some(p.id.as_str()) != active_id);

    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for profile in profiles {
        let iter = profile
            .available_models
            .iter()
            .chain(std::iter::once(&profile.model));
        for raw in iter {
            let model = raw.trim();
            if model.is_empty() || !matcher(model) {
                continue;
            }
            if seen.insert((profile.id.clone(), model.to_string())) {
                out.push(DetectedMediaModel {
                    profile_id: profile.id.clone(),
                    profile_name: profile.name.clone(),
                    model: model.to_string(),
                });
            }
        }
    }
    out
}

/// Scans all added provider profiles and returns every detected image generation model.
pub fn detect_image_gen_models(settings: &crate::settings::AppSettings) -> Vec<DetectedMediaModel> {
    scan_media_models(settings, is_image_gen_model)
}

/// Scans all added provider profiles and returns every detected video generation model.
pub fn detect_video_gen_models(settings: &crate::settings::AppSettings) -> Vec<DetectedMediaModel> {
    scan_media_models(settings, is_video_gen_model)
}

/// Resolves the effective `(ProviderProfile, ImageGenConfig)` to use.
///
/// Precedence:
/// 1. Explicit `image_gen.profile_id` + `image_gen.model` when pinned by the user.
/// 2. Auto-detected image generation model from any configured provider.
/// 3. Explicit custom `image_gen.model` (if non-empty) on the active profile.
pub fn resolve_image_gen_target(
    settings: &crate::settings::AppSettings,
) -> Option<(ProviderProfile, ImageGenConfig)> {
    let explicit_model = settings.image_gen.model.trim();
    if let Some(pid) = settings
        .image_gen
        .profile_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && let Some(profile) = settings.profiles.iter().find(|p| p.id == pid)
    {
        let mut cfg = settings.image_gen.clone();
        if cfg.model.trim().is_empty() {
            cfg.model = detect_image_gen_models(settings)
                .into_iter()
                .find(|d| d.profile_id == pid)
                .map(|d| d.model)
                .unwrap_or_else(|| DEFAULT_IMAGE_GEN_MODEL.to_string());
        }
        return Some((profile.clone(), cfg));
    }
    if explicit_model.is_empty()
        && let Some(detected) = detect_image_gen_models(settings).into_iter().next()
        && let Some(profile) = settings
            .profiles
            .iter()
            .find(|p| p.id == detected.profile_id)
    {
        let mut cfg = settings.image_gen.clone();
        cfg.model = detected.model;
        cfg.profile_id = Some(detected.profile_id);
        return Some((profile.clone(), cfg));
    }
    if !explicit_model.is_empty()
        && let Some(profile) = settings.active_profile()
    {
        return Some((profile.clone(), settings.image_gen.clone()));
    }
    None
}

/// Resolves the effective `(ProviderProfile, VideoGenConfig)` to use.
///
/// Precedence:
/// 1. Explicit `video_gen.profile_id` + `video_gen.model` when pinned by the user.
/// 2. Auto-detected video generation model from any configured provider.
/// 3. Explicit custom `video_gen.model` (if non-empty) on the active profile.
pub fn resolve_video_gen_target(
    settings: &crate::settings::AppSettings,
) -> Option<(ProviderProfile, VideoGenConfig)> {
    let explicit_model = settings.video_gen.model.trim();
    if let Some(pid) = settings
        .video_gen
        .profile_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        && let Some(profile) = settings.profiles.iter().find(|p| p.id == pid)
    {
        let mut cfg = settings.video_gen.clone();
        if cfg.model.trim().is_empty() {
            cfg.model = detect_video_gen_models(settings)
                .into_iter()
                .find(|d| d.profile_id == pid)
                .map(|d| d.model)?;
        }
        return Some((profile.clone(), cfg));
    }
    if explicit_model.is_empty()
        && let Some(detected) = detect_video_gen_models(settings).into_iter().next()
        && let Some(profile) = settings
            .profiles
            .iter()
            .find(|p| p.id == detected.profile_id)
    {
        let mut cfg = settings.video_gen.clone();
        cfg.model = detected.model;
        cfg.profile_id = Some(detected.profile_id);
        return Some((profile.clone(), cfg));
    }
    if !explicit_model.is_empty()
        && let Some(profile) = settings.active_profile()
    {
        return Some((profile.clone(), settings.video_gen.clone()));
    }
    None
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
        let active_model = if self.config.model.trim().is_empty() {
            DEFAULT_IMAGE_GEN_MODEL
        } else {
            self.config.model.trim()
        };
        ToolSpec {
            name: "generate_image".to_string(),
            description: format!(
                "Generate a PNG image from a text prompt using `{active_model}` (via provider `{}`) and save it under `.quench/generated/`.",
                self.profile.name
            ),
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

/// Outcome of generating an AI video and saving it inside `<workspace>/.quench/generated/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedVideo {
    /// Workspace-relative forward-slashed path where the MP4 was saved.
    pub relative_path: String,
    /// Original remote URL returned by the provider, if any.
    pub url: Option<String>,
}

/// Calls OpenAI-compatible `<api_base>/videos/generations` (supporting both immediate video payloads
/// and common async job polling when `id`/`task_id` is returned) and saves the resulting MP4.
pub async fn generate_video_with_config(
    profile: &ProviderProfile,
    proxy: Option<&NetworkProxyConfig>,
    workspace: &WorkspaceRoot,
    prompt: &str,
    config: &VideoGenConfig,
) -> Result<GeneratedVideo, CoreError> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err(CoreError::Config("video prompt must not be empty".into()));
    }
    let model = config.model.trim();
    if model.is_empty() {
        return Err(CoreError::Config(
            "no video generation model configured or detected".into(),
        ));
    }
    let size = if config.size.trim().is_empty() {
        DEFAULT_VIDEO_GEN_SIZE
    } else {
        config.size.trim()
    };
    let client = build_http_client(proxy, Some(Duration::from_secs(120)))
        .map_err(|e| CoreError::Config(e.to_string()))?;
    let base = profile.api_base.trim().trim_end_matches('/');
    let url = format!("{base}/videos/generations");
    let mut body = json!({
        "model": model,
        "prompt": prompt,
        "size": size,
    });
    if let Some(secs) = config.duration_secs.filter(|&s| s > 0)
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("duration".to_string(), json!(secs));
    }
    let mut req = client.post(&url).json(&body);
    if !profile.api_key.trim().is_empty() {
        req = req.bearer_auth(profile.api_key.trim());
    }
    let resp = req
        .send()
        .await
        .map_err(|err| CoreError::Config(format!("video generation request failed: {err}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(CoreError::Config(format!(
            "video generation failed ({status}): {}",
            text.chars().take(240).collect::<String>()
        )));
    }
    let mut payload: Value = resp
        .json()
        .await
        .map_err(|err| CoreError::Config(format!("invalid video generation JSON: {err}")))?;

    // Extract immediate bytes/URL, or poll async job status if `id`/`task_id` is returned.
    let extract_result = |v: &Value| -> (Option<String>, Option<String>) {
        let first = v
            .get("data")
            .and_then(Value::as_array)
            .and_then(|a| a.first());
        let url = first
            .and_then(|item| item.get("url").and_then(Value::as_str))
            .or_else(|| {
                v.get("video")
                    .and_then(|x| x.get("url"))
                    .and_then(Value::as_str)
            })
            .or_else(|| v.get("url").and_then(Value::as_str))
            .or_else(|| {
                v.get("output")
                    .and_then(|x| x.get("video_url"))
                    .and_then(Value::as_str)
            })
            .map(str::to_string);
        let b64 = first
            .and_then(|item| item.get("b64_json").and_then(Value::as_str))
            .map(str::to_string);
        (url, b64)
    };
    let (mut video_url, mut video_b64) = extract_result(&payload);
    if video_url.is_none()
        && video_b64.is_none()
        && let Some(job_id) = payload
            .get("id")
            .or_else(|| payload.get("task_id"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
    {
        let status_url = format!("{url}/{job_id}");
        for _ in 0..60 {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let mut poll = client.get(&status_url);
            if !profile.api_key.trim().is_empty() {
                poll = poll.bearer_auth(profile.api_key.trim());
            }
            let Ok(poll_resp) = poll.send().await else {
                continue;
            };
            if !poll_resp.status().is_success() {
                continue;
            }
            let Ok(json) = poll_resp.json::<Value>().await else {
                continue;
            };
            payload = json;
            let (u, b) = extract_result(&payload);
            if u.is_some() || b.is_some() {
                video_url = u;
                video_b64 = b;
                break;
            }
            let st = payload
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(st.as_str(), "failed" | "error" | "cancelled" | "canceled") {
                return Err(CoreError::Config(format!(
                    "video generation job ended with status `{st}`"
                )));
            }
        }
    }

    let bytes = if let Some(b64) = video_b64 {
        base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .map_err(|err| CoreError::Config(format!("invalid base64 video payload: {err}")))?
    } else if let Some(ref remote_url) = video_url {
        let fetched = client
            .get(remote_url)
            .send()
            .await
            .map_err(|err| CoreError::Config(format!("failed to download video: {err}")))?;
        fetched
            .bytes()
            .await
            .map_err(|err| CoreError::Config(format!("failed to read video bytes: {err}")))?
            .to_vec()
    } else {
        return Err(CoreError::Config(
            "video generation response did not provide a video URL or payload".into(),
        ));
    };

    let stamp = crate::scheduler::now_epoch_ms();
    let rel = format!(".quench/generated/vid-{stamp}.mp4");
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
    Ok(GeneratedVideo {
        relative_path: rel,
        url: video_url,
    })
}

/// Agent-callable `generate_video` tool wired to the user's configured or auto-detected video model.
pub struct GenerateVideoTool {
    profile: ProviderProfile,
    proxy: Option<NetworkProxyConfig>,
    config: VideoGenConfig,
}

impl GenerateVideoTool {
    /// Creates a `generate_video` tool backed by `profile` and `config`.
    pub fn new(
        profile: ProviderProfile,
        proxy: Option<NetworkProxyConfig>,
        config: VideoGenConfig,
    ) -> Self {
        Self {
            profile,
            proxy,
            config,
        }
    }
}

#[async_trait]
impl Tool for GenerateVideoTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "generate_video".to_string(),
            description: format!(
                "Generate an MP4 video from a text prompt using `{}` (via provider `{}`) and save it under `.quench/generated/`.",
                self.config.model.trim(),
                self.profile.name
            ),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "description": "Detailed motion/scene prompt for the video." },
                    "size": { "type": "string", "description": "Optional video resolution (e.g. `1280x720`)." },
                    "duration_secs": { "type": "integer", "minimum": 1, "maximum": 60, "description": "Optional duration in seconds." },
                    "model": { "type": "string", "description": "Optional video model override." }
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
        if let Some(secs) = input.get("duration_secs").and_then(Value::as_u64) {
            cfg.duration_secs = Some(secs.clamp(1, 60) as u32);
        }
        if let Some(model) = input
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            cfg.model = model.trim().to_string();
        }
        let video = generate_video_with_config(
            &self.profile,
            self.proxy.as_ref(),
            &ctx.workspace,
            prompt,
            &cfg,
        )
        .await
        .map_err(|e| ToolError::Execution(e.to_string()))?;
        Ok(ToolOutput {
            content: format!("Generated video saved to `{}`", video.relative_path),
            is_error: false,
            metadata: Some(json!({
                "path": video.relative_path,
                "url": video.url,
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
        if !voice.use_managed_whisper && voice.local_model_path.trim().is_empty() {
            return Err(CoreError::Config(
                "Set a local Whisper model in Settings > Voice (audio was not uploaded)".into(),
            ));
        }
        return crate::voice::transcribe_with_local_whisper(voice, &audio_bytes).await;
    }
    if profile.kind != crate::ProviderKind::OpenAi {
        return Err(CoreError::Config(
            "Choose an OpenAI-compatible speech endpoint in Settings > Voice".into(),
        ));
    }
    if audio_bytes.is_empty() || audio_bytes.len() > 25 * 1024 * 1024 {
        return Err(CoreError::Config("Audio is empty or exceeds 25 MiB".into()));
    }
    let client = crate::llm::build_http_client_builder(proxy, Some(Duration::from_secs(120)))
        .map_err(|_| CoreError::Config("Invalid transcription network settings".into()))?
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| CoreError::Config("Invalid transcription HTTP client".into()))?;
    let base = profile.api_base.trim().trim_end_matches('/');
    let url = if base.ends_with("/audio/transcriptions") {
        base.to_owned()
    } else {
        format!("{base}/audio/transcriptions")
    };
    let endpoint = reqwest::Url::parse(&url)
        .map_err(|_| CoreError::Config("Invalid transcription endpoint URL".into()))?;
    if (endpoint.scheme() != "https"
        && !(endpoint.scheme() == "http"
            && endpoint
                .host_str()
                .is_some_and(|h| matches!(h, "localhost" | "127.0.0.1" | "[::1]"))))
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return Err(CoreError::Config("Remote speech endpoints require HTTPS (HTTP only on loopback); use the provider key field".into()));
    }

    let mime = if audio_bytes.len() >= 12
        && &audio_bytes[..4] == b"RIFF"
        && &audio_bytes[8..12] == b"WAVE"
    {
        "audio/wav"
    } else if audio_bytes.starts_with(b"ID3")
        || audio_bytes
            .get(..2)
            .is_some_and(|b| b[0] == 0xff && b[1] & 0xe0 == 0xe0)
    {
        "audio/mpeg"
    } else if audio_bytes.get(4..8) == Some(b"ftyp") {
        "audio/mp4"
    } else if audio_bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        "audio/webm"
    } else if audio_bytes.starts_with(b"OggS") {
        "audio/ogg"
    } else if audio_bytes.starts_with(b"fLaC") {
        "audio/flac"
    } else {
        return Err(CoreError::Config(
            "Unsupported or invalid audio file".into(),
        ));
    };
    let model = if voice.stt_model.trim().is_empty() {
        DEFAULT_STT_MODEL
    } else {
        voice.stt_model.trim()
    };
    let file_part = reqwest::multipart::Part::bytes(audio_bytes)
        .file_name(filename.to_string())
        .mime_str(mime)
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

    let resp = req
        .send()
        .await
        .map_err(|_| CoreError::Config("Audio transcription connection failed".into()))?;
    if !resp.status().is_success() {
        let status = resp.status();
        return Err(CoreError::Config(format!(
            "Transcription failed ({status}); check the endpoint, model and credentials"
        )));
    }
    let payload: Value = resp
        .json()
        .await
        .map_err(|err| CoreError::Config(format!("invalid transcription JSON: {err}")))?;
    let text = payload
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            CoreError::Config("Transcription response is missing the text field".into())
        })?
        .trim()
        .to_string();
    Ok(text)
}

#[cfg(test)]
mod voice_wire_tests {
    use super::*;
    use std::io::{Read, Write};
    #[tokio::test]
    async fn transcription_uses_configured_endpoint_model_and_wav() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            let header_end = loop {
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&chunk[..n]);
                if let Some(i) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i + 4;
                }
            };
            let headers = String::from_utf8_lossy(&request[..header_end]).into_owned();
            let len = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length:")
                        .and_then(|s| s.trim().parse::<usize>().ok())
                })
                .unwrap();
            while request.len() < header_end + len {
                let n = stream.read(&mut chunk).unwrap();
                assert!(n > 0);
                request.extend_from_slice(&chunk[..n]);
            }
            assert!(headers.starts_with("POST /custom/audio/transcriptions HTTP/1.1"));
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer dummy-token")
            );
            let body = String::from_utf8_lossy(&request[header_end..]);
            assert!(body.contains("fixture-stt"));
            assert!(body.contains("name=\"model\""));
            assert!(body.contains("audio/wav"));
            assert!(body.contains("RIFF"));
            assert!(body.contains("WAVE"));
            let payload = b"{\"text\":\"fixture transcript\"}";
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",payload.len()).unwrap();
            stream.write_all(payload).unwrap();
        });
        let profile = ProviderProfile {
            id: "speech".into(),
            name: "Speech".into(),
            kind: crate::ProviderKind::OpenAi,
            api_base: format!("http://{addr}/custom/audio/transcriptions"),
            model: "unrelated-chat".into(),
            api_key: "dummy-token".into(),
            available_models: Vec::new(),
        };
        let proxy = NetworkProxyConfig {
            direct: true,
            ..Default::default()
        };
        let config = VoiceConfig {
            stt_model: "fixture-stt".into(),
            ..VoiceConfig::default()
        };
        let wav = crate::voice::encode_pcm16_wav(&[0; 160], 16000);
        let text =
            transcribe_audio_with_config(&profile, Some(&proxy), wav, "fixture.wav", &config)
                .await
                .unwrap();
        assert_eq!(text, "fixture transcript");
        server.join().unwrap();
    }
}

#[cfg(test)]
mod media_detection_tests {
    use super::*;
    use crate::settings::AppSettings;

    fn profile(id: &str, name: &str, models: &[&str]) -> ProviderProfile {
        ProviderProfile {
            id: id.into(),
            name: name.into(),
            kind: crate::ProviderKind::OpenAi,
            api_base: "https://api.example.com/v1".into(),
            model: models.first().copied().unwrap_or("gpt-5").into(),
            api_key: String::new(),
            available_models: models.iter().map(|m| (*m).to_string()).collect(),
        }
    }

    #[test]
    fn detects_domestic_and_international_image_and_video_models() {
        for img in [
            "gpt-image-1",
            "dall-e-3",
            "flux-pro",
            "imagen-3.0-generate-002",
            "cogview-4",
            "kolors",
            "qwen-image",
            "seedream-3.0",
            "jimeng-image",
            "stable-diffusion-xl",
            "sdxl-turbo",
            "wanx2.1-t2i-plus",
            "grok-2-image",
            "ideogram-v2",
        ] {
            assert!(is_image_gen_model(img), "expected image model: {img}");
            assert!(!is_video_gen_model(img), "unexpected video model: {img}");
        }
        for vid in [
            "sora-2",
            "veo-2.0-generate-001",
            "kling-v2",
            "cogvideox-2",
            "hunyuan-video",
            "hailuo-video-01",
            "minimax-video-01",
            "seedance-1.0",
            "vidu-2.0",
            "wanx2.1-t2v-turbo",
            "wan2.1-i2v",
            "runway-gen3",
            "luma-dream-machine",
            "pixverse-v4",
        ] {
            assert!(is_video_gen_model(vid), "expected video model: {vid}");
            assert!(!is_image_gen_model(vid), "unexpected image model: {vid}");
        }
        for chat in [
            "gpt-5",
            "claude-sonnet-4.5",
            "deepseek-chat",
            "deepseek-r1",
            "qwen2.5-vl-72b",
            "text-embedding-3-large",
            "whisper-1",
            "tts-1",
        ] {
            assert!(!is_image_gen_model(chat), "false positive image: {chat}");
            assert!(!is_video_gen_model(chat), "false positive video: {chat}");
        }
    }

    #[test]
    fn auto_detects_and_respects_explicit_image_and_video_overrides() {
        let mut settings = AppSettings {
            profiles: vec![
                profile("p1", "Primary", &["gpt-5", "flux-pro"]),
                profile("p2", "Media", &["gpt-image-1", "kling-v2"]),
            ],
            active_profile_id: Some("p1".into()),
            ..AppSettings::default()
        };

        // Auto-select picks active profile's image model first, and media profile's video model.
        let (ip, ic) = resolve_image_gen_target(&settings).unwrap();
        assert_eq!(ip.id, "p1");
        assert_eq!(ic.model, "flux-pro");

        let (vp, vc) = resolve_video_gen_target(&settings).unwrap();
        assert_eq!(vp.id, "p2");
        assert_eq!(vc.model, "kling-v2");

        // Explicit user pins override auto-detection.
        settings.image_gen.profile_id = Some("p2".into());
        settings.image_gen.model = "gpt-image-1".into();
        let (ip2, ic2) = resolve_image_gen_target(&settings).unwrap();
        assert_eq!(ip2.id, "p2");
        assert_eq!(ic2.model, "gpt-image-1");

        settings.video_gen.profile_id = Some("p2".into());
        settings.video_gen.model = "kling-v2".into();
        let (vp2, vc2) = resolve_video_gen_target(&settings).unwrap();
        assert_eq!(vp2.id, "p2");
        assert_eq!(vc2.model, "kling-v2");
    }
}
