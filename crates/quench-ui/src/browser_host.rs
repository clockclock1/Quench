//! Embedded browser host powered by Tauri's `wry` (`WebView2` on Windows).
//!
//! GPUI owns a GPU-backed surface and offers no built-in web engine. Instead this module runs a
//! `wry::WebView` as a native child window on a dedicated STA OS thread, and the UI calls
//! [`BrowserHost::reparent`] to attach it to the GPUI window and [`BrowserHost::set_bounds`] to
//! keep its position and size synchronized — including live resize dragging via Win32 mouse
//! passthrough (`EnableWindow`).
//!
//! Threading: WebView2 is COM plus a Win32 message loop, so a dedicated OS thread owns the
//! `wry::WebView`, `wry::WebContext`, message pump and COM callbacks. The UI thread never touches
//! COM; it sends commands over a channel and receives plain events back.

use serde_json::Value;
use tokio::sync::oneshot;

pub(crate) type BrowserReply = oneshot::Sender<Result<Value, String>>;

/// Plain data emitted by the native host's main-frame events.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum BrowserHostEvent {
    State {
        tab_id: u64,
        address: Option<String>,
        can_go_back: bool,
        can_go_forward: bool,
    },
    /// Whether the main frame of `tab_id` is actively loading a document.
    Loading {
        tab_id: u64,
        loading: bool,
    },
    /// Latest document title reported by `tab_id`.
    Title {
        tab_id: u64,
        title: String,
    },
    /// A page requested opening `url` in a new window/tab (`target="_blank"` / `window.open`).
    NewTabRequested {
        url: String,
    },
    NavigationFailed {
        tab_id: u64,
        message: String,
    },
}

/// How the embedded browser behaves when WebView2 is not available.
///
/// The panel is a Windows feature; on other platforms the UI falls back to opening the
/// address in the user's default browser.
#[cfg(not(windows))]
pub const BROWSER_PANEL_SUPPORTED: bool = false;

/// Whether this build can host a web view inside the workbench.
#[cfg(windows)]
pub const BROWSER_PANEL_SUPPORTED: bool = true;

