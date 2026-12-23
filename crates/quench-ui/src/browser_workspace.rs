//! Device-local browser UI snapshots. Never part of exported/synced settings or model context.
use crate::state::{BrowserTabState, MAX_BROWSER_TABS, WorkDrawerTab};
use quench_core::SessionId;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};
const FILE: &str = "session-browser-v1.json";
const LIMIT: u64 = 8 * 1024 * 1024;
const CAP: usize = 128;

use quench_core::browser_metadata::restorable_address as durable_url;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub tabs: Vec<(Option<String>, f64)>,
    pub active: usize,
    pub drawer: WorkDrawerTab,
    /// Singleton tools open in the right dock, in user-selected order. Missing in old snapshots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_tools: Vec<WorkDrawerTab>,
}
impl Snapshot {
    pub fn capture(
        tabs: &[BrowserTabState],
        active: u64,
        drawer: WorkDrawerTab,
        open_tools: &[WorkDrawerTab],
    ) -> Self {
        Self {
            active: tabs.iter().position(|t| t.id == active).unwrap_or(0),
            drawer,
            open_tools: open_tools.to_vec(),
            tabs: tabs
                .iter()
                .take(MAX_BROWSER_TABS)
                .map(|t| {
                    (
                        t.url.as_deref().and_then(durable_url),
                        t.zoom.clamp(0.5, 2.0),
                    )
                })
                .collect(),
        }
    }
    fn empty(&self) -> bool {
        self.drawer == WorkDrawerTab::Home
            && self.open_tools.is_empty()
            && self.tabs.as_slice() == [(None, 1.)]
    }
}
/// Bounded, owner-keyed launch metadata; loaded before starting the GUI event loop.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Archive {
    entries: Vec<(String, Snapshot)>,
}
impl Archive {
    /// Read a bounded snapshot; an old unowned/global state is never adopted by a new session.
    pub fn load(root: &Path) -> Self {
        let read = || -> Option<Self> {
            let path = root.join(FILE);
            let m = fs::symlink_metadata(&path).ok()?;
            if !m.is_file() || m.len() > LIMIT {
                return None;
            }
            let mut bytes = Vec::new();
            fs::File::open(path)
                .ok()?
                .take(LIMIT + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() as u64 > LIMIT {
                return None;
            }
            let raw: Self = serde_json::from_slice(&bytes).ok()?;
            let mut out = Self::default();
            for (id, mut snap) in raw
                .entries
                .into_iter()
                .rev()
                .take(CAP)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                let Ok(owner) = SessionId::new(id) else {
                    continue;
                };
                if snap.tabs.is_empty()
                    || snap.tabs.len() > MAX_BROWSER_TABS
                    || snap.active >= snap.tabs.len()
                {
                    continue;
                }
                // Older snapshots only remember the active tool. Ignore launcher entries and duplicates.
                let mut tools = Vec::new();
                for tab in snap
                    .open_tools
                    .drain(..)
                    .chain(std::iter::once(snap.drawer))
                {
                    if tab != WorkDrawerTab::Home && !tools.contains(&tab) {
                        tools.push(tab);
                    }
                }
                snap.open_tools = tools;
                for (u, z) in &mut snap.tabs {
                    *u = u.as_deref().and_then(durable_url);
                    *z = z.clamp(0.5, 2.0);
                }
                out.set(&owner, Some(snap));
            }
            Some(out)
        };
        read().unwrap_or_default()
    }
    pub(crate) fn protected_ids(&self) -> Vec<SessionId> {
        self.entries
            .iter()
            .filter_map(|(id, _)| SessionId::new(id.clone()).ok())
            .collect()
    }
    pub(crate) fn get(&self, id: &SessionId) -> Option<&Snapshot> {
        self.entries
            .iter()
            .find(|(key, _)| key == id.as_str())
            .map(|(_, v)| v)
    }
    pub(crate) fn set(&mut self, id: &SessionId, snap: Option<Snapshot>) -> bool {
        let snap = snap.filter(|s| !s.empty());
        if self.get(id) == snap.as_ref() {
            return false;
        }
        self.entries.retain(|(key, _)| key != id.as_str());
        if let Some(s) = snap {
            if self.entries.len() >= CAP {
                self.entries.remove(0);
            }
            self.entries.push((id.as_str().into(), s));
        }
        true
    }
    pub(crate) fn save(&self, root: &Path) -> io::Result<()> {
        crate::window_placement::replace_local(root, FILE, &serde_json::to_vec(self)?)
    }
}

