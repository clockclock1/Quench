//! Device-local browser UI snapshots. Never part of exported/synced settings or model context.
use crate::state::{BrowserTabState, DockTab, MAX_BROWSER_TABS, MAX_PREVIEW_TABS, WorkDrawerTab};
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

#[cfg(test)]
use quench_core::browser_metadata::restorable_address as durable_url;
use quench_core::browser_metadata::{
    restorable_archive_address as archive_address, restorable_workspace_address,
};
// Use page positions in durable metadata; native page IDs are newly allocated
// on each launch and must never be applied to another session's WebView.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum SavedDockTab {
    Tool(WorkDrawerTab),
    Page(usize),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    pub tabs: Vec<(Option<String>, f64)>,
    pub active: usize,
    pub drawer: WorkDrawerTab,
    /// Old archives rely on settings; new ones remember pane visibility independently.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawer_open: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawer_width_ratio: Option<f32>,
    /// A previously nonblank page was intentionally not saved (no raw address/title).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_tabs: Vec<usize>,
    /// Singleton tools open in the right dock, in user-selected order. Missing in old snapshots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_tools: Vec<WorkDrawerTab>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dock_order: Option<Vec<SavedDockTab>>,
    /// Relative file paths currently open as preview tabs in the Files drawer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preview_tabs: Vec<String>,
    /// Active preview tab path within [`Self::preview_tabs`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_preview: Option<String>,
}

/// Validates a workspace-relative preview path before saving or restoring it.
pub(crate) fn sanitize_preview_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
    {
        return None;
    }
    let normalized = trimmed.replace('\\', "/");
    if normalized.len() >= 2
        && normalized.as_bytes()[1] == b':'
        && normalized.as_bytes()[0].is_ascii_alphabetic()
    {
        return None;
    }
    if normalized
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    Some(normalized)
}

impl Snapshot {
    pub fn capture(
        tabs: &[BrowserTabState],
        active: u64,
        drawer: WorkDrawerTab,
        order: &[DockTab],
        drawer_open: bool,
        drawer_width_ratio: Option<f32>,
    ) -> Self {
        Self {
            active: tabs.iter().position(|t| t.id == active).unwrap_or(0),
            drawer,
            drawer_open: Some(drawer_open),
            drawer_width_ratio: drawer_width_ratio
                .filter(|r| r.is_finite())
                .map(|r| r.clamp(0.15, 0.85)),
            blocked_tabs: tabs
                .iter()
                .take(MAX_BROWSER_TABS)
                .enumerate()
                .filter_map(|(i, t)| {
                    (t.restore_blocked
                        || t.url.as_deref().is_some_and(|url| {
                            url != "about:blank" && archive_address(url).is_none()
                        }))
                    .then_some(i)
                })
                .collect(),
            // Preserve the coarse list for earlier app versions.
            open_tools: order.iter().fold(Vec::new(), |mut tools, entry| {
                let tool = match entry {
                    DockTab::Page(_) => WorkDrawerTab::Browser,
                    DockTab::Tool(t) => *t,
                };
                if tool != WorkDrawerTab::Home && !tools.contains(&tool) {
                    tools.push(tool)
                };
                tools
            }),
            dock_order: Some(
                order
                    .iter()
                    .filter_map(|entry| match entry {
                        DockTab::Page(id) => tabs
                            .iter()
                            .position(|t| t.id == *id)
                            .map(SavedDockTab::Page),
                        DockTab::Tool(WorkDrawerTab::Home | WorkDrawerTab::Browser) => None,
                        DockTab::Tool(tool) => Some(SavedDockTab::Tool(*tool)),
                    })
                    .collect(),
            ),
            preview_tabs: Vec::new(),
            active_preview: None,
            tabs: tabs
                .iter()
                .take(MAX_BROWSER_TABS)
                .map(|t| {
                    (
                        t.url.as_deref().and_then(archive_address),
                        if t.zoom.is_finite() {
                            t.zoom.clamp(0.5, 2.0)
                        } else {
                            1.0
                        },
                    )
                })
                .collect(),
        }
    }