#[cfg(windows)]
mod imp {
    use super::{BrowserHostEvent, BrowserReply};
    use quench_core::browser::{
        browser_addresses_match as addresses_match,
        browser_same_document_identity as same_document_identity, existing_local_file_target,
        prepare_browser_navigation as prepare_address,
    };
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::num::NonZeroIsize;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{
        CallDevToolsProtocolMethodCompletedHandler, HistoryChangedEventHandler,
        NavigationCompletedEventHandler, NavigationStartingEventHandler, SourceChangedEventHandler,
        take_pwstr,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_HIDE,
        SW_SHOWNA, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WS_CLIPCHILDREN, WS_POPUP,
    };
    use windows::core::{BOOL, HSTRING, Interface, PWSTR, w};
    use wry::WebViewExtWindows as _;
    use wry::dpi::{PhysicalPosition, PhysicalSize, Position, Size};
    use wry::raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    };
    use wry::{NewWindowResponse, Rect, Theme, WebContext, WebView, WebViewBuilder};

    /// How long [`BrowserHost::spawn`] waits for WRY / WebView2 to initialise.
    const CONTROLLER_TIMEOUT: Duration = Duration::from_secs(30);

    /// How long the host thread sleeps between message-pump passes (tracks up to 240Hz+ drags).
    const PUMP_INTERVAL: Duration = Duration::from_millis(4);

    /// Window text for the hidden placeholder parent used before reparenting under GPUI.
    const HOST_WINDOW_TITLE: &str = "QuenchBrowserHost";

    /// Minimal `HasWindowHandle` wrapper around a Win32 `HWND` for `wry::WebViewBuilder::build_as_child`.
    struct RawHwnd(HWND);

    impl HasWindowHandle for RawHwnd {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let Some(hwnd) = NonZeroIsize::new(self.0.0 as isize) else {
                return Err(HandleError::Unavailable);
            };
            let handle = Win32WindowHandle::new(hwnd);
            // Safety: the HWND remains alive for the full duration of `build_as_child`.
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(handle)) })
        }
    }

    /// A window rectangle in parent-client pixels.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct HostRect {
        /// Left edge inside the parent's client area.
        pub x: i32,
        /// Top edge inside the parent's client area.
        pub y: i32,
        /// Width in pixels.
        pub width: i32,
        /// Height in pixels.
        pub height: i32,
    }

    /// Commands accepted by the host thread's loop.
    enum HostCommand {
        OpenTab {
            tab_id: u64,
            initial_address: Option<String>,
            activate: bool,
        },
        SelectTab {
            tab_id: u64,
        },
        CloseTab {
            tab_id: u64,
            fallback_active: Option<u64>,
        },
        Navigate {
            tab_id: Option<u64>,
            address: String,
        },
        NavigateForAgent(Option<u64>, String, BrowserReply),
        Go {
            tab_id: Option<u64>,
            delta: i32,
        },
        DevTools(String, Value, BrowserReply),
        Reload {
            tab_id: Option<u64>,
        },
        SetBounds(HostRect),
        /// Move the active WRY child window under the given parent HWND.
        Reparent(isize),
        /// Show or hide the active web view without destroying it.
        SetVisible(bool),
        ReplayState,
        Park(mpsc::Sender<()>),
        /// Temporarily disable mouse hit-testing on the active WebView HWND so splitter drags glide smoothly.
        SetMousePassthrough(bool),
        /// Open WebView2 DevTools inspector window for a tab.
        OpenDevTools {
            tab_id: Option<u64>,
        },
        /// Update page zoom factor (`0.5..=2.0`) for a tab.
        SetZoom {
            tab_id: Option<u64>,
            factor: f64,
        },
        /// Synchronise WebView dark/light theme and backdrop colour with Quench across all tabs.
        SetTheme {
            dark: bool,
            bg: (u8, u8, u8, u8),
        },
        Close,
    }

    /// A multi-tab `wry` (`WebView2`) host running on a dedicated STA thread.
    ///
    /// Dropping it closes every tab's WebView controller, destroys the host window and joins the
    /// thread, so no `msedgewebview2.exe` process is left behind.
    pub struct BrowserHost {
        /// HWND of the first WRY container window (non-zero once initialised), keeping the struct `Send`.
        hwnd: AtomicIsize,
        commands: Sender<HostCommand>,
        worker: Option<JoinHandle<()>>,
        done_rx: Option<Receiver<()>>,
        accepting_events: Arc<std::sync::atomic::AtomicBool>,
    }

    impl BrowserHost {
        /// Creates the multi-tab `wry` WebView host with `initial_tab_id`, blocking until the
        /// first WebView2 controller is ready.
        ///
        /// The returned error is user-presentable prose: it covers a missing WebView2 runtime, a
        /// failed COM initialisation and a controller that never arrives.
        pub(crate) fn spawn(
            initial_tab_id: u64,
            initial_address: &str,
            #[cfg(test)] fixture_profile: &std::path::Path,
            on_event: impl Fn(BrowserHostEvent) + Send + Sync + 'static,
        ) -> Result<Self, String> {
            #[cfg(test)]
            let profile = fixture_profile.to_path_buf();
            #[cfg(not(test))]
            let profile = quench_core::data_root()
                .map_err(|error| format!("Could not choose an isolated browser profile: {error}"))?
                .join("browser-profile");
            Self::spawn_with_profile(initial_tab_id, initial_address, profile, Arc::new(on_event))
        }

        fn spawn_with_profile(
            initial_tab_id: u64,
            initial_address: &str,
            profile: PathBuf,
            on_event: EventSink,
        ) -> Result<Self, String> {
            let accepting_events = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let live = accepting_events.clone();
            let upstream = on_event;
            let on_event: EventSink = Arc::new(move |e| {
                if live.load(Ordering::Acquire) {
                    upstream(e);
                }
            });
            let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
            let (done_tx, done_rx) = mpsc::channel::<()>();
            let (cmd_tx, cmd_rx) = mpsc::channel::<HostCommand>();
            let address = initial_address.to_string();

            let worker = thread::Builder::new()
                .name("quench-wry-browser".to_string())
                .spawn(move || {
                    run_host(
                        initial_tab_id,
                        &address,
                        &profile,
                        on_event,
                        &ready_tx,
                        &cmd_rx,
                    );
                    let _ = done_tx.send(());
                })
                .map_err(|error| format!("could not start the WRY browser host thread: {error}"))?;

            match ready_rx.recv_timeout(CONTROLLER_TIMEOUT) {
                Ok(Ok(hwnd)) => Ok(Self {
                    hwnd: AtomicIsize::new(hwnd),
                    commands: cmd_tx,
                    worker: Some(worker),
                    done_rx: Some(done_rx),
                    accepting_events,
                }),
                Ok(Err(error)) => {
                    let _ = worker.join();
                    Err(error)
                }
                Err(_) => {
                    // Unblock the host thread so the join below cannot hang the UI thread.
                    let _ = cmd_tx.send(HostCommand::Close);
                    drop(cmd_tx);
                    let _ = worker.join();
                    Err("WebView2 did not finish starting within 30 seconds".to_string())
                }
            }
        }

        /// The WRY container window handle, or `0` once it has been torn down.
        pub fn hwnd(&self) -> isize {
            self.hwnd.load(Ordering::Acquire)
        }

        /// True while the owning native worker is alive, independent of an old
        /// child HWND that may have been destroyed by closing a tab.
        pub(crate) fn is_running(&self) -> bool {
            self.worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished())
        }

        /// Opens (or activates) a live WebView tab with `tab_id`.
        pub fn open_tab(&self, tab_id: u64, initial_address: Option<String>, activate: bool) {
            let _ = self.commands.send(HostCommand::OpenTab {
                tab_id,
                initial_address,
                activate,
            });
        }

        /// Switches the visible WebView to `tab_id` (creating it lazily if needed).
        pub fn select_tab(&self, tab_id: u64) {
            let _ = self.commands.send(HostCommand::SelectTab { tab_id });
        }

        /// Destroys `tab_id`'s WebView and optionally switches to `fallback_active`.
        pub fn close_tab(&self, tab_id: u64, fallback_active: Option<u64>) {
            let _ = self.commands.send(HostCommand::CloseTab {
                tab_id,
                fallback_active,
            });
        }

        /// Loads `address` into `tab_id` (or the active tab when `None`).
        pub fn navigate(&self, tab_id: Option<u64>, address: impl Into<String>) {
            let _ = self.commands.send(HostCommand::Navigate {
                tab_id,
                address: address.into(),
            });
        }

        pub(crate) fn navigate_for_agent(
            &self,
            tab_id: Option<u64>,
            address: String,
            reply: BrowserReply,
        ) {
            if let Err(mpsc::SendError(HostCommand::NavigateForAgent(_, _, reply))) = self
                .commands
                .send(HostCommand::NavigateForAgent(tab_id, address, reply))
            {
                let _ = reply.send(Err("Embedded browser is not running.".into()));
            }
        }

        pub(crate) fn call_devtools(&self, method: String, params: Value, reply: BrowserReply) {
            if let Err(mpsc::SendError(HostCommand::DevTools(_, _, reply))) = self
                .commands
                .send(HostCommand::DevTools(method, params, reply))
            {
                let _ = reply.send(Err("Embedded browser is not running.".into()));
            }
        }

        pub(crate) fn go(&self, tab_id: Option<u64>, delta: i32) {
            let _ = self.commands.send(HostCommand::Go { tab_id, delta });
        }

        /// Reloads `tab_id` (or the active tab when `None`).
        pub fn reload(&self, tab_id: Option<u64>) {
            let _ = self.commands.send(HostCommand::Reload { tab_id });
        }

        /// Moves and resizes the active WRY web view inside its current parent.
        pub fn set_bounds(&self, rect: HostRect) {
            let _ = self.commands.send(HostCommand::SetBounds(rect));
        }

        /// Re-parents the WRY web views under `parent`, a top-level HWND.
        ///
        /// Repeating the same parent is a no-op, so this is safe to call from every layout pass.
        pub fn reparent(&self, parent: isize) {
            let _ = self.commands.send(HostCommand::Reparent(parent));
        }

        /// Shows or hides the active web view without tearing down any tab.
        pub fn replay_state(&self) {
            let _ = self.commands.send(HostCommand::ReplayState);
        }
        pub fn park(&self) {
            let (tx, rx) = mpsc::channel();
            if self.commands.send(HostCommand::Park(tx)).is_ok() {
                let _ = rx.recv_timeout(std::time::Duration::from_millis(500));
            }
        }
        pub fn set_visible(&self, visible: bool) {
            let _ = self.commands.send(HostCommand::SetVisible(visible));
        }

        /// Enables or disables Win32 mouse passthrough so dragging adjacent splitters stays fluid.
        pub fn set_mouse_passthrough(&self, enabled: bool) {
            let _ = self
                .commands
                .send(HostCommand::SetMousePassthrough(enabled));
        }

        /// Opens the WebView2 DevTools inspector window for `tab_id` (or active tab).
        pub fn open_devtools(&self, tab_id: Option<u64>) {
            let _ = self.commands.send(HostCommand::OpenDevTools { tab_id });
        }

        /// Adjusts the page zoom level (`0.5..=2.0`) for `tab_id` (or active tab).
        pub fn set_zoom(&self, tab_id: Option<u64>, factor: f64) {
            let _ = self.commands.send(HostCommand::SetZoom { tab_id, factor });
        }

        /// Updates the WebView colour scheme and background fill across all tabs.
        pub fn set_theme(&self, dark: bool, bg: (u8, u8, u8, u8)) {
            let _ = self.commands.send(HostCommand::SetTheme { dark, bg });
        }
    }

    impl Drop for BrowserHost {
        fn drop(&mut self) {
            self.accepting_events.store(false, Ordering::Release);
            let _ = self.commands.send(HostCommand::Close);
            if let Some(worker) = self.worker.take() {
                let finished = self
                    .done_rx
                    .take()
                    .map(|rx| rx.recv_timeout(Duration::from_secs(2)).is_ok())
                    .unwrap_or(true);
                if finished {
                    let _ = worker.join();
                } else {
                    tracing::warn!(
                        "browser host thread did not exit within 2s during shutdown; detaching to avoid UI deadlock"
                    );
                }
            }
            self.hwnd.store(0, Ordering::Release);
        }
    }

    /// One live browser tab owned by the STA host thread.
    struct TabSlot {
        id: u64,
        webview: WebView,
        core_webview: ICoreWebView2,
        pending: PendingNavigation,
        automation_block: Rc<RefCell<Option<String>>>,
        history: SharedHistory,
        loading: Arc<std::sync::atomic::AtomicBool>,
        verified: Arc<std::sync::atomic::AtomicBool>,
        popup_enabled: Arc<std::sync::atomic::AtomicBool>,
        parent: Option<HWND>,
        visible: bool,
        mouse_passthrough: bool,
        bounds: HostRect,
        zoom: f64,
    }

    impl TabSlot {
        fn apply_bounds(&self) {
            let rect = Rect {
                position: Position::Physical(PhysicalPosition::new(self.bounds.x, self.bounds.y)),
                size: Size::Physical(PhysicalSize::new(
                    self.bounds.width.max(1) as u32,
                    self.bounds.height.max(1) as u32,
                )),
            };
            let _ = self.webview.set_bounds(rect);
        }

        fn apply_mouse_passthrough(&self) {
            unsafe {
                let _ = EnableWindow(self.webview.hwnd(), !self.mouse_passthrough);
            }
        }

        fn set_mouse_passthrough(&mut self, enabled: bool) {
            if self.mouse_passthrough == enabled {
                return;
            }
            self.mouse_passthrough = enabled;
            self.apply_mouse_passthrough();
        }

        fn set_visible(&mut self, visible: bool) {
            self.popup_enabled.store(visible, Ordering::Release);
            self.visible = visible;
            unsafe {
                let _ = self.webview.controller().SetIsVisible(visible);
                let _ = ShowWindow(
                    self.webview.hwnd(),
                    if visible { SW_SHOWNA } else { SW_HIDE },
                );
            }
        }

        fn sync_layout(
            &mut self,
            parent: Option<HWND>,
            bounds: HostRect,
            mouse_passthrough: bool,
            visible: bool,
        ) {
            if let Some(parent) = parent
                && self.parent != Some(parent)
            {
                match self.webview.reparent(parent.0 as isize) {
                    Ok(()) => self.parent = Some(parent),
                    Err(error) => {
                        tracing::warn!("could not reparent embedded browser: {error}");
                    }
                }
            }
            if self.bounds != bounds {
                self.bounds = bounds;
            }
            self.apply_bounds();
            self.mouse_passthrough = mouse_passthrough;
            self.apply_mouse_passthrough();
            self.set_visible(visible);
        }

        fn apply_theme(&self, dark: bool, bg: (u8, u8, u8, u8)) {
            let _ = self
                .webview
                .set_theme(if dark { Theme::Dark } else { Theme::Light });
            let _ = self.webview.set_background_color(bg);
        }
    }

    /// Owns every live tab's `WebView` alongside their shared `WebContext`.
    ///
    /// Field drop order is load-bearing: `tabs` MUST drop before `web_context` so the profile
    /// handle outlives every WebView2 controller.
    struct MultiTabHost {
        tabs: Vec<TabSlot>,
        active_tab: u64,
        web_context: WebContext,
        placeholder_hwnd: HWND,
        emit: EventSink,
        parent: Option<HWND>,
        visible: bool,
        mouse_passthrough: bool,
        bounds: HostRect,
        dark: bool,
        bg: (u8, u8, u8, u8),
    }

    impl MultiTabHost {
        fn new(
            placeholder_hwnd: HWND,
            profile: &Path,
            emit: EventSink,
            initial_tab_id: u64,
            initial_address: &str,
        ) -> Result<Self, String> {
            let web_context = WebContext::new(Some(profile.to_path_buf()));
            let mut host = Self {
                tabs: Vec::new(),
                active_tab: initial_tab_id,
                web_context,
                placeholder_hwnd,
                emit,
                parent: None,
                visible: false,
                mouse_passthrough: false,
                bounds: HostRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                dark: true,
                bg: (24, 24, 27, 255),
            };
            host.create_tab_slot(initial_tab_id, Some(initial_address), true)?;
            Ok(host)
        }

        fn first_hwnd(&self) -> isize {
            self.tabs
                .first()
                .map(|slot| slot.webview.hwnd().0 as isize)
                .unwrap_or(0)
        }

        fn tab_mut(&mut self, tab_id: Option<u64>) -> Option<&mut TabSlot> {
            let target = tab_id.unwrap_or(self.active_tab);
            self.tabs.iter_mut().find(|t| t.id == target)
        }

        fn create_tab_slot(
            &mut self,
            tab_id: u64,
            initial_address: Option<&str>,
            activate: bool,
        ) -> Result<(), String> {
            let emit_title = self.emit.clone();
            let loading = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let verified = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let title_verified = verified.clone();
            let emit_popup = self.emit.clone();
            let popup_enabled = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let popup_visible = popup_enabled.clone();
            let raw_parent = RawHwnd(self.placeholder_hwnd);
            let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
                .with_visible(false)
                .with_devtools(true)
                .with_background_color(self.bg)
                .with_bounds(Rect {
                    position: Position::Physical(PhysicalPosition::new(0, 0)),
                    size: Size::Physical(PhysicalSize::new(1, 1)),
                })
                .with_document_title_changed_handler(move |title| {
                    if title_verified.load(Ordering::Acquire) {
                        emit_title(BrowserHostEvent::Title { tab_id, title });
                    }
                })
                .with_new_window_req_handler(move |url, _features| {
                    if popup_visible.load(Ordering::Acquire) {
                        // A page-authored popup is not explicit consent to
                        // open a different local file. User address entry and
                        // workspace preview remain the validated file routes.
                        if is_browser_address(&url) && !is_file_address(&url) {
                            emit_popup(BrowserHostEvent::NewTabRequested { url });
                        }
                    }
                    NewWindowResponse::Deny
                });

            let webview = builder.build_as_child(&raw_parent).map_err(|error| {
                format!(
                    "WRY could not start WebView2 (is the WebView2 runtime installed?): {error}"
                )
            })?;
            let core_webview = webview.webview();
            let pending = Rc::new(RefCell::new(None));
            let history = Rc::new(RefCell::new(LinkHistory::default()));
            let automation_block = Rc::new(RefCell::new(Some(
                "No verified document is loaded in this tab.".into(),
            )));
            bind_navigation_events(
                tab_id,
                &core_webview,
                &self.emit,
                &pending,
                &history,
                &automation_block,
                &loading,
                &verified,
            )?;

            let mut slot = TabSlot {
                loading,
                verified,
                popup_enabled,
                id: tab_id,
                webview,
                core_webview,
                automation_block,
                pending,
                history,
                parent: None,
                visible: false,
                mouse_passthrough: false,
                bounds: HostRect {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: 1,
                },
                zoom: 1.0,
            };
            slot.apply_theme(self.dark, self.bg);

            if activate {
                for existing in &mut self.tabs {
                    if existing.visible {
                        existing.set_visible(false);
                    }
                }
                self.active_tab = tab_id;
                slot.sync_layout(
                    self.parent,
                    self.bounds,
                    self.mouse_passthrough,
                    self.visible,
                );
            } else {
                slot.set_visible(false);
            }

            let target_url = initial_address
                .map(str::trim)
                .filter(|u| !u.is_empty() && *u != "about:blank");
            if let Some(url) = target_url {
                start_explicit_navigation(&mut slot, url.to_owned(), None, &self.emit);
            } else {
                report_state(
                    tab_id,
                    &slot.core_webview,
                    &self.emit,
                    &slot.history.borrow(),
                );
            }

            self.tabs.push(slot);
            Ok(())
        }

        fn open_or_select_tab(
            &mut self,
            tab_id: u64,
            initial_address: Option<&str>,
            activate: bool,
        ) {
            if self.tabs.iter().any(|t| t.id == tab_id) {
                if activate {
                    self.select_tab(tab_id);
                }
                if let Some(url) = initial_address
                    .map(str::trim)
                    .filter(|u| !u.is_empty() && *u != "about:blank")
                {
                    self.navigate(Some(tab_id), url.to_string());
                }
                return;
            }
            if let Err(message) = self.create_tab_slot(tab_id, initial_address, activate) {
                fail_navigation(tab_id, &self.emit, message);
            }
        }

        fn select_tab(&mut self, tab_id: u64) {
            if !self.tabs.iter().any(|t| t.id == tab_id) {
                if let Err(message) = self.create_tab_slot(tab_id, None, true) {
                    fail_navigation(tab_id, &self.emit, message);
                }
                return;
            }
            self.active_tab = tab_id;
            let parent = self.parent;
            let bounds = self.bounds;
            let passthrough = self.mouse_passthrough;
            let visible = self.visible;
            let dark = self.dark;
            let bg = self.bg;
            for slot in &mut self.tabs {
                if slot.id == tab_id {
                    slot.apply_theme(dark, bg);
                    slot.sync_layout(parent, bounds, passthrough, visible);
                    let _ = slot.webview.zoom(slot.zoom);
                } else if slot.visible {
                    slot.set_visible(false);
                }
            }
        }

        fn close_tab(&mut self, tab_id: u64, fallback_active: Option<u64>) {
            if let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) {
                let mut slot = self.tabs.remove(pos);
                end_agent_navigation(&slot.pending, "Browser tab was closed.");
                slot.set_visible(false);
                drop(slot);
            }
            if let Some(next_id) = fallback_active {
                self.select_tab(next_id);
            } else if self.active_tab == tab_id
                && let Some(first_id) = self.tabs.first().map(|t| t.id)
            {
                self.select_tab(first_id);
            }
        }

        fn navigate(&mut self, tab_id: Option<u64>, address: String) {
            let target = tab_id.unwrap_or(self.active_tab);
            if !self.tabs.iter().any(|t| t.id == target) {
                if let Err(message) = self.create_tab_slot(target, Some(&address), true) {
                    fail_navigation(target, &self.emit, message);
                }
                return;
            }
            let emit = self.emit.clone();
            if let Some(slot) = self.tabs.iter_mut().find(|t| t.id == target) {
                start_explicit_navigation(slot, address, None, &emit);
            }
        }

        fn reparent(&mut self, parent: HWND) {
            self.parent = Some(parent);
            let bounds = self.bounds;
            let passthrough = self.mouse_passthrough;
            let visible = self.visible;
            if let Some(slot) = self.tab_mut(None) {
                slot.sync_layout(Some(parent), bounds, passthrough, visible);
            }
        }

        fn set_bounds(&mut self, bounds: HostRect) {
            if self.bounds == bounds {
                return;
            }
            self.bounds = bounds;
            if let Some(slot) = self.tab_mut(None) {
                slot.bounds = bounds;
                slot.apply_bounds();
            }
        }

        fn set_visible(&mut self, visible: bool) {
            self.visible = visible;
            let active = self.active_tab;
            for slot in &mut self.tabs {
                let want = visible && slot.id == active;
                if slot.visible != want {
                    slot.set_visible(want);
                }
            }
        }

        fn set_mouse_passthrough(&mut self, enabled: bool) {
            self.mouse_passthrough = enabled;
            if let Some(slot) = self.tab_mut(None) {
                slot.set_mouse_passthrough(enabled);
            }
        }

        fn set_theme(&mut self, dark: bool, bg: (u8, u8, u8, u8)) {
            self.dark = dark;
            self.bg = bg;
            for slot in &self.tabs {
                slot.apply_theme(dark, bg);
            }
        }

        fn shutdown(mut self) {
            for slot in &mut self.tabs {
                end_agent_navigation(&slot.pending, "Embedded browser closed during navigation.");
                slot.set_visible(false);
            }
            self.tabs.clear();
            drop(self.web_context);
        }
    }

    type EventSink = Arc<dyn Fn(BrowserHostEvent) + Send + Sync>;

    struct AgentNavigation {
        id: Option<u64>,
        requested_address: String,
        reply: BrowserReply,
    }

    type PendingNavigation = Rc<RefCell<Option<AgentNavigation>>>;

    fn source(webview: &ICoreWebView2) -> Option<String> {
        let mut raw = PWSTR::null();
        unsafe { webview.Source(&mut raw) }.ok()?;
        let address = take_pwstr(raw);
        is_browser_address(&address).then_some(address)
    }

    fn is_browser_address(address: &str) -> bool {
        address == "about:blank"
            || address.split_once("://").is_some_and(|(scheme, rest)| {
                !rest.is_empty()
                    && (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            })
            || quench_core::browser::is_safe_local_file_url(address)
    }

    // Chromium can hide the previous entry after an unactivated synthetic
    // link click. Retain one *verified native entry pair* from an approved
    // same-origin link; never enable arbitrary page-authored history.
    #[derive(Default)]
    struct LinkHistory {
        // Requested/native Source is not a committed document. A failed or
        // superseded navigation never becomes a verified address.
        committed_address: Option<String>,
        navigation_id: Option<u64>,
        navigation_address: Option<String>,
        requested_address: Option<String>,
        previous_document_verified: bool,
        retry_address: Option<String>,
        failure: Option<String>,
        approved_local_files: Vec<PathBuf>,
        serial: u64,
        intent: Option<LinkIntent>,
        edge: Option<LinkEdge>,
        travel: Option<LinkTravel>,
    }

    type SharedHistory = Rc<RefCell<LinkHistory>>;

    #[derive(Clone)]
    struct LinkPair {
        from: String,
        to: String,
    }

    struct LinkIntent {
        pair: LinkPair,
        deadline: Instant,
        navigation: Option<u64>,
        click_id: u64,
        confirmed: bool,
        completed: bool,
    }

    #[derive(Clone)]
    struct LinkEdge {
        pair: LinkPair,
        from_id: i64,
        to_id: i64,
    }

    struct LinkTravel {
        address: String,
        deadline: Instant,
        navigation: Option<u64>,
    }

    impl LinkHistory {
        fn starting(&mut self, id: u64, address: &str) {
            self.serial = self.serial.wrapping_add(1);
            let now = Instant::now();
            let travel = self.travel.as_mut().is_some_and(|request| {
                if now > request.deadline
                    || request.address != address
                    || request.navigation.is_some_and(|previous| previous != id)
                {
                    return false;
                }
                request.navigation = Some(id);
                true
            });
            if !travel {
                self.edge = None;
                self.travel = None;
            }
            if !self.intent.as_mut().is_some_and(|request| {
                if now > request.deadline
                    || request.pair.to != address
                    || request.navigation.is_some_and(|previous| previous != id)
                {
                    return false;
                }
                request.navigation = Some(id);
                true
            }) {
                self.intent = None;
            }
        }

        fn invalidate(&mut self) {
            self.serial = self.serial.wrapping_add(1);
            self.intent = None;
            self.edge = None;
            self.travel = None;
        }
    }

    fn history_pair_at(
        value: &Value,
        current_address: &str,
        adjacent_address: &str,
        delta: i32,
    ) -> Option<(i64, i64)> {
        if !matches!(delta, -1 | 1) {
            return None;
        }
        let index = usize::try_from(value.get("currentIndex")?.as_i64()?).ok()?;
        let entries = value.get("entries")?.as_array()?;
        let current = entries.get(index)?;
        let adjacent = entries.get(index.checked_add_signed(delta as isize)?)?;
        if current.get("url")?.as_str()? != current_address
            || adjacent.get("url")?.as_str()? != adjacent_address
        {
            return None;
        }
        let pair = (current.get("id")?.as_i64()?, adjacent.get("id")?.as_i64()?);
        (pair.0 != pair.1 && pair.0 > 0 && pair.1 > 0).then_some(pair)
    }

    fn read_native_history(webview: &ICoreWebView2, done: impl FnOnce(Value) + 'static) {
        let callback = RefCell::new(Some(done));
        let complete =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, output| {
                if let Some(done) = callback.borrow_mut().take()
                    && status.is_ok()
                    && let Ok(value) = serde_json::from_str(&output)
                {
                    done(value);
                }
                Ok(())
            }));
        unsafe {
            let _ = webview.CallDevToolsProtocolMethod(
                &HSTRING::from("Page.getNavigationHistory"),
                &HSTRING::from("{}"),
                &complete,
            );
        }
    }

    fn finish_history(
        tab_id: u64,
        webview: &ICoreWebView2,
        history: &SharedHistory,
        emit: &EventSink,
        id: u64,
        address: Option<&str>,
        success: bool,
    ) {
        let mut state = history.borrow_mut();
        if state
            .travel
            .as_ref()
            .is_some_and(|request| request.navigation == Some(id))
            && let Some(request) = state.travel.take()
            && (!success || Some(request.address.as_str()) != address)
        {
            state.edge = None;
        }
        if let Some(intent) = state.intent.as_mut()
            && intent.navigation == Some(id)
        {
            intent.completed = success && Some(intent.pair.to.as_str()) == address;
            if !intent.completed {
                state.intent = None;
            }
        }
        drop(state);
        verify_completed_link(tab_id, webview, history, emit);
    }

    fn verify_completed_link(
        tab_id: u64,
        webview: &ICoreWebView2,
        history: &SharedHistory,
        emit: &EventSink,
    ) {
        let mut state = history.borrow_mut();
        if !state
            .intent
            .as_ref()
            .is_some_and(|intent| intent.confirmed && intent.completed)
        {
            return;
        }
        let Some(intent) = state.intent.take() else {
            return;
        };
        let (serial, pair) = (state.serial, intent.pair);
        drop(state);
        let (sender, history, emit) = (webview.clone(), history.clone(), emit.clone());
        read_native_history(webview, move |value| {
            let Some((to_id, from_id)) = history_pair_at(&value, &pair.to, &pair.from, -1) else {
                return;
            };
            let mut state = history.borrow_mut();
            if state.serial != serial || source(&sender).as_deref() != Some(pair.to.as_str()) {
                return;
            }
            state.edge = Some(LinkEdge {
                pair,
                from_id,
                to_id,
            });
            report_state(tab_id, &sender, &emit, &state);
        });
    }

    fn finish_link_click(
        tab_id: u64,
        webview: &ICoreWebView2,
        history: &SharedHistory,
        emit: &EventSink,
        click_id: u64,
        confirmed: bool,
    ) {
        let mut state = history.borrow_mut();
        if let Some(intent) = state.intent.as_mut()
            && intent.click_id == click_id
        {
            if confirmed {
                intent.confirmed = true;
            } else {
                state.intent = None;
            }
        }
        drop(state);
        verify_completed_link(tab_id, webview, history, emit);
    }

    fn go_in_history(
        tab_id: u64,
        webview: &ICoreWebView2,
        history: &SharedHistory,
        emit: &EventSink,
        delta: i32,
    ) {
        if !matches!(delta, -1 | 1) {
            return;
        }
        let current = source(webview);
        let mut state = history.borrow_mut();
        state.intent = None;
        state.serial = state.serial.wrapping_add(1);
        let serial = state.serial;
        let edge = state.edge.clone();
        let step = edge.as_ref().and_then(|edge| {
            let (from, to, ids) = if delta < 0 {
                (&edge.pair.to, &edge.pair.from, (edge.to_id, edge.from_id))
            } else {
                (&edge.pair.from, &edge.pair.to, (edge.from_id, edge.to_id))
            };
            (current.as_ref() == Some(from)).then(|| (from.clone(), to.clone(), ids))
        });
        drop(state);
        let Some((from, to, ids)) = step else {
            let mut available = BOOL(0);
            unsafe {
                if delta < 0 && webview.CanGoBack(&mut available).is_ok() && available.as_bool() {
                    let _ = webview.GoBack();
                } else if delta > 0
                    && webview.CanGoForward(&mut available).is_ok()
                    && available.as_bool()
                {
                    let _ = webview.GoForward();
                }
            }
            return;
        };
        let (sender, history, emit) = (webview.clone(), history.clone(), emit.clone());
        read_native_history(webview, move |value| {
            let mut state = history.borrow_mut();
            if state.serial != serial || source(&sender).as_deref() != Some(from.as_str()) {
                return;
            }
            if history_pair_at(&value, &from, &to, delta) != Some(ids) {
                state.invalidate();
                report_state(tab_id, &sender, &emit, &state);
                return;
            }
            state.travel = Some(LinkTravel {
                address: to,
                deadline: Instant::now() + Duration::from_secs(3),
                navigation: None,
            });
            drop(state);
            // The manual dock invokes this fixed, host-private operation; an
            // agent never controls the entry id or requests a history traversal.
            let (callback_sender, callback_history, callback_emit) =
                (sender.clone(), history.clone(), emit.clone());
            let complete =
                CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, _| {
                    if status.is_err() {
                        invalidate_failed_travel(
                            tab_id,
                            &callback_sender,
                            &callback_history,
                            &callback_emit,
                            serial,
                        );
                    }
                    Ok(())
                }));
            let result = unsafe {
                sender.CallDevToolsProtocolMethod(
                    &HSTRING::from("Page.navigateToHistoryEntry"),
                    &HSTRING::from(json!({"entryId": ids.1}).to_string()),
                    &complete,
                )
            };
            if result.is_err() {
                invalidate_failed_travel(tab_id, &sender, &history, &emit, serial);
            }
        });
    }

    fn invalidate_failed_travel(
        tab_id: u64,
        webview: &ICoreWebView2,
        history: &SharedHistory,
        emit: &EventSink,
        serial: u64,
    ) {
        let mut state = history.borrow_mut();
        if state.serial == serial {
            state.invalidate();
            report_state(tab_id, webview, emit, &state);
        }
    }

    fn report_state(tab_id: u64, webview: &ICoreWebView2, emit: &EventSink, history: &LinkHistory) {
        let (mut back, mut forward) = (BOOL(0), BOOL(0));
        unsafe {
            let _ = webview.CanGoBack(&mut back);
            let _ = webview.CanGoForward(&mut forward);
        }
        let address = history.committed_address.clone();
        let edge = history.edge.as_ref();
        emit(BrowserHostEvent::State {
            tab_id,
            can_go_back: back.as_bool()
                || edge.is_some_and(|edge| address.as_ref() == Some(&edge.pair.to)),
            can_go_forward: forward.as_bool()
                || edge.is_some_and(|edge| address.as_ref() == Some(&edge.pair.from)),
            address,
        });
    }

    fn is_file_address(address: &str) -> bool {
        address
            .split_once(':')
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
    }

    fn loading_state(
        tab_id: u64,
        loading: &std::sync::atomic::AtomicBool,
        emit: &EventSink,
        value: bool,
    ) {
        loading.store(value, Ordering::Release);
        emit(BrowserHostEvent::Loading {
            tab_id,
            loading: value,
        });
    }

    fn report_title(tab_id: u64, sender: &ICoreWebView2, emit: &EventSink) {
        let mut raw = PWSTR::null();
        if unsafe { sender.DocumentTitle(&mut raw) }.is_ok() {
            emit(BrowserHostEvent::Title {
                tab_id,
                title: take_pwstr(raw),
            });
        }
    }

    fn start_explicit_navigation(
        slot: &mut TabSlot,
        address: String,
        reply: Option<BrowserReply>,
        emit: &EventSink,
    ) {
        end_agent_navigation(
            &slot.pending,
            "Navigation was superseded by a newer request.",
        );
        {
            let mut history = slot.history.borrow_mut();
            history.invalidate();
            history.navigation_id = None;
            history.navigation_address = None;
            history.requested_address = None;
            history.previous_document_verified = slot.verified.load(Ordering::Acquire);
            history.retry_address = Some(address.clone());
            history.failure = None;
        }
        slot.verified.store(false, Ordering::Release);
        *slot.automation_block.borrow_mut() =
            Some("Navigation is still in progress; do not inspect the preceding document.".into());
        loading_state(slot.id, &slot.loading, emit, true);
        let (address, local) = match prepare_address(&address) {
            Ok(prepared) => prepared,
            Err(message) => {
                if let Some(reply) = reply {
                    let _ = reply.send(Err(message.clone()));
                }
                let mut history = slot.history.borrow_mut();
                history.failure = Some(message.clone());
                history.previous_document_verified = false;
                drop(history);
                *slot.automation_block.borrow_mut() = Some(message.clone());
                loading_state(slot.id, &slot.loading, emit, false);
                fail_navigation(slot.id, emit, message);
                return;
            }
        };
        {
            let mut history = slot.history.borrow_mut();
            history.requested_address = Some(address.clone());
            history.retry_address = Some(address.clone());
            if let Some(local) = local
                && !history.approved_local_files.contains(&local)
            {
                // Bounded exact prior selections; not a directory grant.
                if history.approved_local_files.len() >= 32 {
                    history.approved_local_files.remove(0);
                }
                history.approved_local_files.push(local);
            }
        }
        if let Some(reply) = reply {
            *slot.pending.borrow_mut() = Some(AgentNavigation {
                id: None,
                requested_address: address.clone(),
                reply,
            });
        }
        if let Err(error) = unsafe { slot.core_webview.Navigate(&HSTRING::from(address)) } {
            let message = format!("Could not open the embedded browser address: {error}");
            let mut history = slot.history.borrow_mut();
            history.requested_address = None;
            history.previous_document_verified = false;
            history.failure = Some(message.clone());
            drop(history);
            *slot.automation_block.borrow_mut() = Some(message.clone());
            end_agent_navigation(&slot.pending, &message);
            loading_state(slot.id, &slot.loading, emit, false);
            fail_navigation(slot.id, emit, message);
        }
    }

    fn fail_navigation(tab_id: u64, emit: &EventSink, message: String) {
        emit(BrowserHostEvent::NavigationFailed { tab_id, message });
    }

    // WebView2 WebErrorStatus is a transport enum, NOT an HTTP status. An
    // interrupted 200 can leave a readable partial document; it is not verified.
    fn navigation_failure(success: bool, http: Option<i32>, status: i32) -> Option<String> {
        if let Some(code @ 400..=599) = http {
            let action = match code {
                401 | 407 => {
                    "Authentication is required. Leave this tab for the user; do not retry."
                }
                403 => {
                    "Access was refused. Stop; if the site offers verification, leave it for the user."
                }
                429 => "Rate limited. Stop here; do not retry or switch routes.",
                404 | 410 => "This page was not found. Use another official source if available.",
                _ => "This page is unavailable; do not treat its content as verified.",
            };
            return Some(format!("HTTP {code}: {action}"));
        }
        if success {
            return None;
        }
        let explanation = match status {
            0 => "Navigation failed for an unknown reason",
            1..=5 => "Certificate validation failed; do not bypass the warning",
            7 => "The connection timed out",
            8 => "The server returned an invalid response",
            9 => "Loading was interrupted; a partial document may remain in this tab",
            10 => "The connection was reset",
            11 => "The network disconnected",
            12 => "Could not connect to the server",
            13 => "The host name could not be resolved",
            14 => "Navigation was cancelled or superseded",
            15 => "The redirect failed",
            17 | 18 => "Authentication is required; leave this tab for the user",
            _ => "The browser could not complete navigation",
        };
        let http = http.map(|s| format!(", HTTP {s}")).unwrap_or_default();
        Some(format!("{explanation} (WebView2 {status}{http})."))
    }

    fn end_agent_navigation(pending: &PendingNavigation, message: &str) {
        if let Some(request) = pending.borrow_mut().take() {
            let _ = request.reply.send(Err(message.to_owned()));
        }
    }

    /// Install events on this STA; handlers never move a COM interface off the host thread.
    // Each delegate owns the same tab-local state, never a COM reference cycle.
    #[allow(clippy::too_many_arguments)]
    fn bind_navigation_events(
        tab_id: u64,
        webview: &ICoreWebView2,
        emit: &EventSink,
        pending: &PendingNavigation,
        history: &SharedHistory,
        automation_block: &Rc<RefCell<Option<String>>>,
        loading: &Arc<std::sync::atomic::AtomicBool>,
        verified: &Arc<std::sync::atomic::AtomicBool>,
    ) -> Result<(), String> {
        let (start_block, start_pending, start_emit, start_history, start_loading, start_verified) = (
            automation_block.clone(),
            pending.clone(),
            emit.clone(),
            history.clone(),
            loading.clone(),
            verified.clone(),
        );
        let start = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut id = 0;
            let mut uri = PWSTR::null();
            let mut redirected = BOOL(0);
            unsafe {
                args.IsRedirected(&mut redirected)?;
                args.NavigationId(&mut id)?;
                args.Uri(&mut uri)?;
            }
            let uri = take_pwstr(uri);
            let state = start_history.borrow();
            // After an explicit new command, a delayed start or redirect from
            // the previous document must not claim the new navigation.
            if (redirected.as_bool() && state.navigation_id != Some(id))
                || state
                    .requested_address
                    .as_ref()
                    .is_some_and(|target| !addresses_match(target, &uri))
            {
                unsafe {
                    args.SetCancel(true)?;
                }
                return Ok(());
            }
            let allowed = if is_file_address(&uri) {
                existing_local_file_target(&uri).and_then(|path| {
                    if state.approved_local_files.contains(&path) {Ok(())}
                    else {Err("Local file navigation requires an explicitly selected or workspace-validated file. Open this file directly to continue.".into())}
                })
            } else if is_browser_address(&uri) {
                Ok(())
            } else {
                Err(
                    "The embedded browser only opens HTTP, HTTPS, and local file:/// pages."
                        .to_owned(),
                )
            };
            drop(state);
            if let Err(message) = allowed {
                unsafe {
                    args.SetCancel(true)?;
                }
                let mut state = start_history.borrow_mut();
                state.navigation_id = None;
                state.navigation_address = None;
                state.requested_address = None;
                state.previous_document_verified = false;
                state.failure = Some(message.clone());
                drop(state);
                start_verified.store(false, Ordering::Release);
                *start_block.borrow_mut() = Some(message.clone());
                loading_state(tab_id, &start_loading, &start_emit, false);
                end_agent_navigation(&start_pending, &message);
                fail_navigation(tab_id, &start_emit, message);
                return Ok(());
            }
            {
                let mut state = start_history.borrow_mut();
                state.navigation_id = Some(id);
                state.navigation_address = Some(uri.clone());
                state.previous_document_verified |= start_verified.load(Ordering::Acquire);
                state.requested_address = None;
                state.failure = None;
                state.starting(id, &uri);
            }
            start_verified.store(false, Ordering::Release);
            *start_block.borrow_mut() = Some(
                "Navigation is still in progress; do not inspect the preceding document.".into(),
            );
            loading_state(tab_id, &start_loading, &start_emit, true);
            let mut pending = start_pending.borrow_mut();
            if let Some(request) = pending.as_mut() {
                match request.id {
                    None if addresses_match(&request.requested_address, &uri) => {
                        request.id = Some(id)
                    }
                    None => {}
                    Some(current) if current != id => {
                        if let Some(request) = pending.take() {
                            let _ = request.reply.send(Err("Navigation was superseded.".into()));
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        }));
        let (
            completion_pending,
            completion_emit,
            completion_history,
            completion_block,
            completion_loading,
            completion_verified,
        ) = (
            pending.clone(),
            emit.clone(),
            history.clone(),
            automation_block.clone(),
            loading.clone(),
            verified.clone(),
        );
        let completed = NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
            let (Some(sender), Some(args)) = (sender, args) else {
                return Ok(());
            };
            let mut id = 0;
            let mut success = BOOL(0);
            let mut error_status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
            unsafe {
                args.NavigationId(&mut id)?;
                args.IsSuccess(&mut success)?;
                let _ = args.WebErrorStatus(&mut error_status);
            }
            if completion_history.borrow().navigation_id != Some(id) {
                return Ok(());
            }
            let http_status = args
                .cast::<ICoreWebView2NavigationCompletedEventArgs2>()
                .ok()
                .and_then(|details| {
                    let mut status = 0;
                    unsafe { details.HttpStatusCode(&mut status) }
                        .ok()
                        .map(|_| status)
                })
                .filter(|s| *s > 0);
            let current = source(&sender);
            let message = navigation_failure(success.as_bool(), http_status, error_status.0)
                .or_else(|| {
                    current.is_none().then(|| {
                        "WebView2 did not report a supported completed document.".to_owned()
                    })
                });
            let succeeded = message.is_none();
            *completion_block.borrow_mut() = message.clone();
            {
                let mut state = completion_history.borrow_mut();
                state.navigation_id = None;
                state.navigation_address = None;
                state.requested_address = None;
                state.previous_document_verified = succeeded;
                state.failure = message.clone();
                if succeeded {
                    state.committed_address = current.clone();
                    state.retry_address = None;
                }
            }
            completion_verified.store(succeeded, Ordering::Release);
            loading_state(tab_id, &completion_loading, &completion_emit, false);
            finish_history(
                tab_id,
                &sender,
                &completion_history,
                &completion_emit,
                id,
                current.as_deref(),
                succeeded,
            );
            let mut pending = completion_pending.borrow_mut();
            if pending.as_ref().is_some_and(|r| r.id == Some(id))
                && let Some(request) = pending.take()
            {
                let response = match &message {
                    Some(error) => Err(error.clone()),
                    None => Ok(json!({"url":current,"navigationId":id,"httpStatus":http_status})),
                };
                let _ = request.reply.send(response);
            }
            drop(pending);
            if let Some(message) = message {
                // Only the latest ID reaches here; a cancelled one is an actual
                // failed current request, not a stale earlier completion.
                fail_navigation(tab_id, &completion_emit, message);
            } else {
                report_state(
                    tab_id,
                    &sender,
                    &completion_emit,
                    &completion_history.borrow(),
                );
                report_title(tab_id, &sender, &completion_emit);
            }
            Ok(())
        }));
        let (
            source_emit,
            source_pending,
            source_history,
            source_block,
            source_loading,
            source_verified,
        ) = (
            emit.clone(),
            pending.clone(),
            history.clone(),
            automation_block.clone(),
            loading.clone(),
            verified.clone(),
        );
        let source_changed = SourceChangedEventHandler::create(Box::new(move |sender, args| {
            let Some(sender) = sender else { return Ok(()) };
            let mut new_document = BOOL(1);
            if let Some(args) = args {
                unsafe {
                    args.IsNewDocument(&mut new_document)?;
                }
            }
            // SourceChanged for a new main-frame document is not a commit.
            // Same-document fragments/history preserve the verified document.
            if new_document.as_bool() {
                return Ok(());
            }
            let Some(address) = source(&sender) else {
                return Ok(());
            };
            let mut state = source_history.borrow_mut();
            let allowed = state.failure.is_none()
                && state
                    .committed_address
                    .as_deref()
                    .is_some_and(|prior| same_document_identity(prior, &address))
                && state
                    .requested_address
                    .as_ref()
                    .or(state.navigation_address.as_ref())
                    .is_none_or(|target| addresses_match(target, &address))
                && (source_verified.load(Ordering::Acquire) || state.previous_document_verified);
            if !allowed {
                return Ok(());
            }
            state.committed_address = Some(address.clone());
            state.requested_address = None;
            state.navigation_id = None;
            state.navigation_address = None;
            state.previous_document_verified = true;
            state.retry_address = None;
            if state
                .edge
                .as_ref()
                .is_some_and(|edge| address != edge.pair.from && address != edge.pair.to)
            {
                state.invalidate();
            }
            source_verified.store(true, Ordering::Release);
            *source_block.borrow_mut() = None;
            loading_state(tab_id, &source_loading, &source_emit, false);
            report_state(tab_id, &sender, &source_emit, &state);
            drop(state);
            let mut pending = source_pending.borrow_mut();
            if pending
                .as_ref()
                .is_some_and(|r| addresses_match(&r.requested_address, &address))
                && let Some(request) = pending.take()
            {
                let _ = request.reply.send(Ok(json!({"url":address})));
            }
            Ok(())
        }));
        let (history_emit, change_history, history_verified) =
            (emit.clone(), history.clone(), verified.clone());
        let history_changed = HistoryChangedEventHandler::create(Box::new(move |sender, _| {
            if let Some(sender) = sender
                && history_verified.load(Ordering::Acquire)
            {
                report_state(tab_id, &sender, &history_emit, &change_history.borrow());
            }
            Ok(())
        }));
        let mut token = 0;
        unsafe {
            webview
                .add_NavigationStarting(&start, &mut token)
                .and_then(|()| webview.add_NavigationCompleted(&completed, &mut token))
                .and_then(|()| webview.add_SourceChanged(&source_changed, &mut token))
                .and_then(|()| webview.add_HistoryChanged(&history_changed, &mut token))
        }
        .map_err(|error| format!("Could not observe WebView2 navigation: {error}"))
    }

    fn call_page_method(
        tab_id: u64,
        webview: &ICoreWebView2,
        method: String,
        params: Value,
        reply: BrowserReply,
        mut link_done: Option<Box<dyn FnOnce(bool)>>,
    ) {
        // Only the internal DOM tool handlers supply these fixed operations. No
        // generic CDP command runner or DevTools socket is available to the model.
        if !matches!(
            method.as_str(),
            "Runtime.evaluate" | "Page.captureScreenshot" | "Page.getLayoutMetrics"
        ) {
            let _ = reply.send(Err("Unsupported embedded browser operation.".into()));
            return;
        }
        if reply.is_closed() {
            if let Some(done) = link_done.take() {
                done(false);
            }
            return;
        }
        let link_done = Rc::new(RefCell::new(link_done));
        let callback_done = link_done.clone();
        let reply = Rc::new(RefCell::new(Some(reply)));
        let callback_reply = reply.clone();
        let complete =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, output| {
                let result = status
                    .map_err(|error| format!("Embedded browser operation failed: {error}"))
                    .and_then(|()| {
                        serde_json::from_str::<Value>(&output)
                            .map_err(|_| "Embedded browser returned invalid JSON.".to_owned())
                            .and_then(|mut data| {
                                data.as_object_mut()
                                    .ok_or_else(|| {
                                        "Embedded browser returned an invalid operation result."
                                            .to_owned()
                                    })?
                                    .insert("quenchTabId".into(), json!(tab_id));
                                Ok(data)
                            })
                    });
                let reply = callback_reply.borrow_mut().take();
                if let Some(done) = callback_done.borrow_mut().take() {
                    let confirmed = reply.as_ref().is_some_and(|reply| !reply.is_closed())
                        && result.as_ref().is_ok_and(|value: &Value| {
                            value["result"]["value"]["status"].as_str() == Some("CLICKED")
                                && value["result"]["value"]["native_default"].as_bool()
                                    == Some(true)
                        });
                    done(confirmed);
                }
                if let Some(reply) = reply {
                    let _ = reply.send(result);
                }
                Ok(())
            }));
        let rc = unsafe {
            webview.CallDevToolsProtocolMethod(
                &HSTRING::from(method),
                &HSTRING::from(params.to_string()),
                &complete,
            )
        };
        if rc.is_err()
            && let Some(done) = link_done.borrow_mut().take()
        {
            done(false);
        }
        if let Err(error) = rc
            && let Some(reply) = reply.borrow_mut().take()
        {
            let _ = reply.send(Err(format!(
                "Could not run the embedded browser operation: {error}"
            )));
        }
    }

    /// Host-thread entry point: initialise COM, build the multi-tab `wry` WebView2 stack, then
    /// pump messages and service commands until [`HostCommand::Close`].
    fn run_host(
        initial_tab_id: u64,
        initial_address: &str,
        profile: &Path,
        emit: EventSink,
        ready_tx: &Sender<Result<isize, String>>,
        cmd_rx: &Receiver<HostCommand>,
    ) {
        // Safety: `CoInitializeEx` is per-thread; the matching `CoUninitialize` runs on exit.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if com.is_err() {
            let _ = ready_tx.send(Err(
                "COM could not be initialised on the browser thread".to_string()
            ));
            return;
        }

        let placeholder_hwnd = match create_host_window() {
            Ok(hwnd) => hwnd,
            Err(error) => {
                let _ = ready_tx.send(Err(error));
                com_guard();
                return;
            }
        };
        let mut host = match MultiTabHost::new(
            placeholder_hwnd,
            profile,
            emit.clone(),
            initial_tab_id,
            initial_address,
        ) {
            Ok(host) => host,
            Err(error) => {
                let _ = ready_tx.send(Err(error));
                destroy(placeholder_hwnd);
                com_guard();
                return;
            }
        };

        let _ = ready_tx.send(Ok(host.first_hwnd()));

        // Command loop. The Win32 queue is pumped between commands so WebView2 keeps painting
        // and keeps dispatching its own callbacks on this thread. Consecutive `SetBounds`
        // messages are coalesced so rapid 144Hz–240Hz splitter drags never build a backlog.
        let mut queued = VecDeque::<HostCommand>::new();
        loop {
            pump_messages();
            let next = if let Some(cmd) = queued.pop_front() {
                Ok(cmd)
            } else {
                cmd_rx.recv_timeout(PUMP_INTERVAL)
            };
            match next {
                Ok(HostCommand::OpenTab {
                    tab_id,
                    initial_address,
                    activate,
                }) => {
                    host.open_or_select_tab(tab_id, initial_address.as_deref(), activate);
                }
                Ok(HostCommand::SelectTab { tab_id }) => {
                    host.select_tab(tab_id);
                }
                Ok(HostCommand::CloseTab {
                    tab_id,
                    fallback_active,
                }) => {
                    host.close_tab(tab_id, fallback_active);
                }
                Ok(HostCommand::Navigate { tab_id, address }) => {
                    host.navigate(tab_id, address);
                }
                Ok(HostCommand::NavigateForAgent(tab_id, address, reply)) => {
                    if reply.is_closed() {
                        continue;
                    }
                    // Only explicit navigation may materialize its exact
                    // same-owner tab. Reads/clicks never redirect to a new tab.
                    let active_id = tab_id.unwrap_or(host.active_tab);
                    if tab_id.is_some() && !host.tabs.iter().any(|t| t.id == active_id) {
                        if let Err(message) = host.create_tab_slot(active_id, None, true) {
                            fail_navigation(active_id, &emit, message.clone());
                            let _ = reply.send(Err(message));
                            continue;
                        }
                    } else if tab_id.is_some() && host.active_tab != active_id {
                        host.select_tab(active_id);
                    }
                    if let Some(slot) = host.tab_mut(Some(active_id)) {
                        start_explicit_navigation(slot, address, Some(reply), &emit);
                    } else {
                        let _ = reply.send(Err("No active browser tab is open.".into()));
                    }
                }
                Ok(HostCommand::DevTools(method, mut params, reply)) => {
                    let active_id = host.active_tab;
                    if let Some(slot) = host.tab_mut(None) {
                        // Controls prepared on another tab cannot act, even at the same URL.
                        if let Some(expected) = params
                            .as_object_mut()
                            .and_then(|p| p.remove("quenchExpectedTab"))
                            && expected.as_u64() != Some(active_id)
                        {
                            let _ = reply.send(Err(
                                "Browser tab changed; inspect the current tab before acting."
                                    .into(),
                            ));
                            continue;
                        }
                        // Do not read a stale document or an error page after navigation failed.
                        // A successful user-driven main frame navigation clears this per-tab gate.
                        if let Some(reason) = slot.automation_block.borrow().as_ref() {
                            let _ = reply.send(Err(reason.clone()));
                            continue;
                        }
                        let core_webview = slot.core_webview.clone();
                        let history = slot.history.clone();
                        let mut done = None::<Box<dyn FnOnce(bool)>>;
                        if method == "Runtime.evaluate"
                            && let Some(hint) = params
                                .as_object_mut()
                                .and_then(|map| map.remove("linkHistory"))
                            && !reply.is_closed()
                            && let Some((from, to)) = hint["from"].as_str().zip(hint["to"].as_str())
                            && from != to
                            && is_browser_address(to)
                            && source(&core_webview).as_deref() == Some(from)
                        {
                            let mut state = history.borrow_mut();
                            state.serial = state.serial.wrapping_add(1);
                            let click_id = state.serial;
                            state.intent = Some(LinkIntent {
                                pair: LinkPair {
                                    from: from.to_owned(),
                                    to: to.to_owned(),
                                },
                                deadline: Instant::now() + Duration::from_secs(3),
                                navigation: None,
                                click_id,
                                confirmed: false,
                                completed: false,
                            });
                            let (webview, history, emit) =
                                (core_webview.clone(), history.clone(), emit.clone());
                            done = Some(Box::new(move |confirmed| {
                                finish_link_click(
                                    active_id, &webview, &history, &emit, click_id, confirmed,
                                );
                            }));
                        }
                        call_page_method(active_id, &core_webview, method, params, reply, done);
                    } else {
                        let _ = reply.send(Err("No active browser tab is open.".into()));
                    }
                }
                Ok(HostCommand::Go { tab_id, delta }) => {
                    let target = tab_id.unwrap_or(host.active_tab);
                    if let Some(slot) = host.tab_mut(Some(target)) {
                        end_agent_navigation(
                            &slot.pending,
                            "Navigation was superseded by browser history.",
                        );
                        go_in_history(target, &slot.core_webview, &slot.history, &emit, delta);
                    }
                }
                Ok(HostCommand::Reload { tab_id }) => {
                    if let Some(slot) = host.tab_mut(tab_id) {
                        let retry = slot.history.borrow().retry_address.clone();
                        if let Some(address) = retry {
                            start_explicit_navigation(slot, address, None, &emit);
                        } else {
                            slot.history.borrow_mut().invalidate();
                            end_agent_navigation(
                                &slot.pending,
                                "Navigation was superseded by a reload.",
                            );
                            if let Err(error) = slot.webview.reload() {
                                fail_navigation(
                                    slot.id,
                                    &emit,
                                    format!("Could not reload the embedded page: {error}"),
                                );
                            }
                        }
                    }
                }
                Ok(HostCommand::SetBounds(mut bounds)) => {
                    while let Ok(more) = cmd_rx.try_recv() {
                        match more {
                            HostCommand::SetBounds(newer) => bounds = newer,
                            other => {
                                queued.push_back(other);
                                break;
                            }
                        }
                    }
                    host.set_bounds(bounds);
                }
                Ok(HostCommand::Reparent(parent)) => {
                    host.reparent(HWND(parent as *mut _));
                }
                Ok(HostCommand::SetVisible(visible)) => host.set_visible(visible),
                Ok(HostCommand::ReplayState) => {
                    for tab in &host.tabs {
                        report_state(tab.id, &tab.core_webview, &host.emit, &tab.history.borrow());
                        if tab.verified.load(Ordering::Acquire) {
                            report_title(tab.id, &tab.core_webview, &host.emit);
                        }
                        (host.emit)(BrowserHostEvent::Loading {
                            tab_id: tab.id,
                            loading: tab.loading.load(Ordering::Acquire),
                        });
                        if let Some(message) = tab.history.borrow().failure.as_ref() {
                            fail_navigation(tab.id, &host.emit, message.clone());
                        }
                    }
                }
                Ok(HostCommand::Park(done)) => {
                    host.set_visible(false);
                    let _ = done.send(());
                }
                Ok(HostCommand::SetMousePassthrough(enabled)) => {
                    host.set_mouse_passthrough(enabled);
                }
                Ok(HostCommand::OpenDevTools { tab_id }) => {
                    if let Some(slot) = host.tab_mut(tab_id) {
                        slot.webview.open_devtools();
                    }
                }
                Ok(HostCommand::SetZoom { tab_id, factor }) => {
                    let clamped = factor.clamp(0.5, 2.0);
                    if let Some(slot) = host.tab_mut(tab_id) {
                        slot.zoom = clamped;
                        let _ = slot.webview.zoom(clamped);
                    }
                }
                Ok(HostCommand::SetTheme { dark, bg }) => {
                    host.set_theme(dark, bg);
                }
                Ok(HostCommand::Close) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }

        host.shutdown();
        destroy(placeholder_hwnd);
        com_guard();
    }

    /// Releases this thread's COM apartment on exit.
    fn com_guard() {
        unsafe {
            windows::Win32::System::Com::CoUninitialize();
        }
    }

    /// Creates a hidden placeholder parent window so `wry::WebViewBuilder::build_as_child`
    /// can initialise before GPUI reports its top-level HWND — and so background sessions get a
    /// realistic desktop viewport for `Page.captureScreenshot` and `Page.getLayoutMetrics`.
    fn create_host_window() -> Result<HWND, String> {
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                &HSTRING::from(HOST_WINDOW_TITLE),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                1280,
                800,
                None,
                None,
                None,
                None,
            )
        }
        .map_err(|error| format!("could not create the browser host window: {error}"))
    }

    fn destroy(hwnd: HWND) {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
    }

    /// Drains every pending Win32 message so WebView2 keeps painting and delivering callbacks.
    fn pump_messages() {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        use tokio::sync::{mpsc, oneshot};

        #[test]
        fn embedded_navigation_accepts_only_web_addresses_and_the_initial_blank_page() {
            assert!(is_browser_address("https://example.test/path"));
            assert!(is_browser_address("http://127.0.0.1:32123/"));
            assert!(is_browser_address("about:blank"));
            assert!(is_browser_address("file:///C:/vibecode/pelican-bike.html"));
            assert!(is_browser_address("file:///tmp/demo.html"));
            assert!(!is_browser_address("file://evil.example/share/a.html"));
            assert!(!is_browser_address("file:///"));
            assert!(!is_browser_address("custom:show"));
            assert!(!is_browser_address("javascript:alert(1)"));
        }

        #[test]
        fn link_history_requires_adjacent_ids_and_clears_on_divergence() {
            let one = "https://example.test/one";
            let two = "https://example.test/two";
            let other = "https://example.test/other";
            let response = json!({
                "currentIndex": 2,
                "entries": [{"url": one, "id": 11}, {"url": other, "id": 12}, {"url": two, "id": 13}],
            });
            assert_eq!(history_pair_at(&response, two, one, -1), None);
            assert_eq!(history_pair_at(&response, two, other, -1), Some((13, 12)));
            assert_eq!(history_pair_at(&response, two, one, 1), None);
            assert_eq!(history_pair_at(&response, two, other, -2), None);
            let mut state = LinkHistory {
                edge: Some(LinkEdge {
                    pair: LinkPair {
                        from: one.into(),
                        to: two.into(),
                    },
                    from_id: 11,
                    to_id: 13,
                }),
                ..Default::default()
            };
            state.starting(9, other);
            assert!(state.edge.is_none());
        }

        async fn wait_for_page(
            events: &mut mpsc::UnboundedReceiver<BrowserHostEvent>,
            url: &str,
            can_back: bool,
            can_forward: bool,
        ) {
            tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    match events.recv().await.expect("browser host still running") {
                        BrowserHostEvent::State {
                            address: Some(address),
                            can_go_back,
                            can_go_forward,
                            ..
                        } if address == url
                            && can_go_back == can_back
                            && can_go_forward == can_forward =>
                        {
                            return;
                        }
                        BrowserHostEvent::NavigationFailed { message, .. } => panic!("{message}"),
                        _ => {}
                    }
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "native browser did not report {url} (back={can_back}, forward={can_forward})"
                )
            });
        }

        async fn evaluate_fixture(
            host: &BrowserHost,
            expression: &str,
            history: Option<(&str, &str)>,
        ) -> Value {
            let (reply, receiver) = oneshot::channel();
            let mut params = json!({"expression": expression, "returnByValue": true});
            if let Some((from, to)) = history {
                params["linkHistory"] = json!({"from": from, "to": to});
            }
            host.call_devtools("Runtime.evaluate".into(), params, reply);
            tokio::time::timeout(Duration::from_secs(12), receiver)
                .await
                .expect("WebView2 callback")
                .expect("response sender")
                .expect("fixture evaluation")
        }

        #[test]
        fn native_navigation_distinguishes_transport_http_and_user_intervention() {
            assert!(
                navigation_failure(false, None, 0)
                    .unwrap()
                    .contains("unknown")
            );
            assert!(
                navigation_failure(false, Some(200), 9)
                    .unwrap()
                    .contains("interrupted")
            );
            assert!(
                navigation_failure(false, None, 14)
                    .unwrap()
                    .contains("cancelled")
            );
            assert!(
                navigation_failure(true, Some(403), 0)
                    .unwrap()
                    .contains("refused")
            );
            assert!(
                navigation_failure(false, Some(429), 0)
                    .unwrap()
                    .contains("Rate limited")
            );
            assert!(navigation_failure(true, None, 0).is_none());
        }

        async fn wait_committed(
            events: &mut mpsc::UnboundedReceiver<BrowserHostEvent>,
            tab: u64,
            expected: &str,
        ) {
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    match events.recv().await.expect("browser fixture host alive") {
                        BrowserHostEvent::State {
                            tab_id,
                            address: Some(url),
                            ..
                        } if tab_id == tab && addresses_match(&url, expected) => return,
                        BrowserHostEvent::NavigationFailed { tab_id, message } if tab_id == tab => {
                            panic!("{message}")
                        }
                        _ => {}
                    }
                }
            })
            .await
            .expect("committed local fixture");
        }

        #[tokio::test]
        #[ignore = "requires installed Windows WebView2 runtime"]
        async fn hidden_webview_unicode_file_commit_failure_retry_and_last_tab_recovery() {
            // Native host, own disposable profile and synthetic local files only.
            let dir = tempfile::tempdir().unwrap();
            let first = dir.path().join("中文 简历.html");
            let second = dir.path().join("中文 100% #1.html");
            let missing = dir.path().join("尚不存在.html");
            let third = dir.path().join("not-approved.html");
            std::fs::write(&first,"<!doctype html><meta charset=utf-8><title>UTF8 fixture</title><p id='marker'>first</p><a id='part'>part</a>").unwrap();
            std::fs::write(&second,"<!doctype html><meta charset=utf-8><title>percent hash</title><p id='marker'>second</p>").unwrap();
            std::fs::write(&third, "<title>unapproved</title>").unwrap();
            let first = quench_core::browser::path_to_file_url(&first).unwrap();
            let second = quench_core::browser::path_to_file_url(&second).unwrap();
            let missing_url = quench_core::browser::path_to_file_url(&missing).unwrap();
            let third = quench_core::browser::path_to_file_url(&third).unwrap();
            let (tx, mut events) = mpsc::unbounded_channel();
            let host = BrowserHost::spawn_with_profile(
                7,
                "about:blank",
                dir.path().join("wv"),
                Arc::new(move |e| {
                    let _ = tx.send(e);
                }),
            )
            .unwrap();

            // Manual address-bar navigation, not a DOM-only substitute.
            host.navigate(Some(7), first.clone());
            wait_committed(&mut events, 7, &first).await;
            let result =
                evaluate_fixture(&host, "document.querySelector('#marker').textContent", None)
                    .await;
            assert_eq!(result["result"]["value"], "first");

            // Same-document fragment via native Page.navigate must complete and
            // preserve the file identity; a file query is also a URL component.
            for url in [
                format!("{first}#part"),
                format!("{first}?mode=1#part"),
                second.clone(),
            ] {
                let (reply, rx) = oneshot::channel();
                host.navigate_for_agent(Some(7), url.clone(), reply);
                let result = tokio::time::timeout(Duration::from_secs(15), rx)
                    .await
                    .expect("native navigation reply")
                    .unwrap()
                    .unwrap();
                assert!(addresses_match(result["url"].as_str().unwrap(), &url));
            }
            let result =
                evaluate_fixture(&host, "document.querySelector('#marker').textContent", None)
                    .await;
            assert_eq!(result["result"]["value"], "second");

            // A missing file is an explicit error, and the agent cannot inspect
            // the previous document as if the failed navigation had loaded.
            while events.try_recv().is_ok() {}
            let (reply, rx) = oneshot::channel();
            host.navigate_for_agent(Some(7), missing_url.clone(), reply);
            assert!(
                tokio::time::timeout(Duration::from_secs(5), rx)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap_err()
                    .contains("does not exist")
            );
            let (reply, rx) = oneshot::channel();
            host.call_devtools(
                "Runtime.evaluate".into(),
                json!({"expression":"document.title","returnByValue":true}),
                reply,
            );
            assert!(rx.await.unwrap().unwrap_err().contains("does not exist"));
            while let Ok(e) = events.try_recv() {
                assert!(
                    !matches!(e,BrowserHostEvent::State{address:Some(url),..} if addresses_match(&url,&missing_url))
                );
            }
            std::fs::write(
                &missing,
                "<title>created after failure</title><p id='marker'>retry</p>",
            )
            .unwrap();
            host.reload(Some(7));
            wait_committed(&mut events, 7, &missing_url).await;
            assert_eq!(
                evaluate_fixture(&host, "document.querySelector('#marker').textContent", None)
                    .await["result"]["value"],
                "retry"
            );

            // A page's attempted cross-file main-frame navigation is not a
            // new explicit file grant. Explicit user navigation still works.
            let expression = format!("setTimeout(()=>location.href={},0); true", json!(third));
            let _ = evaluate_fixture(&host, &expression, None).await;
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    if let BrowserHostEvent::NavigationFailed { message, .. } =
                        events.recv().await.unwrap()
                    {
                        assert!(message.contains("explicitly selected"));
                        break;
                    }
                }
            })
            .await
            .expect("cross-file navigation blocked");
            host.navigate(Some(7), third.clone());
            wait_committed(&mut events, 7, &third).await;

            // Reproduce the native last-tab closure, then the same-owner
            // explicit Page.navigate targeting the replacement backing ID.
            host.close_tab(7, None);
            let (reply, rx) = oneshot::channel();
            host.navigate_for_agent(Some(8), first.clone(), reply);
            let result = tokio::time::timeout(Duration::from_secs(15), rx)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(addresses_match(result["url"].as_str().unwrap(), &first));
            let (reply, rx) = oneshot::channel();
            host.call_devtools(
                "Runtime.evaluate".into(),
                json!({"expression":"document.title","returnByValue":true,"quenchExpectedTab":7}),
                reply,
            );
            assert!(rx.await.unwrap().unwrap_err().contains("tab changed"));
            host.navigate(Some(8), second.clone());
            wait_committed(&mut events, 8, &second).await;
            assert_eq!(
                evaluate_fixture(&host, "document.querySelector('#marker').textContent", None)
                    .await["result"]["value"],
                "second"
            );
        }

        /// The fixture only serves loopback HTML to its own hidden disposable profile.
        /// No OS clicks, outside network requests, or real challenges.
        #[tokio::test]
        #[ignore = "requires installed Windows WebView2 runtime"]
        async fn hidden_webview_prices_verification_and_tab_identity() {
            let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", local.local_addr().unwrap());
            let serving = tokio::spawn(async move {
                while let Ok((mut socket, _)) = local.accept().await {
                    tokio::spawn(async move {
                        let mut buf = [0u8; 2048];
                        let n = socket.read(&mut buf).await.unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let (status, body) = if req.starts_with("GET /verify ") {
                            (
                                "200 OK",
                                "<title>Just a moment</title><h1>Verify you are human</h1>",
                            )
                        } else if req.starts_with("GET /prices ") {
                            (
                                "200 OK",
                                "<title>Demo</title><p>Loading...</p><script>setTimeout(()=>document.querySelector('p').textContent='Synthetic plan: USD 7 per month',500)</script>",
                            )
                        } else {
                            ("429 Too Many Requests", "<h1>Too many requests</h1>")
                        };
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                    });
                }
            });
            let profile = tempfile::tempdir().unwrap();
            let host = BrowserHost::spawn_with_profile(
                7,
                "about:blank",
                profile.path().join("wv"),
                Arc::new(|_| {}),
            )
            .unwrap();
            const READ: &str = include_str!("../../quench-core/src/browser_page_read.js");
            const GATE: &str = include_str!("../../quench-core/src/browser_page_gate.js");
            let expr = format!("({READ})(({GATE}), '', 'USD 7', 1000, 3500)");
            let read = |target: u64| {
                let (tx, rx) = oneshot::channel();
                host.call_devtools("Runtime.evaluate".into(),json!({"expression":expr,"returnByValue":true,"awaitPromise":true,"quenchExpectedTab":target}),tx);
                rx
            };
            let nav = |path: &str| {
                let (tx, rx) = oneshot::channel();
                host.navigate_for_agent(None, format!("{origin}/{path}"), tx);
                rx
            };
            nav("verify").await.unwrap().unwrap();
            let result = read(7).await.unwrap().unwrap();
            assert_eq!(result["quenchTabId"], 7);
            let blocked: Value =
                serde_json::from_str(result["result"]["value"].as_str().unwrap()).unwrap();
            assert_eq!(blocked["state"], "human_verification_required");
            assert_eq!(blocked["found"], false);
            assert!(blocked.get("text").is_none());
            assert!(read(8).await.unwrap().unwrap_err().contains("tab changed"));
            assert!(
                nav("limited")
                    .await
                    .unwrap()
                    .unwrap_err()
                    .contains("HTTP 429")
            );
            assert!(read(7).await.unwrap().unwrap_err().contains("HTTP 429"));
            // A fresh, ordinary top-level navigation resumes normal reading. This never
            // drives the verification interstitial.
            nav("prices").await.unwrap().unwrap();
            let result = read(7).await.unwrap().unwrap();
            let rendered: Value =
                serde_json::from_str(result["result"]["value"].as_str().unwrap()).unwrap();
            assert_eq!(rendered["state"], "visible_text");
            assert_eq!(rendered["text"], "Synthetic plan: USD 7 per month");
            drop(host);
            serving.abort();
        }

        #[tokio::test]
        #[ignore = "requires installed Windows WebView2 runtime"]
        async fn hidden_webview_superseded_navigation_cannot_commit_or_fail_newer_page() {
            let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", local.local_addr().unwrap());
            let (slow_started, mut started) = mpsc::unbounded_channel();
            let serving = tokio::spawn(async move {
                while let Ok((mut socket, _)) = local.accept().await {
                    let slow_started = slow_started.clone();
                    tokio::spawn(async move {
                        let mut request = [0u8; 2048];
                        let n = socket.read(&mut request).await.unwrap_or(0);
                        let request = String::from_utf8_lossy(&request[..n]);
                        let (status, body) = if request.starts_with("GET /slow ") {
                            let _ = slow_started.send(());
                            tokio::time::sleep(Duration::from_millis(800)).await;
                            ("500 Internal Server Error", "old failed document")
                        } else if request.starts_with("GET /fast ") {
                            ("200 OK", "<title>new verified document</title>")
                        } else {
                            ("404 Not Found", "")
                        };
                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                    });
                }
            });
            let profile = tempfile::tempdir().unwrap();
            let (send_event, mut events) = mpsc::unbounded_channel();
            let host = BrowserHost::spawn_with_profile(
                1,
                "about:blank",
                profile.path().join("wv2"),
                Arc::new(move |event| {
                    let _ = send_event.send(event);
                }),
            )
            .unwrap();
            let (old_reply, old) = oneshot::channel();
            host.navigate_for_agent(Some(1), format!("{origin}/slow"), old_reply);
            tokio::time::timeout(Duration::from_secs(12), started.recv())
                .await
                .expect("old request reached loopback fixture")
                .unwrap();
            let (new_reply, new) = oneshot::channel();
            let fast = format!("{origin}/fast");
            host.navigate_for_agent(Some(1), fast.clone(), new_reply);
            let old_error = old.await.unwrap().unwrap_err();
            assert!(old_error.contains("superseded"));
            let new = tokio::time::timeout(Duration::from_secs(12), new)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(new["url"], fast);
            wait_committed(&mut events, 1, &fast).await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            while let Ok(event) = events.try_recv() {
                match event {
                    BrowserHostEvent::NavigationFailed { tab_id: 1, message } => {
                        panic!("stale failure replaced new document: {message}");
                    }
                    BrowserHostEvent::State {
                        tab_id: 1,
                        address: Some(url),
                        ..
                    } => {
                        assert_eq!(url, fast);
                    }
                    _ => {}
                }
            }
            let verified = evaluate_fixture(&host, "document.title", None).await;
            assert_eq!(verified["result"]["value"], "new verified document");
            drop(host);
            serving.abort();
        }

        /// This test creates only a hidden, disposable WebView2 profile and a
        /// loopback fixture. It never takes focus or uses the desktop pointer.
        #[tokio::test]
        #[ignore = "requires installed Windows WebView2 runtime"]
        async fn hidden_webview_loads_fixture_and_reports_native_history() {
            let local = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", local.local_addr().unwrap());
            let serving = tokio::spawn(async move {
                while let Ok((mut socket, _)) = local.accept().await {
                    tokio::spawn(async move {
                        let mut request = [0_u8; 2048];
                        let received =
                            tokio::time::timeout(Duration::from_secs(1), socket.read(&mut request))
                                .await
                                .ok()
                                .and_then(Result::ok)
                                .unwrap_or(0);
                        let request = String::from_utf8_lossy(&request[..received]);
                        let (status, body) = if request.starts_with("GET /one ") {
                            (
                                "200 OK",
                                "<!doctype html><title>Quench native one</title><a id=next href=/two>Open two</a>",
                            )
                        } else if request.starts_with("GET /two ") {
                            (
                                "200 OK",
                                "<!doctype html><title>Quench native two</title><h1>Native fixture marker</h1>",
                            )
                        } else {
                            ("404 Not Found", "")
                        };
                        if request.starts_with("GET /start ") {
                            let _ = socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /one\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                            return;
                        }
                        let reply = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = socket.write_all(reply.as_bytes()).await;
                    });
                }
            });
            let profile = tempfile::tempdir().unwrap();
            let (send_event, mut events) = mpsc::unbounded_channel();
            let host = BrowserHost::spawn_with_profile(
                1,
                "about:blank",
                profile.path().join("wv2"),
                Arc::new(move |event| {
                    let _ = send_event.send(event);
                }),
            )
            .expect("hidden disposable WebView2");
            let one = format!("{origin}/one");
            let two = format!("{origin}/two");
            let (reply, receiver) = oneshot::channel();
            host.navigate_for_agent(None, format!("{origin}/start"), reply);
            let response = tokio::time::timeout(Duration::from_secs(12), receiver)
                .await
                .expect("navigation completed")
                .expect("response sender")
                .expect("native navigation");
            assert_eq!(response["url"], one);
            wait_for_page(&mut events, &one, false, false).await;
            let result = evaluate_fixture(&host, "document.title", None).await;
            assert_eq!(result["result"]["value"], "Quench native one");

            // A real synthetic DOM click on a fresh WebView2 document, without
            // manufacturing user activation or touching the desktop pointer.
            let clicked = evaluate_fixture(
                &host,
                "(() => { let event; window.addEventListener('click', e => event=e, {capture:true, once:true}); document.getElementById('next').click(); return {status:'CLICKED', native_default:!!event && !event.defaultPrevented}; })()",
                Some((&one, &two)),
            )
            .await;
            assert_eq!(clicked["result"]["value"]["status"], "CLICKED");
            wait_for_page(&mut events, &two, true, false).await;
            host.go(None, -1);
            wait_for_page(&mut events, &one, false, true).await;
            host.go(None, 1);
            wait_for_page(&mut events, &two, true, false).await;
            // A host reused from another tab must still deliver navigation
            // receipts while the blank active slot is hidden for its GPUI hint.
            host.open_tab(2, None, true);
            host.set_visible(false);
            let (reply, receiver) = oneshot::channel();
            host.navigate_for_agent(Some(2), one.clone(), reply);
            let response = tokio::time::timeout(Duration::from_secs(12), receiver)
                .await
                .expect("hidden blank-tab navigation completed")
                .expect("response sender")
                .expect("native navigation");
            assert_eq!(response["url"], one);
            wait_for_page(&mut events, &one, false, false).await;
            let title = evaluate_fixture(&host, "document.title", None).await;
            assert_eq!(title["result"]["value"], "Quench native one");
            drop(host);
            serving.abort();
        }
    }
}

