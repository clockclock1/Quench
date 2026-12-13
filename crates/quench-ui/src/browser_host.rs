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
    // Everything the implementation uses is imported below with explicit paths.
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{
        CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    };
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, SW_HIDE,
        SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SetParent, SetWindowPos, ShowWindow,
        TranslateMessage, WINDOW_EX_STYLE, WS_CLIPCHILDREN, WS_POPUP,
    };
    use windows::core::{HSTRING, PCWSTR, w};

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
        pub fn spawn(initial_address: &str) -> Result<Self, String> {
            let (ready_tx, ready_rx) = mpsc::channel::<Result<isize, String>>();
            let (cmd_tx, cmd_rx) = mpsc::channel::<HostCommand>();
            let address = initial_address.to_string();

            let worker = thread::Builder::new()
                .name("quench-webview2-host".to_string())
                .spawn(move || run_host(&address, &ready_tx, &cmd_rx))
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

    /// Host-thread entry point: initialise COM, build the WebView2 stack, then pump messages and
    /// service commands until [`HostCommand::Close`].
    fn run_host(
        initial_address: &str,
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
        let Some(mut host) = create_webview(hwnd, initial_address, ready_tx) else {
            destroy(hwnd);
            com_guard();
            return;
        };

        // Command loop. The Win32 queue is pumped between commands so WebView2 keeps painting
        // and keeps dispatching its own callbacks on this thread.
        loop {
            pump_messages();
            match cmd_rx.recv_timeout(PUMP_INTERVAL) {
                Ok(HostCommand::Navigate(address)) => unsafe {
                    let _ = host.webview.Navigate(&HSTRING::from(address));
                },
                Ok(HostCommand::Reload) => unsafe {
                    let _ = host.webview.Reload();
                },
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
        initial_address: &str,
        ready_tx: &Sender<Result<isize, String>>,
    ) -> Option<HostState> {
        // Channels already carry the results, so no shared mutex is needed.
        let (controller_tx, controller_rx) =
            mpsc::channel::<(ICoreWebView2Controller, ICoreWebView2)>();
        let (failed_tx, failed_rx) = mpsc::channel::<String>();

        let env_failed = failed_tx.clone();
        let controller_tx_for_env = controller_tx.clone();
        let address = initial_address.to_string();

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
                let address = address.clone();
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
                            if !address.is_empty() {
                                let _ = webview.Navigate(&HSTRING::from(address.as_str()));
                            }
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

        let user_data = user_data_dir();
        unsafe {
            if let Err(error) = CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &HSTRING::from(user_data.as_os_str()),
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
                    visible: true,
                    bounds: HostRect {
                        x: 0,
                        y: 0,
                        width: 1,
                        height: 1,
                    },
                };
                let _ = ready_tx.send(Ok(hwnd.0 as isize));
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

    /// The WebView2 user-data folder, kept in the OS temp directory so profiles never leak
    /// into the user's home directory and can be cleared by the OS.
    fn user_data_dir() -> std::path::PathBuf {
        std::env::temp_dir().join("quench-browser-data")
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
    pub fn spawn(_initial_address: &str) -> Result<Self, String> {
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