    /// Attaches sanitized workspace-relative file preview tabs to this snapshot.
    pub fn with_previews(mut self, preview_tabs: &[String], active_preview: Option<&str>) -> Self {
        let mut clean_previews = Vec::new();
        for path in preview_tabs {
            if clean_previews.len() >= MAX_PREVIEW_TABS {
                break;
            }
            if let Some(clean) = sanitize_preview_path(path)
                && !clean_previews.contains(&clean)
            {
                clean_previews.push(clean);
            }
        }
        self.active_preview = active_preview
            .and_then(sanitize_preview_path)
            .filter(|p| clean_previews.contains(p));
        self.preview_tabs = clean_previews;
        self
    }
    /// Filesystem-dependent checks run on the archive writer, not per GPUI frame.
    /// Revalidate again against the selected owner's current workspace before restoring a page.
    pub(crate) fn validate_workspace(&mut self, workspace: Option<&Path>) {
        for (i, (address, _)) in self.tabs.iter_mut().enumerate() {
            if let Some(raw) = address.take() {
                *address = restorable_workspace_address(&raw, workspace);
                if address.is_none() && !self.blocked_tabs.contains(&i) {
                    self.blocked_tabs.push(i);
                }
            }
        }
        self.blocked_tabs
            .retain(|i| *i < self.tabs.len() && self.tabs[*i].0.is_none());
        self.blocked_tabs.sort_unstable();
        self.blocked_tabs.dedup();
    }

    pub(crate) fn has_visible_page(&self, index: usize) -> bool {
        if let Some(order) = &self.dock_order {
            order.contains(&SavedDockTab::Page(index))
        } else {
            self.drawer == WorkDrawerTab::Browser
                || self.open_tools.contains(&WorkDrawerTab::Browser)
        }
    }

    pub(crate) fn restored_dock_order(&self, tabs: &[BrowserTabState]) -> Vec<DockTab> {
        let mut order = Vec::new();
        let mut add = |entry| {
            if !order.contains(&entry) {
                order.push(entry);
            }
        };
        if let Some(saved) = self.dock_order.as_ref() {
            for entry in saved {
                match *entry {
                    SavedDockTab::Page(index) => {
                        if let Some(page) = tabs.get(index) {
                            add(DockTab::Page(page.id));
                        }
                    }
                    SavedDockTab::Tool(WorkDrawerTab::Home | WorkDrawerTab::Browser) => (),
                    SavedDockTab::Tool(tool) => add(DockTab::Tool(tool)),
                }
            }
        } else {
            // In v0.15 the Browser singleton owned all page tabs. Expand it
            // in-place so surrounding tools retain their previous order.
            for tool in self
                .open_tools
                .iter()
                .copied()
                .chain(std::iter::once(self.drawer))
            {
                match tool {
                    WorkDrawerTab::Home => (),
                    WorkDrawerTab::Browser => {
                        for page in tabs {
                            add(DockTab::Page(page.id));
                        }
                    }
                    tool => add(DockTab::Tool(tool)),
                }
            }
            // Old versions could close the Browser singleton without closing
            // its pages. Keep actual work accessible, not its hidden blank seed.
            if !self.open_tools.contains(&WorkDrawerTab::Browser)
                && self.drawer != WorkDrawerTab::Browser
                && (tabs.len() > 1 || tabs.iter().any(|page| !page.is_blank()))
            {
                for page in tabs {
                    add(DockTab::Page(page.id));
                }
            }
        }
        order
    }

