//! Pure-Rust Windows UI Automation (`IUIAutomation`) background engine.
//!
//! Gives Quench's built-in `Freefall` and `Cua` backends real semantic access to
//! modern apps that do not expose classic Win32 child `HWND`s (QQNT, Electron,
//! VS Code, Chrome, Edge, WPF, WinUI, Win11 Notepad):
//!
//! - **Perception (`ui_tree`)**: walks `IUIAutomation::ControlViewWalker()` under
//!   strict node, depth, and wall-clock budgets, converting bounding rectangles to
//!   window-local pixels and redacting every `IsPassword` control.
//! - **Background actions (`click`, `type_text`, `scroll`)**: resolves targets
//!   strictly inside the **bound window's own UIA subtree** (never `ElementFromPoint`,
//!   so covered/background windows work without ever hitting whatever window happens
//!   to be on top!). Dispatches `InvokePattern`, `SelectionItemPattern`,
//!   `TogglePattern`, `ValuePattern::SetValue`, and `ScrollPattern::Scroll` natively
//!   with **zero `SendInput`, zero foreground mouse movement, and zero focus stealing**.
//! - **Clean fallback**: returns `Ok(None)` when a control lacks a semantic UIA pattern
//!   so the caller falls back smoothly to `PostMessageW`.

#[cfg(windows)]
use crate::computer_backend::{ComputerBackendKind, NativeMouseButton};

/// Bounding rectangle in physical virtual-screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    /// Left screen pixel.
    pub left: i32,
    /// Top screen pixel.
    pub top: i32,
    /// Right screen pixel (exclusive).
    pub right: i32,
    /// Bottom screen pixel (exclusive).
    pub bottom: i32,
}

impl ScreenRect {
    /// Width in pixels (clamped to >= 0).
    pub const fn width(self) -> i32 {
        let w = self.right.saturating_sub(self.left);
        if w > 0 { w } else { 0 }
    }

    /// Height in pixels (clamped to >= 0).
    pub const fn height(self) -> i32 {
        let h = self.bottom.saturating_sub(self.top);
        if h > 0 { h } else { 0 }
    }

    /// Whether `(x, y)` falls inside this rectangle.
    pub const fn contains(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    /// Bounding area in square pixels (saturating).
    pub const fn area(self) -> i64 {
        (self.width() as i64).saturating_mul(self.height() as i64)
    }

    /// Center point in screen coordinates.
    pub const fn center(self) -> (i32, i32) {
        (
            self.left.saturating_add(self.width() / 2),
            self.top.saturating_add(self.height() / 2),
        )
    }
}

/// Structured outcome returned when a UIA semantic action succeeds in the background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiaActionOutcome {
    /// Action route identifier (e.g. `"uia_invoke"`, `"uia_select"`, `"uia_set_value"`).
    pub route: &'static str,
    /// Semantic control role (e.g. `"Button"`, `"ListItem"`, `"Edit"`).
    pub role: String,
    /// Safe non-password control label (truncated).
    pub label: String,
    /// Target bounding box in screen coordinates.
    pub rect: ScreenRect,
    /// Optional short confirmation detail (e.g. character count written).
    pub detail: Option<String>,
}

/// Maps a Win32 `UIA_CONTROLTYPE_ID` integer to a clean role string.
pub fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        _ => "Control",
    }
}

/// Whether `role` represents an editable text input control.
pub fn is_editable_role(role: &str) -> bool {
    matches!(role, "Edit" | "Document" | "ComboBox")
}

/// Picks the tightest-fitting visible bounding rectangle score (smaller area wins).
pub fn is_better_hit(candidate: ScreenRect, best: Option<ScreenRect>, sx: i32, sy: i32) -> bool {
    if !candidate.contains(sx, sy) || candidate.width() <= 0 || candidate.height() <= 0 {
        return false;
    }
    match best {
        None => true,
        Some(prev) => candidate.area() <= prev.area(),
    }
}

