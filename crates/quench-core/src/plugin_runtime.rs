//! Plugin Runtime Platform: plugin-contributed commands, custom themes, work-panel views,
//! resident background services, explicit consent grants, and an in-process message bus.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::sync::broadcast;

use crate::error::CoreError;

const CONSENTS_FILE: &str = "plugin_consents.json";

/// Capability permission scope that a plugin must obtain user consent for before using.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginConsentScope {
    /// Read/write files inside the active workspace.
    Filesystem,
    /// Make outbound HTTP/WebSocket network requests.
    Network,
    /// Emit native OS desktop notifications.
    Notifications,
    /// Spawn local background service processes.
    Service,
}

/// One command contributed by a plugin to Quench's global command palette.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginCommandSpec {
    /// Stable command id (`<plugin>:<id>`).
    pub id: String,
    /// Display label shown in the palette.
    pub title: String,
    /// Optional slash trigger (e.g. `/analytics`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slash: Option<String>,
    /// Optional prompt template dispatched when invoked.
    #[serde(default)]
    pub prompt_template: String,
}

/// Optional theme palette contributed by a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginThemeSpec {
    /// Theme slug id.
    pub id: String,
    /// Human-readable theme name.
    pub name: String,
    /// `"dark"` or `"light"` base polarity.
    #[serde(default = "default_dark")]
    pub appearance: String,
    /// Hex background canvas (`#RRGGBB`).
    pub canvas_hex: String,
    /// Hex sidebar surface (`#RRGGBB`).
    pub sidebar_hex: String,
    /// Hex accent color (`#RRGGBB`).
    pub accent_hex: String,
}

fn default_dark() -> String {
    "dark".to_string()
}

/// One work-panel view contributed by a plugin (rendered inside the right Work Panel).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginWorkPanelViewSpec {
    /// Stable view id.
    pub id: String,
    /// Tab title.
    pub title: String,
    /// Local HTML entry file relative to the plugin directory.
    pub entry_html: String,
}

/// One resident background service process declared by a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginServiceSpec {
    /// Service id unique within the plugin.
    pub id: String,
    /// Executable program to run.
    pub command: String,
    /// Command arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// Optional environment variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// Extended runtime manifest fields parsed from `plugin.json` (all optional).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginRuntimeExtensions {
    /// Palette / slash commands contributed by this plugin.
    #[serde(default)]
    pub commands: Vec<PluginCommandSpec>,
    /// Themes contributed by this plugin.
    #[serde(default)]
    pub themes: Vec<PluginThemeSpec>,
    /// Right-drawer Work Panel views contributed by this plugin.
    #[serde(default)]
    pub work_panel_views: Vec<PluginWorkPanelViewSpec>,
    /// Background services declared by this plugin.
    #[serde(default)]
    pub services: Vec<PluginServiceSpec>,
    /// Consent scopes requested by this plugin.
    #[serde(default)]
    pub requested_consents: Vec<PluginConsentScope>,
}

/// Persisted per-plugin consent grant store (`<data_root>/plugin_consents.json`).
#[derive(Debug, Clone)]
pub struct PluginConsentStore {
    path: PathBuf,
}

impl PluginConsentStore {
    /// Opens the consent store rooted at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self {
            path: root.into().join(CONSENTS_FILE),
        }
    }

    /// Opens the default consent store inside Quench's data directory.
    pub fn default_location() -> Result<Self, CoreError> {
        Ok(Self::open(crate::paths::data_root()?))
    }

    /// Loads all granted scopes keyed by plugin id.
    pub fn load_all(&self) -> Result<BTreeMap<String, BTreeSet<PluginConsentScope>>, CoreError> {
        let raw = match std::fs::read_to_string(&self.path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(e) => {
                return Err(CoreError::Config(format!(
                    "failed to read plugin consents `{}`: {e}",
                    self.path.display()
                )));
            }
        };
        if raw.trim().is_empty() {
            return Ok(BTreeMap::new());
        }
        serde_json::from_str(&raw)
            .map_err(|e| CoreError::Config(format!("failed to parse plugin consents: {e}")))
    }

    /// Checks whether `plugin_id` has been granted `scope`.
    pub fn is_granted(&self, plugin_id: &str, scope: PluginConsentScope) -> bool {
        self.load_all()
            .ok()
            .and_then(|map| map.get(plugin_id).map(|set| set.contains(&scope)))
            .unwrap_or(false)
    }

    /// Grants or revokes `scope` for `plugin_id` atomically.
    pub fn set_grant(
        &self,
        plugin_id: &str,
        scope: PluginConsentScope,
        granted: bool,
    ) -> Result<(), CoreError> {
        let mut all = self.load_all()?;
        let entry = all.entry(plugin_id.to_string()).or_default();
        if granted {
            entry.insert(scope);
        } else {
            entry.remove(&scope);
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                CoreError::Config(format!("failed to create `{}`: {e}", parent.display()))
            })?;
        }
        let json = serde_json::to_string_pretty(&all)
            .map_err(|e| CoreError::Config(format!("failed to serialize plugin consents: {e}")))?;
        std::fs::write(&self.path, format!("{json}\n")).map_err(|e| {
            CoreError::Config(format!(
                "failed to write plugin consents `{}`: {e}",
                self.path.display()
            ))
        })
    }
}