/// The omnibox is one native text input. Never let its focus-preservation behavior
/// bypass an owner change. Keep unfinished edits in RAM, keyed by conversation and tab.
pub(crate) fn switch_address_draft(
    drafts: &mut std::collections::HashMap<(SessionId, u64), String>,
    previous: Option<(SessionId, u64)>,
    next: Option<&(SessionId, u64)>,
    text: &str,
    baseline: &str,
    next_url: &str,
) -> String {
    if let Some(old) = previous
        && Some(&old) != next
    {
        if text == baseline {
            drafts.remove(&old);
        } else {
            drafts.insert(old, text.to_owned());
        }
    }
    next.and_then(|k| drafts.remove(k))
        .unwrap_or_else(|| next_url.to_owned())
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bridge::BridgeEvent, state::WorkbenchState, window_placement::Tracker};
    use quench_core::SessionMeta;
    #[test]
    fn browser_workspace_unsent_omnibox_drafts_never_cross_session_boundaries() {
        let a = (SessionId::new("a").unwrap(), 1);
        let b = (SessionId::new("b").unwrap(), 2);
        let mut d = Default::default();
        assert_eq!(
            switch_address_draft(
                &mut d,
                Some(a.clone()),
                Some(&b),
                "unfinished A",
                "https://a.test",
                ""
            ),
            ""
        );
        assert_eq!(
            switch_address_draft(
                &mut d,
                Some(b.clone()),
                Some(&a),
                "unfinished B",
                "",
                "https://a.test"
            ),
            "unfinished A"
        );
        assert_eq!(
            switch_address_draft(
                &mut d,
                Some(a.clone()),
                Some(&b),
                "https://a.test",
                "https://a.test",
                ""
            ),
            "unfinished B"
        );
        assert!(!d.contains_key(&a));
    }
    fn fixture() -> (WorkbenchState, SessionId, SessionId) {
        let a = SessionId::new("a").unwrap();
        let b = SessionId::new("b").unwrap();
        let mut wb = WorkbenchState::new("same-project", "test");
        wb.sessions = [&a, &b]
            .into_iter()
            .map(|id| SessionMeta::new(id.clone(), "Same title", "same-project", "test"))
            .collect();
        (wb, a, b)
    }
    #[test]
    fn open_tools_restore_per_session_even_on_launcher_and_read_old_snapshots() {
        use WorkDrawerTab::{Browser, Files, Home, Review};
        let dir = tempfile::tempdir().unwrap();
        let (mut w, a, b) = fixture();
        w.select_session(&a);
        w.open_drawer(Files);
        w.open_drawer(Review);
        w.move_drawer_tab(Review, -1);
        w.set_drawer_tab(Home);
        let mut archive = Archive::default();
        archive.set(&a, Some(w.browser_snapshot()));
        archive.save(dir.path()).unwrap();
        w.select_session(&b);
        assert!(w.drawer_tab_order.is_empty());
        w.open_drawer(Browser);
        w.select_session(&a);
        assert_eq!(w.drawer_tab_order, [Review, Files]);
        assert_eq!(w.drawer_tab, Home);
        let (mut cold, owner, other) = fixture();
        cold.browser_archive = Archive::load(dir.path());
        cold.select_session(&owner);
        assert_eq!(cold.drawer_tab_order, [Review, Files]);
        assert_eq!(cold.drawer_tab, Home);
        cold.select_session(&other);
        assert!(cold.drawer_tab_order.is_empty());
        let old = serde_json::json!({"entries":[["a",{"tabs":[[null,1.0]],"active":0,"drawer":"Browser"}]]});
        fs::write(dir.path().join(FILE), serde_json::to_vec(&old).unwrap()).unwrap();
        let snap = Archive::load(dir.path());
        assert_eq!(snap.get(&owner).unwrap().open_tools, [Browser]);
    }

    fn receive(w: &mut WorkbenchState, owner: &SessionId, epoch: u64, event: BridgeEvent) {
        w.apply_bridge_event(BridgeEvent::BrowserScoped {
            owner: Some(owner.clone()),
            epoch,
            event: Box::new(event),
        });
    }
    fn navigated(id: u64, url: &str) -> BridgeEvent {
        BridgeEvent::BrowserState {
            tab_id: id,
            address: Some(url.into()),
            can_go_back: true,
            can_go_forward: false,
        }
    }
    #[test]
    fn browser_workspace_isolates_same_project_tabs_drawer_and_late_events() {
        let (mut w, a, b) = fixture();
        w.select_session(&a);
        let epoch = w.browser_epoch;
        let a1 = w.active_browser_tab_id;
        w.open_drawer(WorkDrawerTab::Browser);
        let a2 = w.open_browser_tab(true).unwrap();
        receive(
            &mut w,
            &a,
            epoch,
            navigated(a2, "https://one.test/article?q=fixture#notes"),
        );
        w.set_active_browser_zoom(1.35);
        receive(&mut w, &a, epoch, BridgeEvent::BrowserStarted { hwnd: 77 });
        assert!(w.has_browser_work(&a));
        w.select_session(&b);
        let b1 = w.active_browser_tab_id;
        assert_ne!(a1, b1);
        assert_ne!(a2, b1);
        assert!(w.active_browser_tab().unwrap().is_blank());
        assert_eq!(w.browser_tabs.len(), 1);
        assert_eq!(w.drawer_tab, WorkDrawerTab::Home);
        assert_eq!(w.browser_host_hwnd, 0);
        let wrong = [
            navigated(a2, "https://late.test"),
            BridgeEvent::BrowserStarted { hwnd: 77 },
            BridgeEvent::BrowserReveal,
        ];
        for event in wrong {
            receive(&mut w, &a, epoch, event);
        }
        assert!(!w.drawer_open);
        assert!(w.browser_current.is_none());
        assert_eq!(w.browser_host_hwnd, 0);
        w.open_drawer(WorkDrawerTab::Files);
        w.select_session(&a);
        let current = w.browser_epoch;
        assert_ne!(current, epoch);
        assert_eq!(w.drawer_tab, WorkDrawerTab::Browser);
        assert_eq!(w.active_browser_tab_id, a2);
        receive(&mut w, &a, epoch, navigated(a2, "https://stale.test"));
        assert_eq!(
            w.browser_current.as_deref(),
            Some("https://one.test/article?q=fixture#notes")
        );
        assert_eq!(w.browser_zoom, 1.35);
        w.close_browser_tab(a2);
        w.select_session(&b);
        assert_eq!(w.active_browser_tab_id, b1);
        assert_eq!(w.drawer_tab, WorkDrawerTab::Files);
        w.select_session(&a);
        assert_eq!(w.active_browser_tab_id, a1);
        assert!(w.browser_current.is_none());
    }
    #[test]
    fn browser_workspace_cold_restore_and_delete_use_only_owner_metadata() {
        let d = tempfile::tempdir().unwrap();
        let (mut w, a, b) = fixture();
        w.select_session(&a);
        w.open_drawer(WorkDrawerTab::Browser);
        let epoch = w.browser_epoch;
        let first = w.active_browser_tab_id;
        receive(
            &mut w,
            &a,
            epoch,
            navigated(first, "https://docs.test/guide?page=2#intro"),
        );
        w.set_active_browser_zoom(1.4);
        let second = w.open_browser_tab(true).unwrap();
        receive(
            &mut w,
            &a,
            epoch,
            navigated(
                second,
                "https://private.test/callback?access_token=never-write",
            ),
        );
        w.select_browser_tab(first);
        let writer = Tracker::start(d.path().into(), true).unwrap();
        writer.browser(a.clone(), Some(w.browser_snapshot()));
        drop(writer);
        let raw = fs::read_to_string(d.path().join(FILE)).unwrap();
        assert!(!raw.contains("never-write"));
        let (mut cold, _, _) = fixture();
        cold.browser_archive = Archive::load(d.path());
        cold.select_session(&b);
        assert!(cold.active_browser_tab().unwrap().is_blank());
        cold.select_session(&a);
        assert_eq!(cold.browser_tabs.len(), 2);
        assert!(cold.browser_tabs[1].is_blank());
        assert_eq!(
            cold.browser_current.as_deref(),
            Some("https://docs.test/guide?page=2#intro")
        );
        assert_eq!(cold.browser_zoom, 1.4);
        assert!(!cold.browser_can_go_back);
        assert_eq!(cold.browser_host_hwnd, 0);
        assert_eq!(cold.drawer_tab, WorkDrawerTab::Browser);
        let writer = Tracker::start(d.path().into(), true).unwrap();
        writer.browser(a.clone(), None);
        drop(writer);
        assert!(Archive::load(d.path()).get(&a).is_none());
        cold.apply_bridge_event(BridgeEvent::SessionDeleted {
            session_id: a.clone(),
        });
        assert!(!cold.has_browser_work(&a));
        assert_eq!(cold.active_session_id.as_ref(), Some(&b));
    }
    #[test]
    fn browser_workspace_rejects_sensitive_and_ephemeral_restart_urls() {
        for address in [
            "about:blank",
            "file:///tmp/preview",
            "https://a:b@docs.test/",
            "https://docs.test/?signature=x",
            "https://docs.test/#access_token=x",
            "http://127.1/temp",
            "http://[::1]:1234/",
            "http://localhost:6789/p",
        ] {
            assert!(durable_url(address).is_none(), "{address}");
        }
        assert_eq!(
            durable_url("https://docs.test/search?q=webview&page=2#intro").as_deref(),
            Some("https://docs.test/search?q=webview&page=2#intro")
        );
    }
}