    fn empty(&self) -> bool {
        self.drawer == WorkDrawerTab::Home
            && self.open_tools.is_empty()
            && self.tabs.as_slice() == [(None, 1.)]
            && self.drawer_open != Some(true)
            && self.drawer_width_ratio.is_none()
            && self.preview_tabs.is_empty()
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
                for (i, (u, z)) in snap.tabs.iter_mut().enumerate() {
                    if let Some(old) = u.take() {
                        *u = archive_address(&old);
                        if u.is_none() && old != "about:blank" {
                            snap.blocked_tabs.push(i);
                        }
                    }
                    *z = if z.is_finite() {
                        z.clamp(0.5, 2.0)
                    } else {
                        1.0
                    };
                }
                snap.drawer_width_ratio = snap
                    .drawer_width_ratio
                    .filter(|r| r.is_finite())
                    .map(|r| r.clamp(0.15, 0.85));
                snap.blocked_tabs
                    .retain(|i| *i < snap.tabs.len() && snap.tabs[*i].0.is_none());
                snap.blocked_tabs.sort_unstable();
                snap.blocked_tabs.dedup();
                let mut clean_previews = Vec::new();
                for path in snap.preview_tabs.drain(..) {
                    if clean_previews.len() >= MAX_PREVIEW_TABS {
                        break;
                    }
                    if let Some(clean) = sanitize_preview_path(&path)
                        && !clean_previews.contains(&clean)
                    {
                        clean_previews.push(clean);
                    }
                }
                snap.preview_tabs = clean_previews;
                snap.active_preview = snap
                    .active_preview
                    .take()
                    .and_then(|p| sanitize_preview_path(&p))
                    .filter(|p| snap.preview_tabs.contains(p));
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
        w.move_dock_tab(DockTab::Tool(Review), -1);
        w.set_drawer_tab(Home);
        let mut archive = Archive::default();
        archive.set(&a, Some(w.browser_snapshot()));
        archive.save(dir.path()).unwrap();
        w.select_session(&b);
        assert!(w.drawer_tab_order.is_empty());
        w.open_drawer(Browser);
        w.select_session(&a);
        assert_eq!(w.drawer_tab_order, [Review, Files].map(DockTab::Tool));
        assert_eq!(w.drawer_tab, Home);
        let (mut cold, owner, other) = fixture();
        cold.browser_archive = Archive::load(dir.path());
        cold.select_session(&owner);
        assert_eq!(cold.drawer_tab_order, [Review, Files].map(DockTab::Tool));
        assert_eq!(cold.drawer_tab, Home);
        cold.select_session(&other);
        assert!(cold.drawer_tab_order.is_empty());
        let old = serde_json::json!({"entries":[["a",{"tabs":[[null,1.0]],"active":0,"drawer":"Browser"}]]});
        fs::write(dir.path().join(FILE), serde_json::to_vec(&old).unwrap()).unwrap();
        let snap = Archive::load(dir.path());
        assert_eq!(snap.get(&owner).unwrap().open_tools, [Browser]);
    }

