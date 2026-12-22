//! Durable per-conversation selection. No credentials or provider configuration are copied into a session.
use crate::{AppSettings, ProviderProfile, ThinkingLevel};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionModel {
    pub profile_id: String,
    pub model: String,
    pub thinking_level: ThinkingLevel,
}
impl SessionModel {
    fn offers(profile: &ProviderProfile, model: &str) -> bool {
        !model.trim().is_empty()
            && (profile.model == model || profile.available_models.iter().any(|m| m == model))
    }

    /// True only for the saved profile and model, not a suggested replacement.
    pub fn available(&self, settings: &AppSettings) -> bool {
        settings
            .profiles
            .iter()
            .any(|p| p.id == self.profile_id && Self::offers(p, &self.model))
    }

    /// Resolve a deliberate picker action. Never silently substitute another provider for an
    /// invalid picker choice. Unsupported effort is normalized by the same policy as the wire.
    pub fn pick(
        settings: &AppSettings,
        profile_id: &str,
        model: &str,
        requested: Option<ThinkingLevel>,
    ) -> Option<Self> {
        let profile = settings.profiles.iter().find(|p| p.id == profile_id)?;
        if !Self::offers(profile, model) {
            return None;
        }
        let level =
            requested.unwrap_or_else(|| settings.resolved_model_default_thinking(profile, model));
        Some(Self {
            profile_id: profile.id.clone(),
            model: model.to_owned(),
            thinking_level: settings
                .model_request_policy(profile)
                .thinking_level(model, level),
        })
    }

    /// Older records have only a model name. Prefer the matching active profile, otherwise
    /// an unambiguous match. If an explicitly saved profile is gone, use the configured
    /// default, never an arbitrary similarly named endpoint.
    pub fn resolve(settings: &AppSettings, saved: Option<&Self>, legacy: &str) -> Option<Self> {
        let active = settings.active_profile();
        let selected = if let Some(saved) = saved {
            settings
                .profiles
                .iter()
                .find(|p| p.id == saved.profile_id)
                .map(|p| {
                    (
                        p,
                        if Self::offers(p, &saved.model) {
                            saved.model.as_str()
                        } else {
                            p.model.as_str()
                        },
                    )
                })
        } else if let Some(p) = active.filter(|p| Self::offers(p, legacy)) {
            Some((p, legacy))
        } else {
            let mut matches = settings.profiles.iter().filter(|p| Self::offers(p, legacy));
            let p = matches.next();
            p.filter(|_| matches.next().is_none()).map(|p| (p, legacy))
        };
        let (profile, model) = selected.or_else(|| active.map(|p| (p, p.model.as_str())))?;
        let effort = saved
            .filter(|s| s.profile_id == profile.id && s.model == model)
            .map(|s| s.thinking_level);
        Self::pick(settings, &profile.id, model, effort)
    }

    /// Transient view for the composer or a single runtime. Never save this as global settings.
    pub fn project(&self, settings: &AppSettings) -> AppSettings {
        let mut view = settings.clone();
        if let Some(p) = view.profiles.iter_mut().find(|p| p.id == self.profile_id) {
            if p.model != self.model
                && !p.model.is_empty()
                && !p.available_models.contains(&p.model)
            {
                p.available_models.push(p.model.clone());
            }
            p.model.clone_from(&self.model);
            view.active_profile_id = Some(p.id.clone());
        }
        view
    }
}
