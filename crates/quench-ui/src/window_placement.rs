//! Last usable main-window placement, kept separate from user-editable settings.
//! Logical sizes and offsets from a display's work area survive DPI and layout changes.
use gpui_kit::{
    App, Bounds, Pixels, PlatformDisplay, Window, WindowBounds, WindowOptions, point, px, size,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

const FILE: &str = "window-placement.json";
const SESSION_FILE: &str = "last-viewed-session.json";

/// A UI-only pointer, not a request to restart any model, tool, or worker.
pub(crate) fn load_viewed_session(root: &Path) -> Option<quench_core::SessionId> {
    let mut bytes = Vec::new();
    fs::File::open(root.join(SESSION_FILE))
        .ok()?
        .take(257)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 256 {
        return None;
    }
    let name: Option<String> = serde_json::from_slice(&bytes).ok()?;
    quench_core::SessionId::new(name?).ok()
}

enum Observation {
    Geometry(Placement),
    Browser(
        quench_core::SessionId,
        Option<crate::browser_workspace::Snapshot>,
        Option<PathBuf>,
    ),
    Selection(Option<quench_core::SessionId>),
    #[cfg(windows)]
    Flush(tokio::sync::oneshot::Sender<bool>),
    #[cfg(all(test, windows))]
    TestHold(mpsc::Receiver<()>),
}

const SETTLE: Duration = Duration::from_millis(400);

#[cfg(windows)]
fn native_caption_style(style: u32) -> Option<u32> {
    use windows::Win32::UI::WindowsAndMessaging::{
        WS_CAPTION, WS_CHILD, WS_MAXIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    };
    let required = (WS_SYSMENU | WS_THICKFRAME | WS_MAXIMIZEBOX).0;
    (style & required == required
        && style & (WS_CHILD | WS_POPUP).0 == 0
        && style & WS_CAPTION.0 != WS_CAPTION.0)
        .then_some(style | WS_CAPTION.0)
}

/// Keep GPUI's custom title bar, but give the normal workbench HWND the
/// caption style Windows uses for its own maximize/restore transitions.
/// GPUI already handles WM_NCCALCSIZE and HTMAXBUTTON; no second click
/// handler, animated bounds, DWM override or system setting is necessary.
#[cfg(windows)]
pub(crate) fn enable_native_window_transitions(raw: isize) {
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            GWL_STYLE, GetWindowLongW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongW, SetWindowPos,
        },
    };
    let hwnd = HWND(raw as _);
    // SAFETY: the workbench owns this live top-level HWND on its UI thread.
    // Preserve all other style bits; never show, activate, resize or move it.
    unsafe {
        let old = GetWindowLongW(hwnd, GWL_STYLE);
        let Some(style) = native_caption_style(old as u32) else {
            return;
        };
        if SetWindowLongW(hwnd, GWL_STYLE, style as i32) == 0 {
            return;
        }
        let flags = SWP_FRAMECHANGED
            | SWP_NOACTIVATE
            | SWP_NOMOVE
            | SWP_NOSIZE
            | SWP_NOZORDER
            | SWP_NOOWNERZORDER;
        if let Err(err) = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags) {
            SetWindowLongW(hwnd, GWL_STYLE, old);
            let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags);
            tracing::debug!(%err, "native caption transition unavailable");
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}
impl From<Bounds<Pixels>> for Rect {
    fn from(b: Bounds<Pixels>) -> Self {
        Self {
            x: b.origin.x.into(),
            y: b.origin.y.into(),
            width: b.size.width.into(),
            height: b.size.height.into(),
        }
    }
}
impl Rect {
    fn bounds(self) -> Bounds<Pixels> {
        Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        )
    }
    fn valid(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.x.abs() <= 262144.
            && self.y.abs() <= 262144.
            && (1. ..=65536.).contains(&self.width)
            && (1. ..=65536.).contains(&self.height)
    }
    fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.width
            && self.x + self.width > other.x
            && self.y < other.y + other.height
            && self.y + self.height > other.y
    }
}

/// Validated main-window geometry, loaded before the GPUI event loop starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    version: u8,
    display: Option<String>,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    maximized: bool,
}