    #[test]
    fn mixed_dock_restores_interleaved_pages_by_position_not_runtime_id() {
        use DockTab::{Page, Tool};
        use WorkDrawerTab::{Browser, Files, Home, Terminal};
        let dir = tempfile::tempdir().unwrap();
        let (mut w, owner, other) = fixture();
        w.select_session(&owner);
        w.open_drawer(Files);
        w.open_drawer(Browser);
        let p1 = w.active_browser_tab_id;
        w.open_drawer(Terminal);
        w.open_drawer(Browser);
        let p2 = w.open_browser_tab(true).unwrap();
        assert!(w.move_dock_tab(Page(p2), -3));
        assert_eq!(
            w.drawer_tab_order,
            [Page(p2), Tool(Files), Page(p1), Tool(Terminal)]
        );
        assert_eq!(w.active_dock_tab(), Some(Page(p2)));
        assert!(w.drawer_open);
        let mut archive = Archive::default();
        archive.set(&owner, Some(w.browser_snapshot()));
        archive.save(dir.path()).unwrap();
        w.select_session(&other);
        assert!(w.drawer_tab_order.is_empty());
        w.select_session(&owner);
        assert_eq!(
            w.drawer_tab_order,
            [Page(p2), Tool(Files), Page(p1), Tool(Terminal)]
        );
        let (mut cold, owner, other) = fixture();
        cold.browser_archive = Archive::load(dir.path());
        cold.select_session(&other); // allocate another page before cold restore
        cold.select_session(&owner);
        let first = cold.browser_tabs[0].id;
        let second = cold.browser_tabs[1].id;
        assert_ne!(second, p2);
        assert_eq!(
            cold.drawer_tab_order,
            [Page(second), Tool(Files), Page(first), Tool(Terminal)]
        );
        assert_eq!(cold.active_dock_tab(), Some(Page(second)));
        // Closing the selected page chooses its mixed neighbor (Files), not another webpage.
        cold.close_browser_tab(second).unwrap();
        assert_eq!(cold.active_dock_tab(), Some(Tool(Files)));
        cold.close_drawer_tab(Files);
        assert_eq!(cold.active_dock_tab(), Some(Page(first)));
        cold.close_browser_tab(first).unwrap();
        assert_eq!(cold.drawer_tab_order, [Tool(Terminal)]);
        assert_eq!(cold.active_dock_tab(), Some(Tool(Terminal)));
        assert!(cold.browser_tabs[0].is_blank()); // internal seed never appears in the strip
        cold.close_drawer_tab(Terminal);
        assert_eq!(cold.drawer_tab, Home);
        assert!(!cold.drawer_open && cold.drawer_tab_order.is_empty());
    }