#[cfg(windows)]
pub use imp::{BrowserHost, HostRect};

/// Placeholder for non-Windows builds.
///
/// The embedded panel is backed by Microsoft WebView2, which only exists on Windows. Every
/// method is a no-op so the panel code compiles unchanged, while
/// [`BROWSER_PANEL_SUPPORTED`] stays `false` and the UI refuses to open the panel.
#[cfg(not(windows))]
pub struct BrowserHost {
    _private: (),
}

#[cfg(not(windows))]
impl BrowserHost {
    /// Always fails: there is no web engine to host.
    pub(crate) fn spawn(
        _initial_tab_id: u64,
        _initial_address: &str,
        #[cfg(test)] _fixture_profile: &std::path::Path,
        _on_event: impl Fn(BrowserHostEvent) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Err("the embedded browser panel needs WebView2, which is Windows only".to_string())
    }

    /// Always `0`; no host window exists.
    pub fn hwnd(&self) -> isize {
        0
    }

    pub(crate) fn is_running(&self) -> bool {
        false
    }

    /// Ignored on this platform.
    pub fn open_tab(&self, _tab_id: u64, _initial_address: Option<String>, _activate: bool) {}

    /// Ignored on this platform.
    pub fn select_tab(&self, _tab_id: u64) {}

    /// Ignored on this platform.
    pub fn close_tab(&self, _tab_id: u64, _fallback_active: Option<u64>) {}