impl Placement {
    fn valid(&self) -> bool {
        self.version == 1
            && self.display.as_ref().is_none_or(|s| s.len() <= 128)
            && Rect {
                x: self.left,
                y: self.top,
                width: self.width,
                height: self.height,
            }
            .valid()
            && self.width >= 96.
            && self.height >= 64.
    }
    fn record(rect: Rect, work: Rect, id: Option<String>, maximized: bool) -> Option<Self> {
        if !rect.valid() || !work.valid() || !rect.overlaps(work) {
            return None;
        }
        let value = Self {
            version: 1,
            display: id,
            left: rect.x - work.x,
            top: rect.y - work.y,
            width: rect.width,
            height: rect.height,
            maximized,
        };
        value.valid().then_some(value)
    }
}

/// GPUI's Windows window_bounds()/window_options pair uses WINDOWPLACEMENT workspace
/// coordinates. A taskbar at the top/left shifts screen coordinates but not this origin.
fn work_area(display: &dyn PlatformDisplay) -> Rect {
    let area = display.visible_bounds();
    #[cfg(windows)]
    let area = Bounds::new(display.bounds().origin, area.size);
    area.into()
}

fn resolve(saved: Option<&Placement>, work: Rect, same_display: bool) -> Option<WindowBounds> {
    if !work.valid() {
        return None;
    }
    let saved = saved.filter(|p| p.valid());
    let width = saved
        .map_or(crate::WINDOW_WIDTH, |p| p.width)
        .min(work.width);
    let height = saved
        .map_or(crate::WINDOW_HEIGHT, |p| p.height)
        .min(work.height);
    let (left, top) = saved.filter(|_| same_display).map_or(
        ((work.width - width) / 2., (work.height - height) / 2.),
        |p| (p.left, p.top),
    );
    let rect = Rect {
        x: work.x + left.clamp(0., work.width - width),
        y: work.y + top.clamp(0., work.height - height),
        width,
        height,
    }
    .bounds();
    Some(if saved.is_some_and(|p| p.maximized) {
        WindowBounds::Maximized(rect)
    } else {
        WindowBounds::Windowed(rect)
    })
}

/// Read a bounded placement snapshot at startup. Missing or invalid data uses defaults.
pub fn load(root: &Path) -> Option<Placement> {
    let file = fs::File::open(root.join(FILE)).ok()?;
    let mut data = Vec::new();
    file.take(4097).read_to_end(&mut data).ok()?;
    if data.len() > 4096 {
        return None;
    }
    let value: Placement = serde_json::from_slice(&data).ok()?;
    value.valid().then_some(value)
}

fn save(root: &Path, placement: &Placement) -> io::Result<()> {
    if !placement.valid() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid window placement",
        ));
    }
    fs::create_dir_all(root)?;
    let bytes = serde_json::to_vec(placement)?;
    replace_local(root, FILE, &bytes)
}

pub(crate) fn replace_local(root: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    fs::create_dir_all(root)?;
    let tmp = root.join(format!(".{name}-{}.tmp", std::process::id()));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, root.join(name))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Consume the persisted placement once, before creating the HWND/window. Selecting the
/// corresponding display as well as the bounds is essential on mixed-DPI Windows desktops.
pub fn restore(mut options: WindowOptions, saved: Option<Placement>, cx: &App) -> WindowOptions {
    let matching = saved
        .as_ref()
        .and_then(|s| s.display.as_ref())
        .and_then(|id| {
            cx.displays()
                .into_iter()
                .find(|d| d.uuid().ok().is_some_and(|u| u.to_string() == *id))
        });
    // Some backends cannot identify monitors persistently. A lone display still
    // provides an unambiguous target for a saved placement without an ID.
    let same_display = matching.is_some()
        || (saved.as_ref().is_some_and(|p| p.display.is_none()) && cx.displays().len() == 1);
    if let Some(display) = matching.or_else(|| cx.primary_display())
        && let Some(bounds) = resolve(saved.as_ref(), work_area(display.as_ref()), same_display)
    {
        options.display_id = Some(display.id());
        options.window_bounds = Some(bounds);
    }
    options
}

