//! Offline public model facts, compiled from the models.dev MIT-licensed snapshot.
//! Exact service routes win; custom routes use conservative exact-ID data.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::config::ThinkingLevel;
use crate::settings::ProviderModelMetadata;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
struct Facts(
    Option<u32>,
    Option<u32>,
    Option<bool>,
    Option<u8>,
    Option<bool>,
);

impl Facts {
    fn shared(self, other: Self) -> Self {
        fn bound(a: Option<u32>, b: Option<u32>) -> Option<u32> {
            a.zip(b).map(|(a, b)| a.min(b))
        }
        Self(
            bound(self.0, other.0),
            bound(self.1, other.1),
            (self.2 == other.2).then_some(self.2).flatten(),
            match (self.3, other.3) {
                (Some(a), Some(b)) => Some(a & b),
                (a, b) => a.or(b),
            },
            (self.4 == other.4).then_some(self.4).flatten(),
        )
    }
}

impl From<Facts> for ProviderModelMetadata {
    fn from(entry: Facts) -> Self {
        let reasoning_levels = entry.3.map(|mask| {
            [
                // Keep this compact format in sync with build_model_catalog.py.
                (ThinkingLevel::Minimal, 8),
                (ThinkingLevel::Low, 1),
                (ThinkingLevel::Medium, 2),
                (ThinkingLevel::High, 4),
                (ThinkingLevel::XHigh, 16),
                (ThinkingLevel::Max, 32),
            ]
            .into_iter()
            .filter(|(_, bit)| mask & bit != 0)
            .map(|(level, _)| level)
            .collect()
        });
        Self {
            context_window_tokens: entry.0,
            max_output_tokens: entry.1,
            supports_reasoning: entry.2,
            reasoning_levels,
            default_reasoning_level: None,
            supports_vision: entry.4,
            // A model's ability to reason does not prove support for a
            // particular transport parameter on a third-party endpoint.
            supports_reasoning_effort: None,
        }
    }
}

#[derive(Deserialize)]
struct Snapshot {
    providers: HashMap<String, HashMap<String, Facts>>,
    endpoints: HashMap<String, Vec<String>>,
    generic: HashMap<String, Facts>,
}

static SNAPSHOT: OnceLock<Option<Snapshot>> = OnceLock::new();

fn snapshot() -> Option<&'static Snapshot> {
    SNAPSHOT
        .get_or_init(
            || match serde_json::from_str(include_str!("model_catalog/snapshot.json")) {
                Ok(value) => Some(value),
                Err(error) => {
                    tracing::warn!(%error, "embedded model catalog could not be decoded");
                    None
                }
            },
        )
        .as_ref()
}

fn service_ids<'a>(catalog: &'a Snapshot, raw_url: &str) -> Option<&'a [String]> {
    let url = reqwest::Url::parse(raw_url).ok()?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let host = url.host_str()?;
    let path = url.path().trim_end_matches('/');
    let mut candidate = String::with_capacity(host.len() + path.len());
    candidate.push_str(host);
    candidate.push_str(path);
    loop {
        if let Some(ids) = catalog.endpoints.get(&candidate) {
            return Some(ids);
        }
        let last = candidate.rfind('/')?;
        candidate.truncate(last);
    }
}

/// Returns offline settings defaults for the exact wire ID if identified.
/// An identified provider does not fall through to unrelated provider records.
/// Unknown/custom routes use an exact-ID conservative shared entry, never a
/// prefix/substring match. It does not alter the wire ID or make a network call.
pub fn catalog_model_metadata(api_base: &str, model_id: &str) -> Option<ProviderModelMetadata> {
    let snapshot = snapshot()?;
    let facts = if let Some(providers) = service_ids(snapshot, api_base) {
        providers
            .iter()
            .filter_map(|provider| snapshot.providers.get(provider)?.get(model_id))
            .copied()
            .reduce(Facts::shared)?
    } else {
        *snapshot.generic.get(model_id)?
    };
    Some(facts.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_catalog_has_broad_text_model_coverage() {
        let catalog = snapshot().expect("valid checked-in models.dev snapshot");
        assert!(catalog.providers.len() >= 300);
        assert!(catalog.generic.len() >= 3500);
        assert!(catalog.providers.values().map(HashMap::len).sum::<usize>() >= 9000);
        for (model, expected) in [
            ("gpt-5.4", 400_000),
            ("claude-sonnet-4-6", 200_000),
            ("gemini-3-flash-preview", 256_000),
        ] {
            let metadata = catalog_model_metadata("http://127.0.0.1:12345/v1", model).unwrap();
            assert_eq!(metadata.context_window_tokens, Some(expected), "{model}");
            assert!(metadata.max_output_tokens.is_some());
        }
    }

    #[test]
    fn known_service_uses_its_limits_generic_is_conservative_and_never_fuzzy() {
        let official =
            catalog_model_metadata("https://api.deepseek.com/v1/", "deepseek-flash").unwrap();
        let generic = catalog_model_metadata("http://127.0.0.1:8080/v1", "deepseek-flash").unwrap();
        assert_eq!(official.context_window_tokens, Some(1_048_576));
        assert_eq!(official.max_output_tokens, Some(393_216));
        assert_eq!(generic.context_window_tokens, Some(1_000_000));
        assert_eq!(generic.max_output_tokens, Some(65_536));
        assert_eq!(
            generic.reasoning_levels,
            Some(vec![
                ThinkingLevel::Low,
                ThinkingLevel::High,
                ThinkingLevel::Max
            ])
        );
        for model in [
            "group/fast-deepseek-flash",
            "deepseek-flash-unlisted",
            "Deepseek-flash",
        ] {
            assert!(catalog_model_metadata("http://127.0.0.1:8080/v1", model).is_none());
        }
        assert!(catalog_model_metadata("https://api.deepseek.com/v1", "gpt-5.4").is_none());
        assert_eq!(
            catalog_model_metadata("https://api.deepseek.com.example.test/v1", "deepseek-flash"),
            Some(generic),
        );
    }

    #[test]
    fn known_routes_distinguish_path_segments_and_unsupported_levels_are_not_invented() {
        let catalog = snapshot().unwrap();
        assert_eq!(
            service_ids(catalog, "https://api.z.ai/api/coding/paas/v4/").unwrap(),
            &["zai-coding-plan"]
        );
        assert!(service_ids(catalog, "https://api.z.ai/api/coding/paas/v40").is_none());
        let gpt = catalog_model_metadata("https://api.openai.com/v1", "gpt-5.4").unwrap();
        assert_eq!(
            gpt.reasoning_levels,
            Some(vec![
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
                ThinkingLevel::XHigh,
            ])
        );
        assert_eq!(gpt.supports_reasoning_effort, None);
        let flash = catalog_model_metadata(
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "gemini-3-flash-preview",
        )
        .unwrap();
        assert_eq!(
            flash.reasoning_levels,
            Some(vec![
                ThinkingLevel::Minimal,
                ThinkingLevel::Low,
                ThinkingLevel::Medium,
                ThinkingLevel::High,
            ])
        );
        let deepseek =
            catalog_model_metadata("https://api.deepseek.com/v1", "deepseek-flash").unwrap();
        assert_eq!(
            deepseek.reasoning_levels,
            Some(vec![
                ThinkingLevel::Low,
                ThinkingLevel::High,
                ThinkingLevel::Max,
            ])
        );
        assert_eq!(deepseek.default_reasoning_level, None);
    }
}
