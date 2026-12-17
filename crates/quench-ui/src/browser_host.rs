//! Windows WebView2 host for the embedded browser panel.
//!
//! The panel cannot render itself inside GPUI: GPUI owns a D3D-backed surface and offers no
//! web engine. Instead this module creates a **real Win32 window** running WebView2, and the
//! UI calls [`BrowserHost::reparent`] to move that window into the GPUI window via
//! `SetParent`. From then on it is an ordinary child window, so the UI only has to keep its
//! position and size in sync (see [`BrowserHost::set_bounds`]).
//!
//! Threading: WebView2 is COM plus a Win32 message loop, so a dedicated OS thread owns the
//! host window, the message pump and every COM interface. The UI thread never touches COM;
//! it sends commands over a channel and reads a plain `isize` window handle back.

use serde_json::Value;
use tokio::sync::oneshot;

pub(crate) type BrowserReply = oneshot::Sender<Result<Value, String>>;

/// Plain data emitted by the native host's main-frame events.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum BrowserHostEvent {
    State {
        address: Option<String>,
        can_go_back: bool,
        can_go_forward: bool,
    },
    NavigationFailed {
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
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{
        CallDevToolsProtocolMethodCompletedHandler, CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, HistoryChangedEventHandler,
        NavigationCompletedEventHandler, NavigationStartingEventHandler, SourceChangedEventHandler,
        take_pwstr,
    };
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_HIDE,
        SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SetParent, SetWindowPos, ShowWindow,
        TranslateMessage, WINDOW_EX_STYLE, WS_CLIPCHILDREN, WS_POPUP,
    };
    use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR, w};

    /// How long [`BrowserHost::spawn`] waits for WebView2 to hand back a controller.
    const CONTROLLER_TIMEOUT: Duration = Duration::from_secs(30);

    /// How long the host thread sleeps between message-pump passes.
    const PUMP_INTERVAL: Duration = Duration::from_millis(8);

    /// Window text for the host window; the class is the built-in `STATIC`, so no
    /// `RegisterClassW`/`WNDPROC` thunk is needed.
    const HOST_WINDOW_TITLE: &str = "QuenchBrowserHost";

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
        Navigate(String),
        NavigateForAgent(String, BrowserReply),
        Go(i32),
        DevTools(String, Value, BrowserReply),
        Reload,
        SetBounds(HostRect),
        /// Move the host window under the given parent HWND.
        Reparent(isize),
        /// Show or hide the web view without destroying it.
        SetVisible(bool),
        Close,
    }

    /// A live WebView2 child window.
    ///
    /// Dropping it closes the controller, destroys the host window and joins the thread, so no
    /// `msedgewebview2.exe` process is left behind.
    pub struct BrowserHost {
        /// HWND of the host window as an integer, keeping the struct `Send`.
        hwnd: AtomicIsize,
        commands: Sender<HostCommand>,
        worker: Option<JoinHandle<()>>,
    }

    impl BrowserHost {
        /// Creates the host window and its WebView2 controller, blocking until the controller is
        /// ready.
        ///
        /// The returned error is user-presentable prose: it covers a missing WebView2 runtime, a
        /// failed COM initialisation and a controller that never arrives.
        pub(crate) fn spawn(
            initial_address: &str,
            on_event: impl Fn(BrowserHostEvent) + Send + Sync + 'static,
        ) -> Result<Self, String> {
            let profile = quench_core::data_root()
                .map_err(|error| format!("Could not choose an isolated browser profile: {error}"))?
                .join("browser-profile");
            Self::spawn_with_profile(initial_address, profile, Arc::new(on_event))
        }

        fn spawn_with_profile(
            initial_address: &str,
            profile: PathBuf,
            on_event: EventSink,
        ) -> Result<Self, String> {
            let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
            let (cmd_tx, cmd_rx) = mpsc::channel::<HostCommand>();
            let address = initial_address.to_string();

            let worker = thread::Builder::new()
                .name("quench-webview2-host".to_string())
                .spawn(move || run_host(&address, &profile, on_event, &ready_tx, &cmd_rx))
                .map_err(|error| format!("could not start the WebView2 host thread: {error}"))?;

            match ready_rx.recv_timeout(CONTROLLER_TIMEOUT) {
                Ok(Ok(hwnd)) => Ok(Self {
                    hwnd: AtomicIsize::new(hwnd),
                    commands: cmd_tx,
                    worker: Some(worker),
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

        /// The host window handle, or `0` once it has been torn down.
        pub fn hwnd(&self) -> isize {
            self.hwnd.load(Ordering::Acquire)
        }

        /// Loads `address`; the caller validates it first (see [`quench_core::normalize_browser_address`]).
        pub fn navigate(&self, address: impl Into<String>) {
            let _ = self.commands.send(HostCommand::Navigate(address.into()));
        }

        pub(crate) fn navigate_for_agent(&self, address: String, reply: BrowserReply) {
            if let Err(mpsc::SendError(HostCommand::NavigateForAgent(_, reply))) = self
                .commands
                .send(HostCommand::NavigateForAgent(address, reply))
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

        pub(crate) fn go(&self, delta: i32) {
            let _ = self.commands.send(HostCommand::Go(delta));
        }

        /// Reloads the current page.
        pub fn reload(&self) {
            let _ = self.commands.send(HostCommand::Reload);
        }

        /// Moves and resizes the host window inside its current parent.
        pub fn set_bounds(&self, rect: HostRect) {
            let _ = self.commands.send(HostCommand::SetBounds(rect));
        }

        /// Re-parents the host window under `parent`, a top-level HWND.
        ///
        /// Repeating the same parent is a no-op, so this is safe to call from every layout pass.
        pub fn reparent(&self, parent: isize) {
            let _ = self.commands.send(HostCommand::Reparent(parent));
        }

        /// Shows or hides the web view without tearing it down.
        pub fn set_visible(&self, visible: bool) {
            let _ = self.commands.send(HostCommand::SetVisible(visible));
        }
    }

    impl Drop for BrowserHost {
        fn drop(&mut self) {
            let _ = self.commands.send(HostCommand::Close);
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
            self.hwnd.store(0, Ordering::Release);
        }
    }

    /// The COM objects the host thread owns once WebView2 reports ready.
    struct HostState {
        hwnd: HWND,
        controller: ICoreWebView2Controller,
        webview: ICoreWebView2,
        parent: Option<HWND>,
        visible: bool,
        bounds: HostRect,
    }

    impl HostState {
        /// Applies the current bounds to both the web view and the host window.
        fn apply_bounds(&self) {
            unsafe {
                let _ = self.controller.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: self.bounds.width,
                    bottom: self.bounds.height,
                });
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    self.bounds.x,
                    self.bounds.y,
                    self.bounds.width,
                    self.bounds.height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }

        /// Moves the host window under `parent`, then applies bounds.
        fn adopt(&mut self, parent: HWND) {
            if self.parent != Some(parent) {
                unsafe {
                    let _ = SetParent(self.hwnd, Some(parent));
                }
                self.parent = Some(parent);
            }
            self.apply_bounds();
            if self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNA);
                }
            }
        }

        /// Shows or hides the web view and its host window together.
        fn set_visible(&mut self, visible: bool) {
            self.visible = visible;
            unsafe {
                let _ = self.controller.SetIsVisible(visible);
                let _ = ShowWindow(self.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
            }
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
    }

    fn report_state(webview: &ICoreWebView2, emit: &EventSink) {
        let (mut back, mut forward) = (BOOL(0), BOOL(0));
        unsafe {
            let _ = webview.CanGoBack(&mut back);
            let _ = webview.CanGoForward(&mut forward);
        }
        emit(BrowserHostEvent::State {
            address: source(webview),
            can_go_back: back.as_bool(),
            can_go_forward: forward.as_bool(),
        });
    }

    fn fail_navigation(emit: &EventSink, message: String) {
        emit(BrowserHostEvent::NavigationFailed { message });
    }

    fn end_agent_navigation(pending: &PendingNavigation, message: &str) {
        if let Some(request) = pending.borrow_mut().take() {
            let _ = request.reply.send(Err(message.to_owned()));
        }
    }

    /// Install events on this STA; handlers never move a COM interface off the host thread.
    fn bind_navigation_events(
        webview: &ICoreWebView2,
        emit: &EventSink,
        pending: &PendingNavigation,
    ) -> Result<(), String> {
        let latest = Rc::new(std::cell::Cell::new(None::<u64>));
        let start_latest = latest.clone();
        let start_pending = pending.clone();
        let start_emit = emit.clone();
        let start = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut id = 0;
            let mut uri = PWSTR::null();
            unsafe {
                args.NavigationId(&mut id)?;
                args.Uri(&mut uri)?;
            }
            let uri = take_pwstr(uri);
            start_latest.set(Some(id));
            let mut pending = start_pending.borrow_mut();
            if let Some(request) = pending.as_mut() {
                match request.id {
                    None => request.id = Some(id),
                    Some(current) if current != id => {
                        if let Some(request) = pending.take() {
                            let _ = request.reply.send(Err("Navigation was superseded.".into()));
                        }
                    }
                    _ => {}
                }
            }
            if !is_browser_address(&uri) {
                unsafe {
                    args.SetCancel(true)?;
                }
                let message = "The embedded browser only opens HTTP and HTTPS pages.".to_owned();
                if let Some(request) = pending.take() {
                    let _ = request.reply.send(Err(message.clone()));
                }
                fail_navigation(&start_emit, message);
            }
            Ok(())
        }));
        let completion_pending = pending.clone();
        let completion_emit = emit.clone();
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
            let current = source(&sender);
            let succeeded = success.as_bool();
            let message = (!succeeded).then(|| {
                format!(
                    "Could not load the embedded browser page (WebView2 status {}).",
                    error_status.0
                )
            });
            let mut pending = completion_pending.borrow_mut();
            if pending
                .as_ref()
                .is_some_and(|request| request.id == Some(id))
                && let Some(request) = pending.take()
            {
                let response = match &message {
                    Some(error) => Err(error.clone()),
                    None => Ok(json!({"url": current, "navigationId": id})),
                };
                let _ = request.reply.send(response);
            }
            drop(pending);
            if latest.get() == Some(id) {
                if let Some(message) = message {
                    if error_status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                        report_state(&sender, &completion_emit);
                        fail_navigation(&completion_emit, message);
                    }
                } else {
                    report_state(&sender, &completion_emit);
                }
            }
            Ok(())
        }));
        let source_emit = emit.clone();
        let source_pending = pending.clone();
        let source_changed = SourceChangedEventHandler::create(Box::new(move |sender, args| {
            if let Some(sender) = sender {
                report_state(&sender, &source_emit);
                // Fragment changes need not have main-frame NavigationCompleted.
                let mut new_document = BOOL(1);
                if let Some(args) = args {
                    unsafe {
                        args.IsNewDocument(&mut new_document)?;
                    }
                }
                if !new_document.as_bool()
                    && let Some(address) = source(&sender)
                {
                    let mut pending = source_pending.borrow_mut();
                    if pending
                        .as_ref()
                        .is_some_and(|request| request.requested_address == address)
                        && let Some(request) = pending.take()
                    {
                        let _ = request.reply.send(Ok(json!({"url": address})));
                    }
                }
            }
            Ok(())
        }));
        let history_emit = emit.clone();
        let history_changed = HistoryChangedEventHandler::create(Box::new(move |sender, _| {
            if let Some(sender) = sender {
                report_state(&sender, &history_emit);
            }
            Ok(())
        }));
        // WebView2 owns these event delegates until the controller closes. They only
        // capture plain state, so dropping the controller cannot leave a COM cycle.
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
        webview: &ICoreWebView2,
        method: String,
        params: Value,
        reply: BrowserReply,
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
            return;
        }
        let reply = Rc::new(RefCell::new(Some(reply)));
        let callback_reply = reply.clone();
        let complete =
            CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |status, output| {
                let result = status
                    .map_err(|error| format!("Embedded browser operation failed: {error}"))
                    .and_then(|()| {
                        serde_json::from_str(&output)
                            .map_err(|_| "Embedded browser returned invalid JSON.".to_owned())
                    });
                if let Some(reply) = callback_reply.borrow_mut().take() {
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
        if let Err(error) = rc
            && let Some(reply) = reply.borrow_mut().take()
        {
            let _ = reply.send(Err(format!(
                "Could not run the embedded browser operation: {error}"
            )));
        }
    }

    /// Host-thread entry point: initialise COM, build the WebView2 stack, then pump messages and
    /// service commands until [`HostCommand::Close`].
    fn run_host(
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

        let hwnd = match create_host_window() {
            Ok(hwnd) => hwnd,
            Err(error) => {
                let _ = ready_tx.send(Err(error));
                com_guard();
                return;
            }
        };
        let Some(mut host) = create_webview(hwnd, profile, ready_tx) else {
            destroy(hwnd);
            com_guard();
            return;
        };

        let pending = Rc::new(RefCell::new(None));
        if let Err(error) = bind_navigation_events(&host.webview, &emit, &pending) {
            let _ = ready_tx.send(Err(error));
            unsafe {
                let _ = host.controller.Close();
            }
            destroy(hwnd);
            com_guard();
            return;
        }
        let _ = ready_tx.send(Ok(hwnd.0 as isize));
        if !initial_address.is_empty() && initial_address != "about:blank" {
            if let Err(error) = unsafe { host.webview.Navigate(&HSTRING::from(initial_address)) } {
                fail_navigation(
                    &emit,
                    format!("Could not open the embedded browser address: {error}"),
                );
            }
        } else {
            report_state(&host.webview, &emit);
        }

        // Command loop. The Win32 queue is pumped between commands so WebView2 keeps painting
        // and keeps dispatching its own callbacks on this thread.
        loop {
            pump_messages();
            match cmd_rx.recv_timeout(PUMP_INTERVAL) {
                Ok(HostCommand::Navigate(address)) => {
                    end_agent_navigation(
                        &pending,
                        "Navigation was superseded from the address bar.",
                    );
                    if let Err(error) = unsafe { host.webview.Navigate(&HSTRING::from(address)) } {
                        fail_navigation(
                            &emit,
                            format!("Could not open the embedded browser address: {error}"),
                        );
                    }
                }
                Ok(HostCommand::NavigateForAgent(address, reply)) => {
                    if reply.is_closed() {
                        continue;
                    }
                    end_agent_navigation(&pending, "Navigation was superseded by a newer request.");
                    // Register the reply before Navigate in case events are delivered synchronously.
                    *pending.borrow_mut() = Some(AgentNavigation {
                        id: None,
                        requested_address: address.clone(),
                        reply,
                    });
                    if let Err(error) = unsafe { host.webview.Navigate(&HSTRING::from(address)) } {
                        let message =
                            format!("Could not open the embedded browser address: {error}");
                        end_agent_navigation(&pending, &message);
                        fail_navigation(&emit, message);
                    }
                }
                Ok(HostCommand::DevTools(method, params, reply)) => {
                    call_page_method(&host.webview, method, params, reply);
                }
                Ok(HostCommand::Go(delta)) => {
                    end_agent_navigation(&pending, "Navigation was superseded by browser history.");
                    let mut available = BOOL(0);
                    unsafe {
                        if delta < 0
                            && host.webview.CanGoBack(&mut available).is_ok()
                            && available.as_bool()
                        {
                            let _ = host.webview.GoBack();
                        } else if delta > 0
                            && host.webview.CanGoForward(&mut available).is_ok()
                            && available.as_bool()
                        {
                            let _ = host.webview.GoForward();
                        }
                    }
                }
                Ok(HostCommand::Reload) => {
                    end_agent_navigation(&pending, "Navigation was superseded by a reload.");
                    unsafe {
                        let _ = host.webview.Reload();
                    }
                }
                Ok(HostCommand::SetBounds(bounds)) => {
                    host.bounds = bounds;
                    host.apply_bounds();
                }
                Ok(HostCommand::Reparent(parent)) => {
                    host.adopt(HWND(parent as *mut _));
                }
                Ok(HostCommand::SetVisible(visible)) => host.set_visible(visible),
                Ok(HostCommand::Close) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }

        end_agent_navigation(&pending, "Embedded browser closed during navigation.");
        unsafe {
            let _ = host.controller.Close();
        }
        destroy(hwnd);
        com_guard();
    }

    /// Releases this thread's COM apartment on exit.
    fn com_guard() {
        unsafe {
            windows::Win32::System::Com::CoUninitialize();
        }
    }

    /// Creates the host window as a 1x1 hidden top-level window; it is re-parented before
    /// becoming visible.
    ///
    /// It must NOT start with `WS_CHILD`: a child window without a parent is rejected by
    /// `CreateWindowExW`, and `SetParent` turns this window into a child of the app window once
    /// the UI reports its handle.
    fn create_host_window() -> Result<HWND, String> {
        unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                &HSTRING::from(HOST_WINDOW_TITLE),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                1,
                1,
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

    /// Drains every pending Win32 message.
    ///
    /// This is what actually runs the WebView2 completion handlers, so the wait loop below must
    /// call it on every pass.
    fn pump_messages() {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }

    /// Builds the WebView2 environment and controller, handshaking with the callbacks.
    ///
    /// Returns `None` after reporting the failure through `ready_tx`.
    fn create_webview(
        hwnd: HWND,
        profile: &Path,
        ready_tx: &Sender<Result<isize, String>>,
    ) -> Option<HostState> {
        // Channels already carry the results, so no shared mutex is needed.
        let (controller_tx, controller_rx) =
            mpsc::channel::<(ICoreWebView2Controller, ICoreWebView2)>();
        let (failed_tx, failed_rx) = mpsc::channel::<String>();

        let env_failed = failed_tx.clone();
        let controller_tx_for_env = controller_tx.clone();
        let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
            move |error_code, environment| {
                if let Err(error) = error_code {
                    let _ = env_failed.send(format!("WebView2 environment failed: {error:?}"));
                    return Ok(());
                }
                let Some(environment) = environment else {
                    let _ = env_failed.send("WebView2 returned no environment".to_string());
                    return Ok(());
                };
                let ctl_failed = env_failed.clone();
                let ctl_tx = controller_tx_for_env.clone();
                let controller_handler = CreateCoreWebView2ControllerCompletedHandler::create(
                    Box::new(move |error_code, controller| {
                        if let Err(error) = error_code {
                            let _ =
                                ctl_failed.send(format!("WebView2 controller failed: {error:?}"));
                            return Ok(());
                        }
                        let Some(controller) = controller else {
                            let _ = ctl_failed.send("WebView2 returned no controller".to_string());
                            return Ok(());
                        };
                        unsafe {
                            let _ = controller.SetBounds(RECT {
                                left: 0,
                                top: 0,
                                right: 1,
                                bottom: 1,
                            });
                            let _ = controller.SetIsVisible(false);
                            let webview = match controller.CoreWebView2() {
                                Ok(webview) => webview,
                                Err(error) => {
                                    let _ = ctl_failed
                                        .send(format!("WebView2 core is unavailable: {error}"));
                                    return Ok(());
                                }
                            };
                            let _ = ctl_tx.send((controller, webview));
                        }
                        Ok(())
                    }),
                );
                unsafe {
                    let _ = environment.CreateCoreWebView2Controller(hwnd, &controller_handler);
                }
                Ok(())
            },
        ));

        unsafe {
            if let Err(error) = CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &HSTRING::from(profile.as_os_str()),
                None,
                &env_handler,
            ) {
                let _ = failed_tx.send(format!("WebView2 could not start: {error}"));
            }
        }

        let deadline = Instant::now() + CONTROLLER_TIMEOUT;
        // The environment and controller callbacks arrive as COM callbacks, which only run
        // while this STA thread pumps its message queue. Sleeping here without pumping is why
        // the runtime never started in the first version of this host.
        loop {
            pump_messages();
            if let Ok(error) = failed_rx.try_recv() {
                let _ = ready_tx.send(Err(error));
                return None;
            }
            if let Ok((controller, webview)) = controller_rx.try_recv() {
                let host = HostState {
                    hwnd,
                    controller,
                    webview,
                    parent: None,
                    visible: false,
                    bounds: HostRect {
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                    },
                };
                return Some(host);
            }
            if Instant::now() >= deadline {
                let _ = ready_tx.send(Err(
                "WebView2 was found but never produced a controller; is the WebView2 runtime installed?"
                    .to_string(),
            ));
                return None;
            }
            thread::sleep(PUMP_INTERVAL);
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
            assert!(!is_browser_address("custom:show"));
            assert!(!is_browser_address("file:///readme"));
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
                        } if address == url
                            && can_go_back == can_back
                            && can_go_forward == can_forward =>
                        {
                            return;
                        }
                        BrowserHostEvent::NavigationFailed { message } => panic!("{message}"),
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

        async fn evaluate_fixture(host: &BrowserHost, expression: &str) -> Value {
            let (reply, receiver) = oneshot::channel();
            host.call_devtools(
                "Runtime.evaluate".into(),
                json!({"expression": expression, "returnByValue": true}),
                reply,
            );
            tokio::time::timeout(Duration::from_secs(12), receiver)
                .await
                .expect("WebView2 callback")
                .expect("response sender")
                .expect("fixture evaluation")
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
            host.navigate_for_agent(one.clone(), reply);
            let response = tokio::time::timeout(Duration::from_secs(12), receiver)
                .await
                .expect("navigation completed")
                .expect("response sender")
                .expect("native navigation");
            assert_eq!(response["url"], one);
            wait_for_page(&mut events, &one, false, false).await;
            let result = evaluate_fixture(&host, "document.title").await;
            assert_eq!(result["result"]["value"], "Quench native one");

            // The hidden HWND has no user activation. Exercise its address-bar
            // command here; genuine pointer link navigation is a desktop check.
            host.navigate(two.clone());
            wait_for_page(&mut events, &two, true, false).await;
            host.go(-1);
            wait_for_page(&mut events, &one, false, true).await;
            host.go(1);
            wait_for_page(&mut events, &two, true, false).await;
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
        _initial_address: &str,
        _on_event: impl Fn(BrowserHostEvent) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Err("the embedded browser panel needs WebView2, which is Windows only".to_string())
    }

    /// Always `0`; no host window exists.
    pub fn hwnd(&self) -> isize {
        0
    }

    /// Ignored on this platform.
    pub fn navigate(&self, _address: impl Into<String>) {}

    /// Ignored on this platform.
    pub fn reload(&self) {}

    pub(crate) fn go(&self, _delta: i32) {}

    pub(crate) fn navigate_for_agent(&self, _address: String, reply: BrowserReply) {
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
    pub fn set_visible(&self, _visible: bool) {}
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