/// Only a primary main window has a writer. A single background writer coalesces drag
/// events, serializes atomic replacements and flushes the final value on orderly exit.
pub(crate) struct Tracker {
    observed: Option<Placement>,
    #[cfg(windows)]
    checkpoint_current: std::cell::Cell<bool>,
    sender: Option<mpsc::Sender<Observation>>,
    writer: Option<thread::JoinHandle<()>>,
}

#[cfg(unix)]
fn acquire_lock(root: &Path) -> io::Result<fs::File> {
    use std::os::fd::AsRawFd as _;
    fs::create_dir_all(root)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".window-placement.lock"))?;
    // SAFETY: the open fd lives until the sole writer exits; the OS releases it on crash.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(lock)
}

impl Tracker {
    pub(crate) fn start(root: PathBuf, primary: bool) -> Option<Self> {
        if !primary {
            return None;
        }
        let (tx, rx) = mpsc::channel::<Observation>();
        let writer = thread::Builder::new()
            .name("quench-window-placement".into())
            .spawn(move || {
                #[cfg(unix)]
                let Ok(_guard) = acquire_lock(&root) else {
                    return;
                };
                // Geometry updates may wait for drag settling. Navigation never waits
                // for a resize debounce; FIFO delivery also flushes the last click on exit.
                let mut browser = crate::browser_workspace::Archive::load(&root);
                let mut pending: Option<Placement> = None;
                let mut browser_dirty = false;
                let mut browser_warned = false;
                let mut selection_dirty: Option<Option<quench_core::SessionId>> = None;
                let mut selection_warned = false;
                loop {
                    let msg = if pending.is_some() || browser_dirty || selection_dirty.is_some() {
                        rx.recv_timeout(SETTLE)
                    } else {
                        rx.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
                    };
                    let disconnected = matches!(&msg, Err(mpsc::RecvTimeoutError::Disconnected));
                    #[cfg(windows)]
                    let mut flushed = None;
                    let flush_geometry = msg.is_err();
                    #[cfg(windows)]
                    let mut flush_geometry = flush_geometry;
                    match msg {
                        #[cfg(all(test, windows))]
                        Ok(Observation::TestHold(resume)) => {
                            let _ = resume.recv_timeout(Duration::from_secs(10));
                        }
                        Ok(Observation::Selection(id)) => {
                            selection_dirty = Some(id);
                        }
                        Ok(Observation::Browser(id, mut snap, workspace)) => {
                            if let Some(snapshot) = snap.as_mut() {
                                snapshot.validate_workspace(workspace.as_deref());
                            }
                            // A failed atomic replacement must not turn an identical next
                            // state into a no-op. Keep dirty through subsequent observations.
                            browser_dirty |= browser.set(&id, snap);
                        }
                        Ok(Observation::Geometry(p)) => pending = Some(p),
                        #[cfg(windows)]
                        Ok(Observation::Flush(ack)) => {
                            flushed = Some(ack);
                            flush_geometry = true;
                        }
                        Err(_) => {}
                    }
                    if flush_geometry && let Some(last) = pending.as_ref() {
                        match save(&root, last) {
                            Ok(()) => pending = None,
                            Err(error) => {
                                tracing::debug!(%error,"could not save main window placement");
                            }
                        }
                    }
                    if browser_dirty {
                        match browser.save(&root) {
                            Ok(()) => {
                                browser_dirty = false;
                                browser_warned = false;
                            }
                            Err(error) => {
                                if !browser_warned || disconnected {
                                    tracing::warn!(%error,"could not save browser workspace");
                                }
                                browser_warned = true;
                            }
                        }
                    }
                    if let Some(id) = selection_dirty.as_ref() {
                        match serde_json::to_vec(id)
                            .map_err(io::Error::from)
                            .and_then(|bytes| replace_local(&root, SESSION_FILE, &bytes))
                        {
                            Ok(()) => {
                                selection_dirty = None;
                                selection_warned = false;
                            }
                            Err(error) => {
                                if !selection_warned || disconnected {
                                    tracing::warn!(%error,"could not remember viewed session");
                                }
                                selection_warned = true;
                            }
                        }
                    }
                    #[cfg(windows)]
                    if let Some(ack) = flushed {
                        let _ = ack
                            .send(pending.is_none() && !browser_dirty && selection_dirty.is_none());
                    }
                    if disconnected {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self {
            observed: None,
            #[cfg(windows)]
            checkpoint_current: std::cell::Cell::new(false),
            sender: Some(tx),
            writer: Some(writer),
        })
    }

    /// FIFO barrier, not termination: cancellation or a slow disk leaves the same writer
    /// available to persist future changes. Dropping the receiver revokes no observations.
    #[cfg(windows)]
    pub(crate) fn flush_for_update(&self) -> tokio::sync::oneshot::Receiver<bool> {
        self.checkpoint_current.set(true);
        let (ack, result) = tokio::sync::oneshot::channel();
        if let Some(sender) = &self.sender {
            let _ = sender.send(Observation::Flush(ack));
        }
        result
    }

    #[cfg(windows)]
    pub(crate) fn checkpoint_is_current(&self) -> bool {
        self.checkpoint_current.get()
    }

    fn record(&self, obs: Observation) {
        #[cfg(windows)]
        self.checkpoint_current.set(false);
        if let Some(tx) = &self.sender {
            let _ = tx.send(obs);
        }
    }

    #[cfg(all(test, windows))]
    pub(crate) fn delay_writer_for_test(&self) -> mpsc::Sender<()> {
        let (resume, pause) = mpsc::channel();
        self.sender
            .as_ref()
            .unwrap()
            .send(Observation::TestHold(pause))
            .unwrap();
        resume
    }

    /// Only after the snapshot was acknowledged AND native Setup was authorized.
    /// No IO or joins on the GUI thread while the installer waits for our process exit.
    #[cfg(windows)]
    pub(crate) fn detach_after_update_checkpoint(mut self) {
        drop(self.sender.take());
        drop(self.writer.take());
    }

    pub(crate) fn browser(
        &self,
        id: quench_core::SessionId,
        snap: Option<crate::browser_workspace::Snapshot>,
    ) {
        self.browser_scoped(id, snap, None);
    }

    pub(crate) fn browser_scoped(
        &self,
        id: quench_core::SessionId,
        snap: Option<crate::browser_workspace::Snapshot>,
        workspace: Option<PathBuf>,
    ) {
        self.record(Observation::Browser(id, snap, workspace));
    }

    pub(crate) fn viewed_session(&self, id: Option<quench_core::SessionId>) {
        self.record(Observation::Selection(id));
    }

    fn observe(&mut self, value: Option<Placement>) {
        if let Some(value) = value
            && self.observed.as_ref() != Some(&value)
        {
            self.record(Observation::Geometry(value.clone()));
            self.observed = Some(value);
        }
    }

    fn sample(&mut self, bounds: WindowBounds, work: Rect, id: Option<String>) {
        let (rect, maximized) = match bounds {
            WindowBounds::Windowed(b) => (Rect::from(b), false),
            WindowBounds::Maximized(b) => (Rect::from(b), true),
            WindowBounds::Fullscreen(_) => return,
        };
        let same_rect = Placement::record(rect, work, id.clone(), maximized);
        // Win+Shift+Arrow can move a maximized window without moving its normal
        // restore rectangle. Keep the last measured normal offset on the new monitor.
        let value = same_rect.or_else(|| {
            let previous = self.observed.as_ref()?;
            if !maximized || !rect.valid() || !work.valid() || id == previous.display {
                return None;
            }
            Some(Placement {
                display: id,
                maximized: true,
                ..previous.clone()
            })
        });
        self.observe(value);
    }

    /// Ignore hidden, minimized, fullscreen, invalid and transient off-screen rectangles.
    pub(crate) fn capture(&mut self, window: &Window, cx: &App) {
        if !window.visibility().is_visible() {
            return;
        }
        #[cfg(windows)]
        if let Some(raw) = crate::app::window_parent_hwnd(window) {
            use windows::Win32::{
                Foundation::HWND,
                UI::WindowsAndMessaging::{IsIconic, IsWindowVisible},
            };
            let hwnd = HWND(raw as _);
            // SAFETY: this is the main window's borrowed HWND on its owning UI thread.
            if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
                return;
            }
        }
        if let Some(display) = window.display(cx) {
            self.sample(
                window.window_bounds(),
                work_area(display.as_ref()),
                display.uuid().ok().map(|u| u.to_string()),
            );
        }
    }
}
impl Drop for Tracker {
    fn drop(&mut self) {
        drop(self.sender.take());
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn update_handoff_writer_keeps_working_after_abandoned_checkpoint() {
        use tokio::sync::oneshot::error::TryRecvError;
        let dir = tempfile::tempdir().unwrap();
        let tracker = Tracker::start(dir.path().into(), true).unwrap();
        let hold = tracker.delay_writer_for_test();
        let a = quench_core::SessionId::new("before-timeout").unwrap();
        let b = quench_core::SessionId::new("after-timeout").unwrap();
        tracker.viewed_session(Some(a));
        let mut late = tracker.flush_for_update();
        assert!(matches!(late.try_recv(), Err(TryRecvError::Empty)));
        // A stale flush is abandoned, not a request to stop or replace the blocked writer.
        drop(late);
        tracker.viewed_session(Some(b.clone()));
        assert!(!tracker.checkpoint_is_current());
        let mut fresh = tracker.flush_for_update();
        assert!(matches!(fresh.try_recv(), Err(TryRecvError::Empty)));
        drop(hold);
        assert!(fresh.blocking_recv().unwrap());
        assert!(tracker.checkpoint_is_current());
        assert_eq!(load_viewed_session(dir.path()), Some(b));
        // The postcommit path must not join a writer that is delayed even after its acknowledgment.
        let hold = tracker.delay_writer_for_test();
        let begin = std::time::Instant::now();
        tracker.detach_after_update_checkpoint();
        assert!(begin.elapsed() < Duration::from_secs(3));
        drop(hold);
    }

    #[cfg(windows)]
    #[test]
    fn native_caption_transition_only_changes_a_normal_resizable_frame_once() {
        use windows::Win32::UI::WindowsAndMessaging::{
            WS_CAPTION, WS_CHILD, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU,
            WS_THICKFRAME, WS_VISIBLE,
        };
        let normal = (WS_SYSMENU | WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX | WS_VISIBLE).0;
        let result = native_caption_style(normal).unwrap();
        assert_eq!(result, normal | WS_CAPTION.0);
        assert_eq!(native_caption_style(result), None);
        for style in [
            normal | WS_CHILD.0,
            normal | WS_POPUP.0,
            normal & !WS_THICKFRAME.0,
            0,
        ] {
            assert_eq!(native_caption_style(style), None);
        }
    }

    #[cfg(all(windows, feature = "ui-test-support"))]
    #[test]
    #[ignore = "requires a hidden native Windows GPUI window"]
    fn hidden_native_caption_keeps_client_and_restore_geometry() {
        use gpui_kit::{
            AppContext as _, Context, IntoElement, Render, WindowOptions, component::TitleBar,
        };
        use windows::Win32::{
            Foundation::{HWND, RECT},
            UI::WindowsAndMessaging::{
                GWL_STYLE, GetClientRect, GetWindowLongW, GetWindowPlacement, GetWindowRect,
                IsWindowVisible, WINDOWPLACEMENT, WS_CAPTION,
            },
        };
        struct Blank;
        impl Render for Blank {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui_kit::div()
            }
        }
        fn geometry(hwnd: HWND) -> ([RECT; 3], u32, bool) {
            let (mut outer, mut client) = (RECT::default(), RECT::default());
            let mut placement = WINDOWPLACEMENT {
                length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            // SAFETY: only the hidden test window on its owning thread is queried.
            unsafe {
                GetWindowRect(hwnd, &mut outer).unwrap();
                GetClientRect(hwnd, &mut client).unwrap();
                GetWindowPlacement(hwnd, &mut placement).unwrap();
                (
                    [outer, client, placement.rcNormalPosition],
                    GetWindowLongW(hwnd, GWL_STYLE) as u32,
                    IsWindowVisible(hwnd).as_bool(),
                )
            }
        }
        let data = std::sync::Arc::new(std::sync::Mutex::new(None));
        let result = data.clone();
        gpui_kit::application().run(move |cx| {
            let handle = cx
                .open_window(
                    WindowOptions {
                        titlebar: Some(TitleBar::title_bar_options()),
                        show: false,
                        focus: false,
                        ..TitleBar::window_options()
                    },
                    |_, cx| cx.new(|_| Blank),
                )
                .unwrap();
            let readings = cx
                .update_window(handle.into(), |_, window, _| {
                    let raw = crate::app::window_parent_hwnd(window).unwrap();
                    let hwnd = HWND(raw as _);
                    let before = geometry(hwnd);
                    enable_native_window_transitions(raw);
                    let after = geometry(hwnd);
                    enable_native_window_transitions(raw);
                    (before, after, geometry(hwnd))
                })
                .unwrap();
            *result.lock().unwrap() = Some(readings);
            cx.quit();
        });
        let (before, after, repeated) = data.lock().unwrap().take().unwrap();
        assert_eq!(after.1, before.1 | WS_CAPTION.0);
        assert!(!before.2 && !after.2, "the fixture must remain hidden");
        assert_eq!(
            before.0, after.0,
            "no extra title bar, outer resize or restore-rectangle change"
        );
        assert_eq!(after, repeated);
    }
    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }
    fn recorded() -> Placement {
        Placement::record(
            rect(-1590., 135., 900., 650.),
            rect(-1800., 40., 1800., 1040.),
            Some("screen".into()),
            false,
        )
        .unwrap()
    }

    #[test]
    fn restarts_retain_logical_geometry_when_monitors_move_or_dpi_changes() {
        let saved = recorded();
        assert_eq!(
            (saved.left, saved.top, saved.width, saved.height),
            (210., 95., 900., 650.)
        );
        // Moved from a display left of primary to the right. The same display now has a
        // different logical resolution (150% DPI): do not scale its saved DIP values again.
        assert_eq!(
            resolve(Some(&saved), rect(1280., -320., 1280., 960.), true),
            Some(WindowBounds::Windowed(
                rect(1490., -225., 900., 650.).bounds()
            ))
        );
        let mut maximized = saved;
        maximized.maximized = true;
        assert_eq!(
            resolve(Some(&maximized), rect(1280., -320., 1280., 960.), true),
            Some(WindowBounds::Maximized(
                rect(1490., -225., 900., 650.).bounds()
            ))
        );
    }
    #[test]
    fn disconnected_shrunken_and_corrupt_displays_are_handled_without_losing_the_titlebar() {
        let mut saved = recorded();
        let work = rect(0., 0., 1200., 800.);
        assert_eq!(
            resolve(Some(&saved), work, false),
            Some(WindowBounds::Windowed(rect(150., 75., 900., 650.).bounds()))
        );
        saved.left = 9000.;
        saved.top = 9000.;
        assert_eq!(
            resolve(Some(&saved), work, true),
            Some(WindowBounds::Windowed(
                rect(300., 150., 900., 650.).bounds()
            ))
        );
        let small = rect(0., 0., 640., 480.);
        assert_eq!(
            resolve(Some(&saved), small, true),
            Some(WindowBounds::Windowed(small.bounds()))
        );
        saved.width = f32::NAN;
        assert_eq!(
            resolve(Some(&saved), small, true),
            resolve(None, small, false)
        );
        assert!(resolve(None, rect(0., 0., 0., 0.), false).is_none());
        assert!(Placement::record(rect(-32000., -32000., 120., 90.), work, None, false).is_none());
    }
    #[test]
    fn desktop_navigation_writer_persists_while_open_and_rejects_invalid_markers() {
        use quench_core::SessionId;
        use std::time::Instant;
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join(SESSION_FILE);
        assert!(load_viewed_session(dir.path()).is_none());
        for malformed in [br#""../escape""#.to_vec(), b"{".to_vec(), vec![b' '; 300]] {
            fs::write(&marker, malformed).unwrap();
            assert!(load_viewed_session(dir.path()).is_none());
        }
        let mut tracker = Tracker::start(dir.path().into(), true).unwrap();
        let placement = recorded();
        tracker.observe(Some(placement.clone()));
        let target = SessionId::new("last-viewed").unwrap();
        tracker.viewed_session(Some(SessionId::new("earlier").unwrap()));
        tracker.viewed_session(Some(target.clone()));
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        while load_viewed_session(dir.path()).as_ref() != Some(&target) {
            assert!(
                Instant::now() < deadline,
                "navigation not durable while still running"
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        tracker.viewed_session(None);
        drop(tracker);
        assert!(load_viewed_session(dir.path()).is_none());
        assert_eq!(load(dir.path()), Some(placement));
    }

    #[test]
    fn primary_writer_flushes_final_move_on_close_and_preserves_user_settings() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("settings.json"), b"existing-settings").unwrap();
        assert!(Tracker::start(dir.path().into(), false).is_none());
        let mut tracker = Tracker::start(dir.path().into(), true).unwrap();
        let mut last = recorded();
        tracker.observe(Some(last.clone()));
        last.left += 37.;
        last.maximized = true;
        tracker.observe(Some(last.clone()));
        tracker.observe(None);
        drop(tracker);
        assert_eq!(load(dir.path()), Some(last));
        assert_eq!(
            fs::read(dir.path().join("settings.json")).unwrap(),
            b"existing-settings"
        );
        fs::write(dir.path().join(FILE), b"{truncated").unwrap();
        assert!(load(dir.path()).is_none());
        fs::write(dir.path().join(FILE), vec![b' '; 5000]).unwrap();
        assert!(load(dir.path()).is_none());
    }

    #[test]
    fn fullscreen_and_minimized_rects_do_not_overwrite_last_normal_placement() {
        let dir = tempfile::tempdir().unwrap();
        let mut tracker = Tracker::start(dir.path().into(), true).unwrap();
        let work = rect(0., 0., 1920., 1080.);
        let original = rect(100., 80., 900., 680.).bounds();
        tracker.sample(WindowBounds::Windowed(original), work, Some("first".into()));
        tracker.sample(
            WindowBounds::Fullscreen(work.bounds()),
            work,
            Some("first".into()),
        );
        tracker.sample(
            WindowBounds::Windowed(rect(-32000., -32000., 320., 120.).bounds()),
            work,
            Some("first".into()),
        );
        let normal = tracker.observed.clone().unwrap();
        assert_eq!(
            (normal.left, normal.top, normal.maximized),
            (100., 80., false)
        );
        tracker.sample(
            WindowBounds::Maximized(original),
            rect(2000., 0., 1600., 880.),
            Some("second".into()),
        );
        drop(tracker);
        let saved = load(dir.path()).unwrap();
        assert_eq!(
            (
                saved.left,
                saved.top,
                saved.maximized,
                saved.display.as_deref()
            ),
            (100., 80., true, Some("second"))
        );
    }

    #[cfg(feature = "ui-test-support")]
    #[gpui_kit::test]
    fn isolated_workbench_window_closes_and_reopens_at_its_captured_bounds(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{AppContext as _, Context, IntoElement, Render};
        struct Harness;
        impl Render for Harness {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                gpui_kit::div()
            }
        }
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            let d = cx.primary_display().unwrap();
            let target = rect(172., 116., 850., 630.).bounds();
            let first = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(target)),
                        display_id: Some(d.id()),
                        ..Default::default()
                    },
                    |_, cx| cx.new(|_| Harness),
                )
                .unwrap();
            let mut tracker = Tracker::start(dir.path().into(), true).unwrap();
            first
                .update(cx, |_, window, cx| {
                    tracker.capture(window, cx);
                    window.remove_window();
                })
                .unwrap();
            drop(tracker);
            let saved = load(dir.path()).unwrap();
            assert_eq!(saved.left, 172.);
            fs::remove_file(dir.path().join(FILE)).unwrap();
            let options = restore(crate::window_options(), Some(saved), cx);
            let second = cx
                .open_window(options, |_, cx| cx.new(|_| Harness))
                .unwrap();
            second
                .update(cx, |_, window, _| {
                    assert_eq!(window.window_bounds(), WindowBounds::Windowed(target));
                    window.remove_window();
                })
                .unwrap();
        });
    }
}
