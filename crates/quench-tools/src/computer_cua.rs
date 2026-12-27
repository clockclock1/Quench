//! Built-in pure-Rust refactoring of `cua-driver` (background-only).
//!
//! Replaces the external `cua-driver` executable with an in-process Rust backend
//! preserving `cua-driver` conventions (window-local coordinates, structured window
//! state markdown, left/right/middle click, typing, non-modifier key press, scroll)
//! while enforcing the same strict non-interference contract as [`FreefallBackend`]:
//! never moves the physical mouse cursor, never steals focus or activates a window,
//! never calls `SendInput`, and never falls back to full-screen capture.

use std::sync::atomic::AtomicBool;

use crate::computer_backend::{
    ComputerBackendKind, DesktopBackend, NativeCaptureResult, NativeMouseButton,
    NativeTargetBinding, NativeUiTreeResult, NativeWindowInfo,
};
use crate::computer_freefall::FreefallBackend;
use crate::error::ToolError;

/// Built-in pure-Rust `cua-driver` desktop backend (strictly background-only).
#[derive(Clone)]
pub struct CuaRustBackend {
    inner: FreefallBackend,
}

impl Default for CuaRustBackend {
    fn default() -> Self {
        Self {
            inner: FreefallBackend::new_with_cursor(ComputerBackendKind::Cua),
        }
    }
}

impl CuaRustBackend {
    /// Creates a new built-in pure-Rust `cua-driver` backend.
    pub fn new() -> Self {
        Self::default()
    }
}

impl DesktopBackend for CuaRustBackend {
    fn kind(&self) -> ComputerBackendKind {
        ComputerBackendKind::Cua
    }

    fn list_windows(&self) -> Result<Vec<NativeWindowInfo>, ToolError> {
        self.inner.list_windows()
    }

    fn bind_window(&self, window_id: u64) -> Result<NativeTargetBinding, ToolError> {
        self.inner.bind_window(window_id)
    }

    fn capture_window(
        &self,
        binding: &NativeTargetBinding,
    ) -> Result<NativeCaptureResult, ToolError> {
        self.inner.capture_window(binding)
    }

    fn ui_tree(
        &self,
        binding: &NativeTargetBinding,
        max_nodes: u32,
        max_depth: u32,
    ) -> Result<NativeUiTreeResult, ToolError> {
        let mut tree = self.inner.ui_tree(binding, max_nodes, max_depth)?;
        tree.markdown = format!(
            "# Cua window state (background-only, {}x{}, {} elements)\n{}",
            tree.width,
            tree.height,
            tree.nodes.len(),
            tree.markdown
        );
        Ok(tree)
    }

    fn click(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        button: NativeMouseButton,
        clicks: u8,
    ) -> Result<(), ToolError> {
        self.inner.click(binding, x, y, button, clicks)
    }

    fn type_text(
        &self,
        binding: &NativeTargetBinding,
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<usize, ToolError> {
        self.inner.type_text(binding, text, cancel)
    }

    fn press_key(
        &self,
        binding: &NativeTargetBinding,
        key: &str,
        modifiers: &[String],
    ) -> Result<(), ToolError> {
        self.inner.press_key(binding, key, modifiers)
    }

    fn scroll(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        dx_ticks: i32,
        dy_ticks: i32,
    ) -> Result<(), ToolError> {
        self.inner.scroll(binding, x, y, dx_ticks, dy_ticks)
    }

    fn click_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        button: NativeMouseButton,
        clicks: u8,
    ) -> Result<Option<crate::computer_uia::UiaActionOutcome>, ToolError> {
        self.inner.click_with_outcome(binding, x, y, button, clicks)
    }

    fn type_text_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<(usize, Option<crate::computer_uia::UiaActionOutcome>), ToolError> {
        self.inner.type_text_with_outcome(binding, text, cancel)
    }

    fn scroll_with_outcome(
        &self,
        binding: &NativeTargetBinding,
        x: i32,
        y: i32,
        dx_ticks: i32,
        dy_ticks: i32,
    ) -> Result<Option<crate::computer_uia::UiaActionOutcome>, ToolError> {
        self.inner
            .scroll_with_outcome(binding, x, y, dx_ticks, dy_ticks)
    }
}