/// One message published on the in-process [`PluginMessageBus`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginBusMessage {
    /// Sender plugin id (or `"host"`).
    pub source_plugin: String,
    /// Topic string (e.g. `"workspace.changed"`, `"voice.transcript"`).
    pub topic: String,
    /// Arbitrary JSON payload.
    pub payload: serde_json::Value,
    /// Epoch milliseconds when published.
    pub timestamp_ms: u64,
}

/// Broadcast pub/sub message bus connecting plugins and the Quench host.
#[derive(Debug, Clone)]
pub struct PluginMessageBus {
    tx: broadcast::Sender<PluginBusMessage>,
}

impl Default for PluginMessageBus {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginMessageBus {
    /// Creates a new message bus with capacity for 256 queued events.
    pub fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self { tx }
    }

    /// Publishes one event to every active subscriber.
    pub fn publish(
        &self,
        source_plugin: impl Into<String>,
        topic: impl Into<String>,
        payload: serde_json::Value,
    ) -> usize {
        self.tx
            .send(PluginBusMessage {
                source_plugin: source_plugin.into(),
                topic: topic.into(),
                payload,
                timestamp_ms: crate::scheduler::now_epoch_ms(),
            })
            .unwrap_or(0)
    }

    /// Opens a receiver stream subscribed to bus events.
    pub fn subscribe(&self) -> broadcast::Receiver<PluginBusMessage> {
        self.tx.subscribe()
    }
}

/// Live status of one managed resident plugin background service.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginServiceStatus {
    /// Composite key `<plugin_id>:<service_id>`.
    pub key: String,
    /// Running flag.
    pub running: bool,
    /// OS process id when running.
    pub pid: Option<u32>,
}

/// Manages resident background service processes spawned by consented plugins.
#[derive(Default)]
pub struct PluginServiceManager {
    children: Arc<Mutex<HashMap<String, tokio::process::Child>>>,
}

impl PluginServiceManager {
    /// Starts a declared plugin service (requires prior [`PluginConsentScope::Service`] grant).
    pub fn start_service(
        &self,
        plugin_id: &str,
        spec: &PluginServiceSpec,
        working_dir: &Path,
        consents: &PluginConsentStore,
    ) -> Result<PluginServiceStatus, CoreError> {
        if !consents.is_granted(plugin_id, PluginConsentScope::Service) {
            return Err(CoreError::Config(format!(
                "plugin `{plugin_id}` lacks user consent for `service` background execution"
            )));
        }
        let key = format!("{plugin_id}:{}", spec.id);
        let mut cmd = Command::new(&spec.command);
        cmd.args(&spec.args)
            .current_dir(working_dir)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for (k, v) in &spec.env {
            cmd.env(k, v);
        }
        let child = cmd.spawn().map_err(|e| {
            CoreError::Config(format!(
                "failed to start plugin service `{key}` (`{}`): {e}",
                spec.command
            ))
        })?;
        let pid = child.id();
        if let Ok(mut guard) = self.children.lock() {
            if let Some(mut old) = guard.remove(&key) {
                let _ = old.start_kill();
            }
            guard.insert(key.clone(), child);
        }
        Ok(PluginServiceStatus {
            key,
            running: true,
            pid,
        })
    }

    /// Stops one running plugin service by `<plugin_id>:<service_id>`.
    pub fn stop_service(&self, key: &str) -> bool {
        if let Ok(mut guard) = self.children.lock()
            && let Some(mut child) = guard.remove(key)
        {
            let _ = child.start_kill();
            return true;
        }
        false
    }

    /// Lists all tracked plugin services and whether each is still alive.
    pub fn list_services(&self) -> Vec<PluginServiceStatus> {
        let Ok(mut guard) = self.children.lock() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (key, child) in guard.iter_mut() {
            let running = child.try_wait().ok().flatten().is_none();
            out.push(PluginServiceStatus {
                key: key.clone(),
                running,
                pid: if running { child.id() } else { None },
            });
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        out
    }

    /// Stops every resident plugin service cleanly.
    pub fn stop_all(&self) {
        if let Ok(mut guard) = self.children.lock() {
            for (_, mut child) in guard.drain() {
                let _ = child.start_kill();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_store_and_message_bus_work_end_to_end() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginConsentStore::open(dir.path());
        assert!(!store.is_granted("demo", PluginConsentScope::Network));
        store
            .set_grant("demo", PluginConsentScope::Network, true)
            .unwrap();
        assert!(store.is_granted("demo", PluginConsentScope::Network));
        store
            .set_grant("demo", PluginConsentScope::Network, false)
            .unwrap();
        assert!(!store.is_granted("demo", PluginConsentScope::Network));

        let bus = PluginMessageBus::new();
        let mut rx = bus.subscribe();
        let delivered = bus.publish("demo", "workspace.saved", serde_json::json!({"ok": true}));
        assert_eq!(delivered, 1);
        let msg = rx.try_recv().unwrap();
        assert_eq!(msg.source_plugin, "demo");
        assert_eq!(msg.topic, "workspace.saved");
    }

    #[test]
    fn service_manager_blocks_without_service_consent() {
        let dir = tempfile::tempdir().unwrap();
        let store = PluginConsentStore::open(dir.path());
        let mgr = PluginServiceManager::default();
        let spec = PluginServiceSpec {
            id: "bg".into(),
            command: "echo".into(),
            args: vec!["hi".into()],
            env: BTreeMap::new(),
        };
        assert!(
            mgr.start_service("untrusted", &spec, dir.path(), &store)
                .is_err()
        );
    }
}