#[cfg(windows)]
pub(crate) mod win32 {
    use super::*;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
        IUIAutomationScrollPattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
        IUIAutomationTreeWalker, IUIAutomationValuePattern, ScrollAmount,
        ScrollAmount_LargeDecrement, ScrollAmount_LargeIncrement, ScrollAmount_NoAmount,
        ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, UIA_InvokePatternId,
        UIA_ScrollPatternId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
    };
    use windows::core::BSTR;

    use crate::computer_backend::{
        NativeTargetBinding, NativeUiNode, NativeUiTreeResult, format_ui_tree_markdown,
    };
    use crate::computer_freefall::win32::{ensure_owned, window_bounds};
    use crate::error::ToolError;

    const TREE_TIME_BUDGET: Duration = Duration::from_millis(1200);
    const HIT_TIME_BUDGET: Duration = Duration::from_millis(450);
    const MAX_HIT_NODES: usize = 600;
    const MAX_HIT_DEPTH: u32 = 16;
    const WM_GETOBJECT: u32 = 0x003D;
    const OBJID_CLIENT: isize = -4;
    const WAKE_TIMEOUT_MS: u32 = 180;
    const WAKE_SETTLE_DELAY: Duration = Duration::from_millis(180);

    /// Politely wakes lazy accessibility trees inside Chromium / Electron / QQNT child
    /// windows (`Chrome_RenderWidgetHostHWND` and peers) via `WM_GETOBJECT(OBJID_CLIENT)`
    /// without activating the window or touching the foreground cursor.
    fn wake_chromium_accessibility(
        root_hwnd: windows_sys::Win32::Foundation::HWND,
        binding: &NativeTargetBinding,
    ) -> Vec<windows_sys::Win32::Foundation::HWND> {
        use windows_sys::Win32::Foundation::LPARAM;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumChildWindows, GetClassNameW, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
        };
        use windows_sys::core::BOOL;

        struct WakeCtx {
            binding: NativeTargetBinding,
            render_hosts: Vec<windows_sys::Win32::Foundation::HWND>,
        }
        unsafe extern "system" fn cb(
            child: windows_sys::Win32::Foundation::HWND,
            lparam: LPARAM,
        ) -> BOOL {
            let ctx = unsafe { &mut *(lparam as *mut WakeCtx) };
            if !crate::computer_freefall::win32::owned_by(child, &ctx.binding) {
                return 1;
            }
            let mut buf = [0u16; 128];
            let n = unsafe { GetClassNameW(child, buf.as_mut_ptr(), buf.len() as i32) };
            let class = if n > 0 {
                String::from_utf16_lossy(&buf[..n as usize])
            } else {
                String::new()
            };
            if class == "Chrome_RenderWidgetHostHWND"
                || class.starts_with("Chrome_WidgetWin_")
                || class == "Intermediate D3D Window"
            {
                let mut result = 0usize;
                unsafe {
                    let _ = SendMessageTimeoutW(
                        child,
                        WM_GETOBJECT,
                        0,
                        OBJID_CLIENT,
                        SMTO_ABORTIFHUNG,
                        WAKE_TIMEOUT_MS,
                        &mut result,
                    );
                }
                if class == "Chrome_RenderWidgetHostHWND" {
                    ctx.render_hosts.push(child);
                }
            }
            1
        }

        // Also ping the root HWND itself.
        let mut root_res = 0usize;
        unsafe {
            let _ = SendMessageTimeoutW(
                root_hwnd,
                WM_GETOBJECT,
                0,
                OBJID_CLIENT,
                SMTO_ABORTIFHUNG,
                WAKE_TIMEOUT_MS,
                &mut root_res,
            );
        }
        let mut ctx = WakeCtx {
            binding: *binding,
            render_hosts: Vec::new(),
        };
        unsafe {
            EnumChildWindows(root_hwnd, Some(cb), (&mut ctx as *mut WakeCtx) as LPARAM);
        }
        ctx.render_hosts
    }

    fn ensure_com_init() {
        // Ignore RPC_E_CHANGED_MODE (STA already active on this thread); UIA works in both.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
    }

    fn create_automation() -> Option<(IUIAutomation, IUIAutomationTreeWalker)> {
        ensure_com_init();
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let walker = uia.ControlViewWalker().ok()?;
            Some((uia, walker))
        }
    }

    fn root_element(
        uia: &IUIAutomation,
        binding: &NativeTargetBinding,
    ) -> Result<IUIAutomationElement, ToolError> {
        let raw_hwnd = binding.hwnd as usize as windows_sys::Win32::Foundation::HWND;
        ensure_owned(raw_hwnd, binding)?;
        let elem = unsafe { uia.ElementFromHandle(HWND(binding.hwnd as usize as *mut _)) }
            .map_err(|e| ToolError::Execution(format!("UIA ElementFromHandle failed: {e}")))?;
        verify_element_pid(&elem, binding)?;
        Ok(elem)
    }

    fn verify_element_pid(
        elem: &IUIAutomationElement,
        binding: &NativeTargetBinding,
    ) -> Result<(), ToolError> {
        let pid = unsafe { elem.CurrentProcessId() }.unwrap_or(0);
        if pid as u32 != binding.pid {
            return Err(ToolError::Execution(format!(
                "UIA element PID mismatch (expected {}, got {pid})",
                binding.pid
            )));
        }
        Ok(())
    }

    fn elem_rect(elem: &IUIAutomationElement) -> Option<ScreenRect> {
        let r = unsafe { elem.CurrentBoundingRectangle().ok()? };
        let rect = ScreenRect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        };
        (rect.width() > 0 && rect.height() > 0).then_some(rect)
    }

    fn elem_is_password(elem: &IUIAutomationElement) -> bool {
        unsafe {
            elem.CurrentIsPassword()
                .map(|b| b.as_bool())
                .unwrap_or(false)
        }
    }

    fn elem_is_offscreen(elem: &IUIAutomationElement) -> bool {
        unsafe {
            elem.CurrentIsOffscreen()
                .map(|b| b.as_bool())
                .unwrap_or(false)
        }
    }

    fn elem_is_enabled(elem: &IUIAutomationElement) -> bool {
        unsafe { elem.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true) }
    }

    fn elem_role(elem: &IUIAutomationElement) -> &'static str {
        let id = unsafe { elem.CurrentControlType().map(|c| c.0).unwrap_or(0) };
        control_type_name(id)
    }

    fn clip_label(s: &str, max_chars: usize) -> String {
        let clean = s.replace(['\r', '\n'], " ");
        let trimmed = clean.trim();
        if trimmed.chars().count() <= max_chars {
            trimmed.to_owned()
        } else {
            let prefix: String = trimmed.chars().take(max_chars).collect();
            format!("{prefix}...")
        }
    }

    fn elem_label(elem: &IUIAutomationElement, role: &str, is_password: bool) -> String {
        if is_password {
            return String::new();
        }
        let name = unsafe { elem.CurrentName() }
            .map(|b| b.to_string())
            .unwrap_or_default();
        if !name.trim().is_empty() {
            return clip_label(&name, 80);
        }
        if is_editable_role(role)
            && let Ok(vp) =
                unsafe { elem.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
            && let Ok(val) = unsafe { vp.CurrentValue() }
        {
            return clip_label(&val.to_string(), 80);
        }
        String::new()
    }

    /// Walks the bound window's real UIA control tree with strict bounds and password redaction.
    ///
    /// Returns `Ok(None)` when UIA is unavailable or yields only the bare root node so the
    /// caller can fall back cleanly to `EnumChildWindows`.
    pub(crate) fn ui_tree(
        binding: &NativeTargetBinding,
        max_nodes: u32,
        max_depth: u32,
    ) -> Result<Option<NativeUiTreeResult>, ToolError> {
        let Some((uia, walker)) = create_automation() else {
            return Ok(None);
        };
        let root = match root_element(&uia, binding) {
            Ok(el) => el,
            Err(_) => return Ok(None),
        };
        let raw_hwnd = binding.hwnd as usize as windows_sys::Win32::Foundation::HWND;
        let win_rect = window_bounds(raw_hwnd);
        let win_w = (win_rect.right - win_rect.left).max(0);
        let win_h = (win_rect.bottom - win_rect.top).max(0);

        let limit = max_nodes.max(1) as usize;
        let depth_cap = max_depth.clamp(1, 16);
        let deadline = Instant::now() + TREE_TIME_BUDGET;
        let nodes: Vec<NativeUiNode> = Vec::with_capacity(limit.min(128));

        struct WalkCtx<'a> {
            walker: &'a IUIAutomationTreeWalker,
            win_left: i32,
            win_top: i32,
            depth_cap: u32,
            limit: usize,
            deadline: Instant,
            out: Vec<NativeUiNode>,
        }

        fn walk(ctx: &mut WalkCtx<'_>, elem: &IUIAutomationElement, depth: u32) {
            if ctx.out.len() >= ctx.limit || Instant::now() >= ctx.deadline {
                return;
            }
            if depth > 0 && elem_is_offscreen(elem) {
                return;
            }
            let Some(rect) = elem_rect(elem) else {
                return;
            };
            let role = elem_role(elem);
            let is_password = elem_is_password(elem);
            let label = elem_label(elem, role, is_password);
            let enabled = elem_is_enabled(elem);

            // Include root, named/interactive controls, or structural containers up to depth cap.
            let meaningful = depth == 0
                || !label.is_empty()
                || is_password
                || matches!(
                    role,
                    "Button"
                        | "Edit"
                        | "Document"
                        | "CheckBox"
                        | "RadioButton"
                        | "ComboBox"
                        | "ListItem"
                        | "TabItem"
                        | "MenuItem"
                        | "Hyperlink"
                        | "TreeItem"
                        | "SplitButton"
                        | "ScrollBar"
                );
            if meaningful {
                let id = ctx.out.len() as u32 + 1;
                ctx.out.push(NativeUiNode {
                    id,
                    role: role.to_owned(),
                    label,
                    x: rect.left.saturating_sub(ctx.win_left),
                    y: rect.top.saturating_sub(ctx.win_top),
                    width: rect.width(),
                    height: rect.height(),
                    depth,
                    enabled,
                    is_password,
                });
            }

            if depth >= ctx.depth_cap
                || ctx.out.len() >= ctx.limit
                || Instant::now() >= ctx.deadline
            {
                return;
            }

            let mut child = unsafe { ctx.walker.GetFirstChildElement(elem).ok() };
            while let Some(current) = child {
                if ctx.out.len() >= ctx.limit || Instant::now() >= ctx.deadline {
                    break;
                }
                walk(ctx, &current, depth + 1);
                child = unsafe { ctx.walker.GetNextSiblingElement(&current).ok() };
            }
        }

        let mut ctx = WalkCtx {
            walker: &walker,
            win_left: win_rect.left,
            win_top: win_rect.top,
            depth_cap,
            limit,
            deadline,
            out: nodes,
        };
        walk(&mut ctx, &root, 0);
        let mut nodes = ctx.out;

        // Electron / Chromium / QQNT lazily disable their UIA tree until an accessibility
        // client pings `WM_GETOBJECT(OBJID_CLIENT)`. Wake once when only the bare shell
        // (`<= 2` nodes) is visible, then re-walk the root or `Chrome_RenderWidgetHostHWND`.
        if nodes.len() <= 2 {
            let render_hosts = wake_chromium_accessibility(raw_hwnd, binding);
            std::thread::sleep(WAKE_SETTLE_DELAY);
            let retry_deadline = Instant::now() + TREE_TIME_BUDGET;
            let mut retry_ctx = WalkCtx {
                walker: &walker,
                win_left: win_rect.left,
                win_top: win_rect.top,
                depth_cap,
                limit,
                deadline: retry_deadline,
                out: Vec::with_capacity(limit.min(128)),
            };
            walk(&mut retry_ctx, &root, 0);
            if retry_ctx.out.len() > nodes.len() {
                nodes = retry_ctx.out;
            }
            if nodes.len() <= 2 {
                for host in render_hosts {
                    if let Ok(host_elem) = unsafe { uia.ElementFromHandle(HWND(host as *mut _)) }
                        && verify_element_pid(&host_elem, binding).is_ok()
                    {
                        let mut host_ctx = WalkCtx {
                            walker: &walker,
                            win_left: win_rect.left,
                            win_top: win_rect.top,
                            depth_cap,
                            limit,
                            deadline: Instant::now() + TREE_TIME_BUDGET,
                            out: Vec::with_capacity(limit.min(128)),
                        };
                        walk(&mut host_ctx, &host_elem, 0);
                        if host_ctx.out.len() > nodes.len() {
                            nodes = host_ctx.out;
                            break;
                        }
                    }
                }
            }
        }

        if nodes.len() <= 1 {
            return Ok(None);
        }
        let markdown = format_ui_tree_markdown(&nodes, 12 * 1024);
        Ok(Some(NativeUiTreeResult {
            width: win_w,
            height: win_h,
            nodes,
            markdown,
        }))
    }

    /// Finds the tightest visible element containing screen `(sx, sy)` inside the **bound
    /// window's own UIA subtree** (works even when the window is behind other windows).
    fn find_deepest_at(
        walker: &IUIAutomationTreeWalker,
        root: &IUIAutomationElement,
        sx: i32,
        sy: i32,
    ) -> Option<(IUIAutomationElement, ScreenRect)> {
        let deadline = Instant::now() + HIT_TIME_BUDGET;
        let visited = 0usize;
        let best: Option<(IUIAutomationElement, ScreenRect)> = None;

        struct HitCtx<'a> {
            walker: &'a IUIAutomationTreeWalker,
            sx: i32,
            sy: i32,
            deadline: Instant,
            visited: usize,
            best: Option<(IUIAutomationElement, ScreenRect)>,
        }

        fn descend(ctx: &mut HitCtx<'_>, elem: &IUIAutomationElement, depth: u32) {
            if ctx.visited >= MAX_HIT_NODES
                || depth > MAX_HIT_DEPTH
                || Instant::now() >= ctx.deadline
            {
                return;
            }
            ctx.visited += 1;
            if depth > 0 && elem_is_offscreen(elem) {
                return;
            }
            let Some(rect) = elem_rect(elem) else {
                return;
            };
            if !rect.contains(ctx.sx, ctx.sy) {
                return;
            }
            if is_better_hit(rect, ctx.best.as_ref().map(|(_, r)| *r), ctx.sx, ctx.sy) {
                ctx.best = Some((elem.clone(), rect));
            }
            let mut child = unsafe { ctx.walker.GetFirstChildElement(elem).ok() };
            while let Some(current) = child {
                if ctx.visited >= MAX_HIT_NODES || Instant::now() >= ctx.deadline {
                    break;
                }
                descend(ctx, &current, depth + 1);
                child = unsafe { ctx.walker.GetNextSiblingElement(&current).ok() };
            }
        }

        let mut ctx = HitCtx {
            walker,
            sx,
            sy,
            deadline,
            visited,
            best,
        };
        descend(&mut ctx, root, 0);
        ctx.best
    }

    fn walk_ancestors_matching<F, T>(
        walker: &IUIAutomationTreeWalker,
        start: &IUIAutomationElement,
        binding: &NativeTargetBinding,
        max_steps: usize,
        mut f: F,
    ) -> Result<Option<T>, ToolError>
    where
        F: FnMut(&IUIAutomationElement) -> std::ops::ControlFlow<Result<Option<T>, ToolError>>,
    {
        let mut current = Some(start.clone());
        for _ in 0..max_steps {
            let Some(elem) = current else {
                break;
            };
            if verify_element_pid(&elem, binding).is_err() {
                return Ok(None);
            }
            if let std::ops::ControlFlow::Break(res) = f(&elem) {
                return res;
            }
            current = unsafe { walker.GetParentElement(&elem).ok() };
        }
        Ok(None)
    }

    /// Attempts a fast, zero-interference semantic background click via UIA patterns
    /// (`Invoke`, `SelectionItem`, `Toggle`) strictly inside `binding`'s own subtree.
    pub(crate) fn try_click_at(
        binding: &NativeTargetBinding,
        win_x: i32,
        win_y: i32,
        button: NativeMouseButton,
        cursor_kind: ComputerBackendKind,
    ) -> Result<Option<UiaActionOutcome>, ToolError> {
        // Right- and middle-clicks require mouse-button context menus; let PostMessageW handle them.
        if button != NativeMouseButton::Left {
            return Ok(None);
        }
        let Some((uia, walker)) = create_automation() else {
            return Ok(None);
        };
        let root = match root_element(&uia, binding) {
            Ok(el) => el,
            Err(_) => return Ok(None),
        };
        let raw_hwnd = binding.hwnd as usize as windows_sys::Win32::Foundation::HWND;
        let win_rect = window_bounds(raw_hwnd);
        let sx = win_rect.left.saturating_add(win_x);
        let sy = win_rect.top.saturating_add(win_y);

        let Some((hit, hit_rect)) = find_deepest_at(&walker, &root, sx, sy) else {
            return Ok(None);
        };
        verify_element_pid(&hit, binding)?;
        if elem_is_password(&hit) {
            return Err(ToolError::InvalidInput(
                "refusing to interact with a password field in background mode".into(),
            ));
        }

        // Try semantic patterns on the hit element and up to 5 same-PID ancestors.
        // Stop immediately if we reach an editable control or password field so clicking
        // a search box inside a clickable card never invokes the outer card.
        let result = walk_ancestors_matching(&walker, &hit, binding, 6, |el| {
            if elem_is_password(el) {
                return std::ops::ControlFlow::Break(Err(ToolError::InvalidInput(
                    "refusing to interact with a password field in background mode".into(),
                )));
            }
            if !elem_is_enabled(el) {
                return std::ops::ControlFlow::Continue(());
            }
            let role = elem_role(el);
            if is_editable_role(role) {
                return std::ops::ControlFlow::Break(Ok(None));
            }
            let rect = elem_rect(el).unwrap_or(hit_rect);
            let label = elem_label(el, role, false);

            if let Ok(invoke) =
                unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
                && unsafe { invoke.Invoke() }.is_ok()
            {
                return std::ops::ControlFlow::Break(Ok(Some(UiaActionOutcome {
                    route: "uia_invoke",
                    role: role.to_owned(),
                    label,
                    rect,
                    detail: Some("invoked".into()),
                })));
            }
            if let Ok(sel) = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                    UIA_SelectionItemPatternId,
                )
            } && unsafe { sel.Select() }.is_ok()
            {
                return std::ops::ControlFlow::Break(Ok(Some(UiaActionOutcome {
                    route: "uia_select",
                    role: role.to_owned(),
                    label,
                    rect,
                    detail: Some("selected".into()),
                })));
            }
            if let Ok(tog) =
                unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }
                && unsafe { tog.Toggle() }.is_ok()
            {
                return std::ops::ControlFlow::Break(Ok(Some(UiaActionOutcome {
                    route: "uia_toggle",
                    role: role.to_owned(),
                    label,
                    rect,
                    detail: Some("toggled".into()),
                })));
            }
            std::ops::ControlFlow::Continue(())
        })?;

        if let Some(ref outcome) = result {
            let (cx, cy) = outcome.rect.center();
            crate::computer_cursor::notify_click_rect(
                cursor_kind,
                cx,
                cy,
                Some(outcome.rect),
                button,
            );
        }
        Ok(result)
    }

    /// Attempts fast, zero-interference Unicode text entry via `ValuePattern::SetValue`
    /// strictly inside `binding`'s own subtree (refusing password controls).
    pub(crate) fn try_set_text_at(
        binding: &NativeTargetBinding,
        last_win_point: Option<(i32, i32)>,
        text: &str,
        cursor_kind: ComputerBackendKind,
    ) -> Result<Option<UiaActionOutcome>, ToolError> {
        let Some((win_x, win_y)) = last_win_point else {
            return Ok(None);
        };
        let Some((uia, walker)) = create_automation() else {
            return Ok(None);
        };
        let root = match root_element(&uia, binding) {
            Ok(el) => el,
            Err(_) => return Ok(None),
        };
        let raw_hwnd = binding.hwnd as usize as windows_sys::Win32::Foundation::HWND;
        let win_rect = window_bounds(raw_hwnd);
        let sx = win_rect.left.saturating_add(win_x);
        let sy = win_rect.top.saturating_add(win_y);

        let Some((hit, hit_rect)) = find_deepest_at(&walker, &root, sx, sy) else {
            return Ok(None);
        };
        verify_element_pid(&hit, binding)?;
        if elem_is_password(&hit) {
            return Err(ToolError::InvalidInput(
                "refusing to type into a password field in background mode".into(),
            ));
        }

        let outcome = walk_ancestors_matching(&walker, &hit, binding, 6, |el| {
            if elem_is_password(el) {
                return std::ops::ControlFlow::Break(Err(ToolError::InvalidInput(
                    "refusing to type into a password field in background mode".into(),
                )));
            }
            if !elem_is_enabled(el) {
                return std::ops::ControlFlow::Continue(());
            }
            let role = elem_role(el);
            if !is_editable_role(role) {
                return std::ops::ControlFlow::Continue(());
            }
            let Ok(vp) = (unsafe {
                el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            }) else {
                return std::ops::ControlFlow::Continue(());
            };
            let bstr = BSTR::from(text);
            if unsafe { vp.SetValue(&bstr) }.is_err() {
                return std::ops::ControlFlow::Continue(());
            }
            let rect = elem_rect(el).unwrap_or(hit_rect);
            let label = elem_label(el, role, false);
            std::ops::ControlFlow::Break(Ok(Some(UiaActionOutcome {
                route: "uia_set_value",
                role: role.to_owned(),
                label,
                rect,
                detail: Some(format!("value_len={}", text.chars().count())),
            })))
        })?;

        if let Some(ref out) = outcome {
            let (cx, cy) = out.rect.center();
            crate::computer_cursor::notify_type_rect(cursor_kind, cx, cy, Some(out.rect));
        }
        Ok(outcome)
    }

    /// Attempts background semantic scrolling via `ScrollPattern::Scroll` strictly inside
    /// `binding`'s own subtree.
    pub(crate) fn try_scroll_at(
        binding: &NativeTargetBinding,
        win_x: i32,
        win_y: i32,
        dx_ticks: i32,
        dy_ticks: i32,
        cursor_kind: ComputerBackendKind,
    ) -> Result<Option<UiaActionOutcome>, ToolError> {
        let Some((uia, walker)) = create_automation() else {
            return Ok(None);
        };
        let root = match root_element(&uia, binding) {
            Ok(el) => el,
            Err(_) => return Ok(None),
        };
        let raw_hwnd = binding.hwnd as usize as windows_sys::Win32::Foundation::HWND;
        let win_rect = window_bounds(raw_hwnd);
        let sx = win_rect.left.saturating_add(win_x);
        let sy = win_rect.top.saturating_add(win_y);

        let Some((hit, hit_rect)) = find_deepest_at(&walker, &root, sx, sy) else {
            return Ok(None);
        };
        verify_element_pid(&hit, binding)?;

        let amount = |ticks: i32, positive_is_up_or_right: bool| -> ScrollAmount {
            if ticks == 0 {
                return ScrollAmount_NoAmount;
            }
            let large = ticks.abs() >= 3;
            let inc = if positive_is_up_or_right {
                ticks < 0
            } else {
                ticks > 0
            };
            match (inc, large) {
                (true, true) => ScrollAmount_LargeIncrement,
                (true, false) => ScrollAmount_SmallIncrement,
                (false, true) => ScrollAmount_LargeDecrement,
                (false, false) => ScrollAmount_SmallDecrement,
            }
        };
        let h_amt = amount(dx_ticks, false);
        let v_amt = amount(dy_ticks, true);

        let outcome = walk_ancestors_matching(&walker, &hit, binding, 10, |el| {
            let Ok(sp) = (unsafe {
                el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
            }) else {
                return std::ops::ControlFlow::Continue(());
            };
            if unsafe { sp.Scroll(h_amt, v_amt) }.is_err() {
                return std::ops::ControlFlow::Continue(());
            }
            let rect = elem_rect(el).unwrap_or(hit_rect);
            let role = elem_role(el);
            let label = elem_label(el, role, elem_is_password(el));
            std::ops::ControlFlow::Break(Ok(Some(UiaActionOutcome {
                route: "uia_scroll",
                role: role.to_owned(),
                label,
                rect,
                detail: Some("scrolled".into()),
            })))
        })?;

        if let Some(ref out) = outcome {
            crate::computer_cursor::notify_scroll_rect(
                cursor_kind,
                sx,
                sy,
                Some(out.rect),
                dx_ticks,
                dy_ticks,
            );
        }
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_rect_geometry_and_tightest_hit_selection() {
        let outer = ScreenRect {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        let inner = ScreenRect {
            left: 100,
            top: 50,
            right: 180,
            bottom: 90,
        };
        assert_eq!(inner.width(), 80);
        assert_eq!(inner.height(), 40);
        assert_eq!(inner.center(), (140, 70));
        assert!(inner.contains(140, 70));
        assert!(!inner.contains(180, 70));
        assert!(is_better_hit(outer, None, 140, 70));
        assert!(is_better_hit(inner, Some(outer), 140, 70));
        assert!(!is_better_hit(outer, Some(inner), 140, 70));
    }

    #[test]
    fn maps_uia_control_types_and_editable_roles() {
        assert_eq!(control_type_name(50000), "Button");
        assert_eq!(control_type_name(50004), "Edit");
        assert_eq!(control_type_name(50007), "ListItem");
        assert_eq!(control_type_name(50030), "Document");
        assert!(is_editable_role("Edit"));
        assert!(is_editable_role("Document"));
        assert!(!is_editable_role("Button"));
    }
}