    /// Ignored on this platform.
    pub fn navigate(&self, _tab_id: Option<u64>, _address: impl Into<String>) {}

    /// Ignored on this platform.
    pub fn reload(&self, _tab_id: Option<u64>) {}

    pub(crate) fn go(&self, _tab_id: Option<u64>, _delta: i32) {}

    pub(crate) fn navigate_for_agent(
        &self,
        _tab_id: Option<u64>,
        _address: String,
        reply: BrowserReply,
    ) {
        let _ = reply.send(Err("Embedded browser is only available on Windows.".into()));
    }

    pub(crate) fn call_devtools(&self, _method: String, _params: Value, reply: BrowserReply) {
        let _ = reply.send(Err("Embedded browser is only available on Windows.".into()));
    }

    /// Ignored on this platform.
    pub fn set_bounds(&self, _rect: HostRect) {}

    /// Ignored on this platform.
    pub fn reparent(&self, _parent: isize) {}

    /// Ignored on this platform.
    pub fn replay_state(&self) {}
    pub fn park(&self) {}
    pub fn set_visible(&self, _visible: bool) {}

    /// Ignored on this platform.
    pub fn set_mouse_passthrough(&self, _enabled: bool) {}

    /// Ignored on this platform.
    pub fn open_devtools(&self, _tab_id: Option<u64>) {}

    /// Ignored on this platform.
    pub fn set_zoom(&self, _tab_id: Option<u64>, _factor: f64) {}

    /// Ignored on this platform.
    pub fn set_theme(&self, _dark: bool, _bg: (u8, u8, u8, u8)) {}
}

/// A window rectangle in parent-client pixels (platform-neutral mirror of the Windows type).
#[cfg(not(windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostRect {
    /// Left edge inside the parent's client area.
    pub x: i32,
    /// Top edge inside the parent's client area.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
}
