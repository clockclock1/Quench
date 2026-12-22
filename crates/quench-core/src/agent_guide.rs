//! Installed, opt-in operating reference and bounded workspace preference proposals.
//! No prompt builder references this module. No CLI operation writes the global settings store.
use crate::{AppSettings, CoreError};
use quench_tools::WorkspaceRoot;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// Reference bundled into both the CLI and desktop binary.
pub const GUIDE: &str = include_str!("../../../docs/AGENT_OPERATIONS.md");
/// The visible fixed path in the active workspace. Not a project-instruction filename.
pub const PROPOSAL_PATH: &str = ".quench/preference-proposal.json";
/// Source-free, workspace-local reference for the read_file tool. Bump the document
/// revision when changing the bundled guide within a release: exported old copies (including
/// user edits) should neither shadow the new instructions nor be overwritten.
pub const GUIDE_PATH: &str = concat!(
    ".quench/docs/agent-operations-",
    env!("CARGO_PKG_VERSION"),
    "-r5.md"
);
fn err(message: impl Into<String>) -> CoreError {
    CoreError::Config(message.into())
}

/// The entire allow-list. Never add arbitrary JSON paths, secret or permission fields here.
#[derive(Debug, Copy, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    AutoCollapseThinking,
    ShowContextUsage,
    ContextUsageRemaining,
    TranscriptCommandFirst,
    SidebarRunningIndicators,
    SidebarSessionTimestamps,
    AcpEnabled,
    DefaultModel,
}
impl Key {
    pub const NAMES: &'static [&'static str] = &[
        "auto_collapse_thinking",
        "show_context_usage",
        "context_usage_remaining",
        "transcript_command_first",
        "sidebar_running_indicators",
        "sidebar_session_timestamps",
        "acp_enabled",
        "default_model",
    ];
    pub fn parse(name: &str) -> Result<Self, CoreError> {
        serde_json::from_value(serde_json::Value::String(name.to_owned())).map_err(|_| {
            err(format!(
                "unsupported preference; allowed: {}",
                Self::NAMES.join(", ")
            ))
        })
    }
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
    fn valid(self, v: &str) -> bool {
        if self == Self::DefaultModel {
            !v.is_empty()
                && v.len() <= 256
                && v.chars()
                    .all(|c| c.is_alphanumeric() || "-._/:@+".contains(c))
        } else {
            matches!(v, "true" | "false")
        }
    }
    fn write(self, s: &mut AppSettings, v: &str) -> Result<(), CoreError> {
        if !self.valid(v) {
            return Err(err("invalid preference value"));
        }
        let flag = v == "true";
        match self {
            Self::AutoCollapseThinking => s.auto_collapse_thinking = Some(flag),
            Self::ShowContextUsage => s.show_context_usage = Some(flag),
            Self::ContextUsageRemaining => s.context_usage_remaining = Some(flag),
            Self::TranscriptCommandFirst => s.transcript_command_first = flag,
            Self::SidebarRunningIndicators => s.sidebar_running_indicators = Some(flag),
            Self::SidebarSessionTimestamps => s.sidebar_session_timestamps = Some(flag),
            Self::AcpEnabled => s.acp_enabled = Some(flag),
            Self::DefaultModel => {
                let p = s
                    .profiles
                    .iter_mut()
                    .find(|p| Some(&p.id) == s.active_profile_id.as_ref())
                    .ok_or_else(|| err("select an existing provider profile first"))?;
                if !p.available_models.iter().any(|m| m == v) {
                    return Err(err(
                        "model is not in the current provider's saved model list",
                    ));
                }
                if !p.model.is_empty() && !p.available_models.contains(&p.model) {
                    p.available_models.push(p.model.clone());
                }
                p.model = v.to_owned();
            }
        }
        Ok(())
    }
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct PublicProfile {
    id: String,
    model: String,
    available_models: Vec<String>,
}
/// Deserialize only the public projection. Credentials, URLs, headers and vault are never returned.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct PublicPreferences {
    active_profile_id: Option<String>,
    profiles: Vec<PublicProfile>,
    acp_enabled: Option<bool>,
    auto_collapse_thinking: Option<bool>,
    show_context_usage: Option<bool>,
    context_usage_remaining: Option<bool>,
    transcript_command_first: bool,
    sidebar_running_indicators: Option<bool>,
    sidebar_session_timestamps: Option<bool>,
}
impl PublicPreferences {
    pub fn load(path: &Path) -> Result<Self, CoreError> {
        match fs::File::open(path) {
            Ok(file) => serde_json::from_reader(std::io::BufReader::new(file))
                .map_err(|_| err("settings are not valid; no changes made")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(err(format!("cannot read preferences: {e}"))),
        }
    }
    fn from_settings(s: &AppSettings) -> Self {
        let profiles = s
            .profiles
            .iter()
            .filter(|p| Some(&p.id) == s.active_profile_id.as_ref())
            .map(|p| PublicProfile {
                id: p.id.clone(),
                model: p.model.clone(),
                available_models: p.available_models.clone(),
            })
            .collect();
        Self {
            active_profile_id: s.active_profile_id.clone(),
            profiles,
            acp_enabled: s.acp_enabled,
            auto_collapse_thinking: s.auto_collapse_thinking,
            show_context_usage: s.show_context_usage,
            context_usage_remaining: s.context_usage_remaining,
            transcript_command_first: s.transcript_command_first,
            sidebar_running_indicators: s.sidebar_running_indicators,
            sidebar_session_timestamps: s.sidebar_session_timestamps,
        }
    }
    fn active(&self) -> Result<&PublicProfile, CoreError> {
        self.profiles
            .iter()
            .find(|p| Some(&p.id) == self.active_profile_id.as_ref())
            .ok_or_else(|| err("select an existing provider profile first"))
    }
    pub fn models(&self) -> Result<Vec<&str>, CoreError> {
        let p = self.active()?;
        let mut models = p
            .available_models
            .iter()
            .chain(std::iter::once(&p.model))
            .map(String::as_str)
            .filter(|m| Key::DefaultModel.valid(m))
            .collect::<Vec<_>>();
        models.sort_unstable();
        models.dedup();
        Ok(models)
    }
    fn validate(&self, key: Key, value: &str) -> Result<(), CoreError> {
        if !key.valid(value) {
            return Err(err("invalid preference value"));
        }
        if key == Key::DefaultModel && !self.models()?.contains(&value) {
            return Err(err(
                "model is not in the current provider's saved model list; use prefs models",
            ));
        }
        Ok(())
    }
    pub fn value(&self, key: Key) -> Result<String, CoreError> {
        Ok(match key {
            Key::AutoCollapseThinking => self.auto_collapse_thinking.unwrap_or(true),
            Key::ShowContextUsage => self.show_context_usage.unwrap_or(true),
            Key::ContextUsageRemaining => self.context_usage_remaining.unwrap_or(false),
            Key::TranscriptCommandFirst => self.transcript_command_first,
            Key::SidebarRunningIndicators => self.sidebar_running_indicators.unwrap_or(true),
            Key::SidebarSessionTimestamps => self.sidebar_session_timestamps.unwrap_or(false),
            Key::AcpEnabled => self.acp_enabled.unwrap_or(true),
            Key::DefaultModel => {
                let model = self.active()?.model.as_str();
                self.validate(key, model)?;
                return Ok(model.into());
            }
        }
        .to_string())
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    version: u8,
    workspace: PathBuf,
    store: PathBuf,
    profile: Option<String>,
    pub key: Key,
    pub before: String,
    pub after: String,
}

fn destination(root: &WorkspaceRoot, rel: &str) -> Result<PathBuf, CoreError> {
    let path = root.resolve_for_write(rel)?;
    if path != root.root().join(rel) {
        return Err(err("destination is redirected; no changes made"));
    }
    Ok(path)
}
fn persist(
    root: &WorkspaceRoot,
    rel: &str,
    bytes: &[u8],
    replace: bool,
) -> Result<PathBuf, CoreError> {
    let path = destination(root, rel)?;
    let parent = path.parent().ok_or_else(|| err("missing parent"))?;
    fs::create_dir_all(parent).map_err(|e| err(e.to_string()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| err(e.to_string()))?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|e| err(e.to_string()))?;
    if replace {
        tmp.persist(&path)
    } else {
        tmp.persist_noclobber(&path)
    }
    .map_err(|e| err(format!("cannot save {}: {}", path.display(), e.error)))?;
    Ok(path)
}
fn bounded(path: &Path, limit: usize) -> Result<Vec<u8>, CoreError> {
    if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() <= limit as u64) {
        return Err(err(format!(
            "missing, redirected or oversized: {}",
            path.display()
        )));
    }
    let mut buf = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(limit as u64 + 1).read_to_end(&mut buf))
        .map_err(|e| err(e.to_string()))?;
    if buf.len() > limit {
        return Err(err("file exceeded its size limit"));
    }
    Ok(buf)
}
pub fn export_guide(root: &WorkspaceRoot) -> Result<PathBuf, CoreError> {
    let path = destination(root, GUIDE_PATH)?;
    if path.exists() {
        if bounded(&path, GUIDE.len())? == GUIDE.as_bytes() {
            return Ok(path);
        }
        return Err(err(
            "an edited file occupies the guide path; rename it to preserve it, then export again",
        ));
    }
    persist(root, GUIDE_PATH, GUIDE.as_bytes(), false)
}
impl Proposal {
    pub fn prepare(
        root: &WorkspaceRoot,
        store: &Path,
        prefs: &PublicPreferences,
        key: Key,
        after: impl ToString,
    ) -> Result<Self, CoreError> {
        let after = after.to_string();
        prefs.validate(key, &after)?;
        let before = prefs.value(key)?;
        if before == after {
            return Err(err("already set to that value; no proposal created"));
        }
        Ok(Self {
            version: 1,
            workspace: root.root().to_owned(),
            store: store.to_owned(),
            profile: prefs.active_profile_id.clone(),
            key,
            before,
            after,
        })
    }
    /// Do not silently overwrite an unrelated or manually authored file at the fixed path.
    pub fn save(&self, root: &WorkspaceRoot) -> Result<PathBuf, CoreError> {
        let path = destination(root, PROPOSAL_PATH)?;
        let replace = path.exists();
        if replace {
            let old = Self::read(root)?;
            if old.store != self.store || old.profile != self.profile {
                return Err(err("another profile/store owns this pending proposal"));
            }
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| err(e.to_string()))?;
        persist(root, PROPOSAL_PATH, &bytes, replace)
    }
    pub fn read(root: &WorkspaceRoot) -> Result<Self, CoreError> {
        let path = destination(root, PROPOSAL_PATH)?;
        let p: Self = serde_json::from_slice(&bounded(&path, 8192)?)
            .map_err(|_| err("invalid preference proposal (schema, key or value)"))?;
        if p.version != 1
            || p.workspace != root.root()
            || !p.key.valid(&p.before)
            || !p.key.valid(&p.after)
            || p.before == p.after
        {
            return Err(err("wrong workspace/version or unchanged preference"));
        }
        Ok(p)
    }
    pub fn check(
        &self,
        s: &AppSettings,
        root: &WorkspaceRoot,
        store: &Path,
    ) -> Result<(), CoreError> {
        let prefs = PublicPreferences::from_settings(s);
        prefs.validate(self.key, &self.after)?;
        if root.root() != self.workspace
            || self.store != store
            || self.profile != s.active_profile_id
            || prefs.value(self.key)? != self.before
        {
            return Err(err(
                "workspace, profile, store or old value changed; prepare a fresh proposal",
            ));
        }
        Ok(())
    }
    /// Recheck the actual proposal file and live values after the person approves the preview.
    pub fn apply(
        &self,
        s: &mut AppSettings,
        root: &WorkspaceRoot,
        store: &Path,
    ) -> Result<(), CoreError> {
        self.apply_reviewed(&Self::read(root)?, s, root, store)
    }
    pub fn apply_reviewed(
        &self,
        on_disk: &Self,
        s: &mut AppSettings,
        root: &WorkspaceRoot,
        store: &Path,
    ) -> Result<(), CoreError> {
        if on_disk != self {
            return Err(err("proposal changed during review; review it again"));
        }
        self.check(s, root, store)?;
        self.key.write(s, &self.after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn proposal_is_scoped_validated_reviewed_and_does_not_load_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::new(tmp.path()).unwrap();
        let store = tmp.path().join("settings.json");
        fs::write(
            &store,
            br#"{"show_context_usage":true,"profiles":[{"api_key":"fixture-secret"}]}"#,
        )
        .unwrap();
        let prefs = PublicPreferences::load(&store).unwrap();
        let p = Proposal::prepare(&root, &store, &prefs, Key::ShowContextUsage, false).unwrap();
        let path = p.save(&root).unwrap();
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("fixture-secret")
        );
        let mut s = AppSettings::default();
        assert!(p.check(&s, &root, &store).is_ok());
        assert!(
            p.check(&s, &root, Path::new("another settings file"))
                .is_err()
        );
        s.active_profile_id = Some("different".into());
        assert!(p.check(&s, &root, &store).is_err());
        s.active_profile_id = None;
        p.apply(&mut s, &root, &store).unwrap();
        assert_eq!(s.show_context_usage, Some(false));
        assert!(p.apply(&mut s, &root, &store).is_err());
        let other =
            Proposal::prepare(&root, &store, &prefs, Key::SidebarSessionTimestamps, true).unwrap();
        other.save(&root).unwrap();
        assert!(p.apply(&mut AppSettings::default(), &root, &store).is_err());
        let mut json = serde_json::to_value(other).unwrap();
        json["mcp_servers"] = serde_json::json!([]);
        fs::write(path, json.to_string()).unwrap();
        assert!(Proposal::read(&root).is_err());
        assert!(Key::parse("api_key").is_err());
        assert!(Key::parse("permission_mode").is_err());
    }
    #[test]
    fn default_model_is_pinned_to_the_exact_profile_and_known_models_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::new(tmp.path()).unwrap();
        let store = tmp.path().join("settings.json");
        let raw = serde_json::json!({"active_profile_id":"p","profiles":[{"id":"p","name":"test provider","api_base":"https://example.invalid/v1","api_key":"fixture-secret","model":"model-old","available_models":["model-new"]}]});
        fs::write(&store, raw.to_string()).unwrap();
        let public = PublicPreferences::load(&store).unwrap();
        assert_eq!(public.models().unwrap(), ["model-new", "model-old"]);
        let mut live: AppSettings = serde_json::from_value(raw).unwrap();
        assert!(Proposal::prepare(&root, &store, &public, Key::DefaultModel, "unknown").is_err());
        let p = Proposal::prepare(&root, &store, &public, Key::DefaultModel, "model-new").unwrap();
        p.save(&root).unwrap();
        let mut stale = live.clone();
        stale.profiles[0].available_models.clear();
        assert!(p.apply(&mut stale, &root, &store).is_err());
        p.apply(&mut live, &root, &store).unwrap();
        assert_eq!(live.profiles[0].model, "model-new");
        assert!(
            live.profiles[0]
                .available_models
                .iter()
                .any(|m| m == "model-old")
        );
        assert_eq!(live.profiles[0].api_key, "fixture-secret");
        assert_eq!(Key::AcpEnabled.name(), "acp_enabled");
        assert!(!Key::AcpEnabled.valid("yes"));
    }
    #[tokio::test]
    async fn actual_sandbox_read_tool_can_read_the_exported_guide() {
        use quench_tools::{ToolContext, ToolPreparation};
        let tmp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::new(tmp.path()).unwrap();
        export_guide(&root).unwrap();
        let tool = quench_tools::builtin_registry().get("read_file").unwrap();
        let ctx = ToolContext {
            call_id: "guide".into(),
            workspace: root,
            cancel: tokio_util::sync::CancellationToken::new(),
            output_tx: None,
        };
        let out = tool
            .execute(
                serde_json::json!({"path":GUIDE_PATH}),
                ToolPreparation::Ready,
                &ctx,
            )
            .await
            .unwrap();
        assert!(
            !out.is_error
                && out.content.contains("quench prefs propose")
                && out.content.contains("quench skills roots")
        );
    }
    #[test]
    fn guide_export_is_on_demand_and_never_overwrites_a_local_edit() {
        let tmp = tempfile::tempdir().unwrap();
        let root = WorkspaceRoot::new(tmp.path()).unwrap();
        assert!(!root.root().join(GUIDE_PATH).exists());
        let previous = root.root().join(format!(
            ".quench/docs/agent-operations-{}.md",
            env!("CARGO_PKG_VERSION")
        ));
        fs::create_dir_all(previous.parent().unwrap()).unwrap();
        fs::write(&previous, "My edits to the earlier guide").unwrap();
        let path = export_guide(&root).unwrap();
        assert_eq!(
            fs::read_to_string(previous).unwrap(),
            "My edits to the earlier guide"
        );
        assert_eq!(fs::read(&path).unwrap(), GUIDE.as_bytes());
        assert_eq!(export_guide(&root).unwrap(), path);
        fs::write(&path, "user edits").unwrap();
        assert!(export_guide(&root).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "user edits");
        assert!(
            crate::instructions::ProjectInstructions::load(&root)
                .entries()
                .is_empty()
        );
        let prompt = crate::AgentConfig::new(root.root()).full_system_prompt();
        assert!(!prompt.contains(GUIDE_PATH) && !prompt.contains("quench prefs propose"));
    }
}