    #[test]
    fn old_tool_group_expands_in_place_and_invalid_new_page_positions_are_ignored() {
        use DockTab::{Page, Tool};
        use WorkDrawerTab::{Files, Review};
        let dir = tempfile::tempdir().unwrap();
        let load = |value: serde_json::Value| {
            fs::write(dir.path().join(FILE), serde_json::to_vec(&value).unwrap()).unwrap();
            let (mut w, owner, _) = fixture();
            w.browser_archive = Archive::load(dir.path());
            w.select_session(&owner);
            w
        };
        let old = serde_json::json!({"entries":[["a",{"tabs":[[null,1.0],[null,1.0]],"active":1,"drawer":"Browser","open_tools":["Files","Browser","Review"]}]]});
        let w = load(old);
        assert_eq!(
            w.drawer_tab_order,
            [
                Tool(Files),
                Page(w.browser_tabs[0].id),
                Page(w.browser_tabs[1].id),
                Tool(Review)
            ]
        );
        assert_eq!(w.active_dock_tab(), Some(Page(w.browser_tabs[1].id)));
        let dirty = serde_json::json!({"entries":[["a",{"tabs":[[null,1.0]],"active":0,"drawer":"Files","dock_order":[{"Page":1000},{"Tool":"Home"},{"Tool":"Browser"},{"Tool":"Files"},{"Page":0},{"Page":0}]}]]});
        let w = load(dirty);
        assert_eq!(
            w.drawer_tab_order,
            [Tool(Files), Page(w.browser_tabs[0].id)]
        );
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
    fn browser_workspace_cold_restart_keeps_safe_job_url_and_workspace_file_without_initial_blank_overwrite()
     {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("workspace");
        let other_work = dir.path().join("other");
        fs::create_dir(&work).unwrap();
        fs::create_dir(&other_work).unwrap();
        let file = work.join("preview 100%.html");
        fs::write(&file, "<title>fixture</title>").unwrap();
        let outsider = other_work.join("outside.html");
        fs::write(&outsider, "outside").unwrap();
        let local = quench_core::browser::path_to_file_url(&file).unwrap();
        let outside = quench_core::browser::path_to_file_url(&outsider).unwrap();
        let job = "https://example.test/job?jobId=342653&pageSource=5011";
        let (mut wb, a, b) = fixture();
        wb.sessions
            .iter_mut()
            .find(|m| m.id == a)
            .unwrap()
            .workspace = work.clone();
        wb.sessions
            .iter_mut()
            .find(|m| m.id == b)
            .unwrap()
            .workspace = other_work.clone();
        wb.select_session(&a);
        wb.open_drawer(WorkDrawerTab::Browser);
        let first = wb.active_browser_tab_id;
        wb.apply_bridge_event(navigated(first, job));
        wb.set_active_browser_zoom(1.25);
        let second = wb.open_browser_tab(true).unwrap();
        wb.apply_bridge_event(navigated(second, &local));
        wb.set_active_browser_zoom(1.5);
        let third = wb.open_browser_tab(true).unwrap();
        wb.apply_bridge_event(navigated(
            third,
            "https://test.invalid/oauth/callback?access_token=never-write",
        ));
        let fourth = wb.open_browser_tab(true).unwrap();
        wb.apply_bridge_event(navigated(fourth, &outside));
        wb.select_browser_tab(second);
        wb.set_drawer_width_for_viewport(550., 1100.);
        wb.apply_bridge_event(BridgeEvent::BrowserTitle {
            tab_id: second,
            title: "private title never-write".into(),
        });
        let writer = Tracker::start(dir.path().into(), true).unwrap();
        writer.browser_scoped(a.clone(), Some(wb.browser_snapshot()), Some(work.clone()));
        writer.viewed_session(Some(a.clone()));
        drop(writer); // immediate orderly exit
        let raw = fs::read_to_string(dir.path().join(FILE)).unwrap();
        assert!(raw.contains("jobId=342653") && raw.contains("pageSource=5011"));
        assert!(raw.contains("preview%20100%25.html"));
        assert!(
            !raw.contains("outside.html")
                && !raw.contains("never-write")
                && !raw.contains("access_token")
        );
        assert_eq!(
            crate::window_placement::load_viewed_session(dir.path()),
            Some(a.clone())
        );
        let (mut cold, _, _) = fixture();
        cold.sessions = wb.sessions.clone();
        cold.browser_archive = Archive::load(dir.path());
        cold.select_session(&b);
        assert!(cold.active_browser_tab().unwrap().is_blank());
        assert!(!cold.drawer_open);
        cold.select_session(&a);
        assert!(cold.drawer_open);
        assert_eq!(cold.drawer_tab, WorkDrawerTab::Browser);
        assert_eq!(cold.drawer_width_ratio, Some(0.5));
        assert_eq!(cold.browser_tabs.len(), 4);
        let restored = cold.active_browser_tab_id;
        assert_eq!(restored, cold.browser_tabs[1].id);
        assert!(quench_core::browser::browser_addresses_match(
            cold.browser_current.as_deref().unwrap(),
            &local
        ));
        assert_eq!(cold.browser_zoom, 1.5);
        assert!(cold.browser_tabs[1].restore_pending);
        assert!(cold.browser_tabs[2].restore_blocked && cold.browser_tabs[3].restore_blocked);
        cold.apply_bridge_event(navigated(restored, "about:blank"));
        assert!(cold.browser_tabs[1].restore_pending);
        assert!(quench_core::browser::browser_addresses_match(
            cold.browser_current.as_deref().unwrap(),
            &local
        ));
        cold.apply_bridge_event(navigated(restored, &local));
        assert!(!cold.browser_tabs[1].restore_pending);
        cold.close_drawer();
        let writer = Tracker::start(dir.path().into(), true).unwrap();
        writer.browser_scoped(a.clone(), Some(cold.browser_snapshot()), Some(work));
        drop(writer);
        let (mut hidden, _, _) = fixture();
        hidden.sessions = cold.sessions.clone();
        hidden.browser_archive = Archive::load(dir.path());
        hidden.select_session(&a);
        assert!(
            !hidden.drawer_open,
            "explicitly closed pane must stay closed"
        );
        assert!(
            hidden.browser_current.is_some(),
            "closing pane does not discard safe URL"
        );
    }

    #[test]
    fn browser_workspace_writer_retries_equal_snapshot_after_transient_atomic_failure() {
        let dir = tempfile::tempdir().unwrap();
        let (mut wb, a, _) = fixture();
        wb.select_session(&a);
        wb.open_drawer(WorkDrawerTab::Browser);
        let tab = wb.active_browser_tab_id;
        wb.apply_bridge_event(navigated(tab, "https://docs.test/guide?page=2"));
        let snapshot = wb.browser_snapshot();
        // An existing directory at the exact archive file prevents atomic replacement.
        // Selection is a separate FIFO receipt proving the failed save was already attempted.
        fs::create_dir(dir.path().join(FILE)).unwrap();
        let writer = Tracker::start(dir.path().into(), true).unwrap();
        writer.browser(a.clone(), Some(snapshot.clone()));
        writer.viewed_session(Some(a.clone()));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while crate::window_placement::load_viewed_session(dir.path()) != Some(a.clone())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            crate::window_placement::load_viewed_session(dir.path()),
            Some(a.clone())
        );
        fs::remove_dir(dir.path().join(FILE)).unwrap();
        writer.browser(a.clone(), Some(snapshot));
        drop(writer);
        let archive = Archive::load(dir.path());
        assert_eq!(
            archive.get(&a).unwrap().tabs[0].0.as_deref(),
            Some("https://docs.test/guide?page=2")
        );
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

    #[test]
    fn browser_workspace_persists_preview_tabs_and_drawer_ratio_even_without_web_pages() {
        let dir = tempfile::tempdir().unwrap();
        let (mut wb, a, b) = fixture();
        wb.select_session(&a);
        wb.set_drawer_width_for_viewport(520., 1040.);
        wb.open_preview("src/main.rs");
        wb.open_preview("README.md");
        wb.select_preview_tab("src/main.rs");
        let snap = wb.browser_snapshot();
        assert!(!snap.empty());
        assert_eq!(snap.preview_tabs, vec!["src/main.rs", "README.md"]);
        assert_eq!(snap.active_preview.as_deref(), Some("src/main.rs"));

        // Sanitizer blocks traversal, absolute paths, drive letters, and NUL.
        for bad in ["../secret", "/etc/passwd", "C:\\Windows\\win.ini", "a\0b"] {
            assert!(sanitize_preview_path(bad).is_none(), "{bad}");
        }
        assert_eq!(
            sanitize_preview_path("src\\lib.rs").as_deref(),
            Some("src/lib.rs")
        );

        let writer = Tracker::start(dir.path().into(), true).unwrap();
        writer.browser(a.clone(), Some(snap));
        drop(writer);

        // Cold restart restores preview tabs and active file without leaking to session B.
        let (mut cold, _, _) = fixture();
        cold.sessions = wb.sessions.clone();
        cold.browser_archive = Archive::load(dir.path());
        cold.select_session(&b);
        assert!(cold.preview_tabs.is_empty());
        assert!(cold.preview_path.is_none());
        cold.select_session(&a);
        assert!(cold.drawer_open);
        assert_eq!(cold.drawer_tab, WorkDrawerTab::Files);
        assert_eq!(cold.drawer_width_ratio, Some(0.5));
        assert_eq!(cold.preview_tabs, vec!["src/main.rs", "README.md"]);
        assert_eq!(cold.preview_path.as_deref(), Some("src/main.rs"));
        assert!(cold.preview.is_none());

        // A session with only drawer_open = true on Home must not be dropped as empty.
        let (mut home, _, _) = fixture();
        home.select_session(&b);
        home.drawer_open = true;
        home.drawer_tab = WorkDrawerTab::Home;
        let home_snap = home.browser_snapshot();
        assert!(!home_snap.empty());
    }
}
