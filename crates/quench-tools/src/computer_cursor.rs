//! Pure-Rust, click-through, non-activating virtual agent cursor & target highlight overlay.
//!
//! Displays a high-speed secondary pointer (distinct color and badge for
//! [`ComputerBackendKind::Freefall`] vs [`ComputerBackendKind::Cua`]) and an optional
//! crisp rounded-rectangle highlight frame around the targeted UIA control whenever a
//! background desktop action executes (`click`, `type_text`, `press_key`, `scroll`).
//!
//! Hard non-interference guarantees:
//! - Uses `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`
//!   and returns `HTTRANSPARENT` from `WM_NCHITTEST` — every mouse click passes
//!   straight through and focus is never stolen.
//! - Never moves or modifies the user's real OS cursor.
//! - Skipped by `list_windows()` (`WS_EX_TOOLWINDOW` and overlay titles).
//! - Blocks on a channel receive when hidden/idle (0% CPU when not in use).

use crate::computer_backend::{ComputerBackendKind, NativeMouseButton};
use crate::computer_uia::ScreenRect;

/// Window title used by the virtual cursor overlay (explicitly skipped by `list_windows`).
pub const CURSOR_OVERLAY_TITLE: &str = "Quench.AgentCursorOverlay";
/// Window title used by the target-element highlight overlay (explicitly skipped by `list_windows`).
pub const HIGHLIGHT_OVERLAY_TITLE: &str = "Quench.AgentHighlightOverlay";

/// Square ARGB canvas size in pixels for the software-rendered layered cursor sprite.
pub const CANVAS_SIZE: usize = 96;
/// Hotspot offset inside the canvas where the arrow tip sits.
pub const HOTSPOT: i32 = 48;
/// Maximum allowed highlight overlay dimension in pixels to bound memory use.
pub const MAX_HIGHLIGHT_DIM: usize = 1920;

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PulseKind {
    None,
    Click(NativeMouseButton),
    Type,
    Scroll { dx: i32, dy: i32 },
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameSpec {
    pub backend: ComputerBackendKind,
    /// Overall alpha multiplier in `0.0..=1.0`.
    pub opacity: f32,
    /// Click-press scale dip in `0.0..=1.0` (`1.0` = pressed, `0.0` = resting).
    pub press: f32,
    /// Animation progress for pulse/ripple effects in `0.0..=1.0`.
    pub pulse_t: f32,
    pub pulse: PulseKind,
}

#[cfg(any(windows, test))]
#[inline]
fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

#[cfg(any(windows, test))]
#[inline]
fn blend_premul(dst: &mut [u8; 4], r: u8, g: u8, b: u8, alpha: f32) {
    let a = clamp01(alpha);
    if a <= 0.001 {
        return;
    }
    let inv = 1.0 - a;
    let db = dst[0] as f32 / 255.0;
    let dg = dst[1] as f32 / 255.0;
    let dr = dst[2] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;

    let out_a = (a + da * inv).clamp(0.0, 1.0);
    let out_r = ((r as f32 / 255.0) * a + dr * inv).clamp(0.0, out_a);
    let out_g = ((g as f32 / 255.0) * a + dg * inv).clamp(0.0, out_a);
    let out_b = ((b as f32 / 255.0) * a + db * inv).clamp(0.0, out_a);

    dst[0] = (out_b * 255.0 + 0.5) as u8;
    dst[1] = (out_g * 255.0 + 0.5) as u8;
    dst[2] = (out_r * 255.0 + 0.5) as u8;
    dst[3] = (out_a * 255.0 + 0.5) as u8;
}

/// Signed distance from point `(px, py)` to segment `a -> b`.
#[cfg(any(windows, test))]
#[inline]
fn dist_to_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let vx = bx - ax;
    let vy = by - ay;
    let wx = px - ax;
    let wy = py - ay;
    let len_sq = vx * vx + vy * vy;
    let t = if len_sq > 1e-6 {
        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let cx = ax + vx * t;
    let cy = ay + vy * t;
    ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt()
}

/// Signed distance to a closed polygon (negative inside, positive outside).
#[cfg(any(windows, test))]
fn sd_polygon(px: f32, py: f32, verts: &[(f32, f32)]) -> f32 {
    let n = verts.len();
    let mut min_d = f32::INFINITY;
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (ax, ay) = verts[i];
        let (bx, by) = verts[j];
        let d = dist_to_segment(px, py, ax, ay, bx, by);
        if d < min_d {
            min_d = d;
        }
        let cond = ((ay > py) != (by > py)) && (px < (bx - ax) * (py - ay) / (by - ay + 1e-9) + ax);
        if cond {
            inside = !inside;
        }
        j = i;
    }
    if inside { -min_d } else { min_d }
}

/// Minimal 3x5 bitmap glyphs for the miniature backend badge (`F` and `C`).
#[cfg(any(windows, test))]
fn glyph_on(ch: char, gx: i32, gy: i32) -> bool {
    if !(0..3).contains(&gx) || !(0..5).contains(&gy) {
        return false;
    }
    match ch {
        'F' => matches!(
            (gx, gy),
            (0, 0) | (1, 0) | (2, 0) | (0, 1) | (0, 2) | (1, 2) | (0, 3) | (0, 4)
        ),
        'C' => matches!(
            (gx, gy),
            (1, 0) | (2, 0) | (0, 1) | (0, 2) | (0, 3) | (1, 4) | (2, 4)
        ),
        _ => false,
    }
}

/// Accent RGB color for the backend badge, pointer fill, and highlight frame.
#[cfg(any(windows, test))]
pub(crate) fn backend_color(kind: ComputerBackendKind) -> (u8, u8, u8) {
    match kind {
        // Freefall: crisp cyan-teal
        ComputerBackendKind::Freefall => (6, 182, 212),
        // Cua: crisp violet
        ComputerBackendKind::Cua => (139, 92, 246),
    }
}

/// Renders one `CANVAS_SIZE x CANVAS_SIZE` premultiplied BGRA cursor sprite frame.
#[cfg(any(windows, test))]
pub(crate) fn render_cursor_frame(spec: FrameSpec, out: &mut [u8]) {
    out.fill(0);
    let opacity = clamp01(spec.opacity);
    if opacity <= 0.001 || out.len() < CANVAS_SIZE * CANVAS_SIZE * 4 {
        return;
    }

    let (ar, ag, ab) = backend_color(spec.backend);
    let cx = HOTSPOT as f32;
    let cy = HOTSPOT as f32;
    let scale = 1.0 - 0.14 * clamp01(spec.press);

    let base_verts: [(f32, f32); 7] = [
        (0.0, 0.0),
        (0.0, 21.0),
        (5.4, 16.0),
        (9.2, 23.8),
        (12.3, 22.3),
        (8.6, 14.5),
        (15.2, 14.5),
    ];
    let verts: [(f32, f32); 7] = base_verts.map(|(x, y)| (cx + x * scale, cy + y * scale));
    let shadow_verts: [(f32, f32); 7] = verts.map(|(x, y)| (x + 1.2, y + 2.0));

    let badge_cx = cx + 19.5;
    let badge_cy = cy + 22.0;
    let badge_r = 7.2f32;
    let glyph = match spec.backend {
        ComputerBackendKind::Freefall => 'F',
        ComputerBackendKind::Cua => 'C',
    };

    let t = clamp01(spec.pulse_t);
    for py in 0..CANVAS_SIZE {
        let fy = py as f32 + 0.5;
        for px in 0..CANVAS_SIZE {
            let fx = px as f32 + 0.5;
            let idx = (py * CANVAS_SIZE + px) * 4;
            let pix: &mut [u8; 4] = match (&mut out[idx..idx + 4]).try_into() {
                Ok(p) => p,
                Err(_) => continue,
            };

            let dx = fx - cx;
            let dy = fy - cy;
            let dist = (dx * dx + dy * dy).sqrt();

            // 1. Action pulse / click ripple centered exactly at hotspot.
            match spec.pulse {
                PulseKind::Click(button) if t < 1.0 => {
                    let (rr, rg, rb) = match button {
                        NativeMouseButton::Left => (ar, ag, ab),
                        NativeMouseButton::Right => (245, 158, 11),
                        NativeMouseButton::Middle => (16, 185, 129),
                    };
                    let ring_r = 4.0 + t * 28.0;
                    let ring_fade = (1.0 - t) * (1.0 - t);
                    let ring_d = (dist - ring_r).abs();
                    if ring_d < 3.0 {
                        let a = ((3.0 - ring_d) / 3.0).clamp(0.0, 1.0) * 0.85 * ring_fade * opacity;
                        blend_premul(pix, rr, rg, rb, a);
                    }
                    if dist < ring_r * 0.72 {
                        blend_premul(pix, rr, rg, rb, 0.14 * ring_fade * opacity);
                    }
                }
                PulseKind::Type if t < 1.0 => {
                    let wave = (1.0 - (t - 0.5).abs() * 2.0).clamp(0.0, 1.0);
                    let halo_r = 10.0 + wave * 5.0;
                    if dist < halo_r {
                        let falloff = (1.0 - dist / halo_r).clamp(0.0, 1.0);
                        blend_premul(pix, ar, ag, ab, falloff * 0.35 * opacity);
                    }
                }
                PulseKind::Scroll { dx: sdx, dy: sdy } if t < 1.0 => {
                    let fade = 1.0 - t;
                    let dir_x = sdx.signum() as f32;
                    let dir_y = if sdy != 0 {
                        -(sdy.signum() as f32)
                    } else {
                        0.0
                    };
                    let shift = t * 14.0;
                    let dot_x = cx + dir_x * (12.0 + shift);
                    let dot_y = cy + dir_y * (12.0 + shift);
                    let dd = ((fx - dot_x).powi(2) + (fy - dot_y).powi(2)).sqrt();
                    if dd < 4.5 {
                        let a = ((4.5 - dd) / 4.5).clamp(0.0, 1.0) * 0.8 * fade * opacity;
                        blend_premul(pix, ar, ag, ab, a);
                    }
                }
                _ => {}
            }

            // 2. Soft drop shadow beneath arrow.
            let s_d = sd_polygon(fx, fy, &shadow_verts);
            if s_d < 3.0 {
                let shadow_a = ((3.0 - s_d) / 3.8).clamp(0.0, 1.0) * 0.34 * opacity;
                blend_premul(pix, 0, 0, 0, shadow_a);
            }

            // 3. White outline + colored arrow body.
            let a_d = sd_polygon(fx, fy, &verts);
            if a_d < 1.9 {
                let edge = ((1.9 - a_d) / 1.0).clamp(0.0, 1.0);
                blend_premul(pix, 255, 255, 255, edge * opacity);
            }
            if a_d < 0.35 {
                let fill = ((0.35 - a_d) / 1.0).clamp(0.0, 1.0);
                blend_premul(pix, ar, ag, ab, fill * opacity);
            }

            // 4. Compact backend badge pill (`F` or `C`).
            let bd = ((fx - badge_cx).powi(2) + (fy - badge_cy).powi(2)).sqrt();
            if bd < badge_r + 1.6 {
                let sh_d =
                    ((fx - (badge_cx + 0.8)).powi(2) + (fy - (badge_cy + 1.2)).powi(2)).sqrt();
                if sh_d < badge_r + 2.0 {
                    let sa = ((badge_r + 2.0 - sh_d) / 2.5).clamp(0.0, 1.0) * 0.3 * opacity;
                    blend_premul(pix, 0, 0, 0, sa);
                }
                let border = ((badge_r + 1.2 - bd) / 1.0).clamp(0.0, 1.0);
                blend_premul(pix, 255, 255, 255, border * opacity);
                let inner = ((badge_r - bd) / 1.0).clamp(0.0, 1.0);
                blend_premul(pix, ar, ag, ab, inner * opacity);

                let gx = ((fx - (badge_cx - 2.4)) / 1.6).floor() as i32;
                let gy = ((fy - (badge_cy - 4.0)) / 1.6).floor() as i32;
                if glyph_on(glyph, gx, gy) {
                    blend_premul(pix, 255, 255, 255, opacity);
                }
            }
        }
    }
}

/// Renders an anti-aliased rounded-rectangle highlight frame (premultiplied BGRA) of size
/// `width x height` around a targeted UIA control.
#[cfg(any(windows, test))]
pub(crate) fn render_highlight_frame(
    kind: ComputerBackendKind,
    width: usize,
    height: usize,
    opacity: f32,
    out: &mut [u8],
) {
    out.fill(0);
    let alpha = clamp01(opacity);
    if alpha <= 0.001 || width < 4 || height < 4 || out.len() < width * height * 4 {
        return;
    }
    let (ar, ag, ab) = backend_color(kind);
    let pad = 2.0f32;
    let hw = width as f32 * 0.5;
    let hh = height as f32 * 0.5;
    let bx = (hw - pad).max(1.0);
    let by = (hh - pad).max(1.0);
    let radius = 6.0f32.min(bx).min(by);
    let border_w = 2.4f32;

    for py in 0..height {
        let dy = (py as f32 + 0.5 - hh).abs() - (by - radius);
        let qy = dy.max(0.0);
        for px in 0..width {
            let dx = (px as f32 + 0.5 - hw).abs() - (bx - radius);
            let qx = dx.max(0.0);
            let sdf = (qx * qx + qy * qy).sqrt() + dx.max(dy).min(0.0) - radius;

            // Skip interior pixels far from border except for subtle tint.
            let idx = (py * width + px) * 4;
            let pix: &mut [u8; 4] = match (&mut out[idx..idx + 4]).try_into() {
                Ok(p) => p,
                Err(_) => continue,
            };
            if sdf < -0.5 {
                // Soft translucent fill inside the highlighted control.
                blend_premul(pix, ar, ag, ab, 0.08 * alpha);
            }
            if sdf < 1.5 && sdf > -border_w - 0.8 {
                let outer_cov = (1.5 - sdf).clamp(0.0, 1.0);
                let inner_cov = (sdf + border_w + 0.8).clamp(0.0, 1.0);
                let cov = outer_cov.min(inner_cov);
                blend_premul(pix, ar, ag, ab, cov * 0.92 * alpha);
            }
        }
    }
}

/// Announces a background mouse click at `(screen_x, screen_y)` with optional target highlight rect.
pub fn notify_click_rect(
    backend: ComputerBackendKind,
    screen_x: i32,
    screen_y: i32,
    highlight: Option<ScreenRect>,
    button: NativeMouseButton,
) {
    #[cfg(windows)]
    win32::send(win32::CursorCmd::Action {
        backend,
        x: screen_x,
        y: screen_y,
        highlight,
        pulse: PulseKind::Click(button),
    });
    #[cfg(not(windows))]
    let _ = (backend, screen_x, screen_y, highlight, button);
}

/// Announces a background mouse click at screen coordinates `(screen_x, screen_y)`.
pub fn notify_click(
    backend: ComputerBackendKind,
    screen_x: i32,
    screen_y: i32,
    button: NativeMouseButton,
) {
    notify_click_rect(backend, screen_x, screen_y, None, button);
}

/// Announces background typing or key press with optional target highlight rect.
pub fn notify_type_rect(
    backend: ComputerBackendKind,
    screen_x: i32,
    screen_y: i32,
    highlight: Option<ScreenRect>,
) {
    #[cfg(windows)]
    win32::send(win32::CursorCmd::Action {
        backend,
        x: screen_x,
        y: screen_y,
        highlight,
        pulse: PulseKind::Type,
    });
    #[cfg(not(windows))]
    let _ = (backend, screen_x, screen_y, highlight);
}

/// Announces background typing or key press near screen coordinates `(screen_x, screen_y)`.
pub fn notify_type(backend: ComputerBackendKind, screen_x: i32, screen_y: i32) {
    notify_type_rect(backend, screen_x, screen_y, None);
}

/// Announces background scroll with optional target highlight rect.
pub fn notify_scroll_rect(
    backend: ComputerBackendKind,
    screen_x: i32,
    screen_y: i32,
    highlight: Option<ScreenRect>,
    dx_ticks: i32,
    dy_ticks: i32,
) {
    #[cfg(windows)]
    win32::send(win32::CursorCmd::Action {
        backend,
        x: screen_x,
        y: screen_y,
        highlight,
        pulse: PulseKind::Scroll {
            dx: dx_ticks,
            dy: dy_ticks,
        },
    });
    #[cfg(not(windows))]
    let _ = (backend, screen_x, screen_y, highlight, dx_ticks, dy_ticks);
}

/// Announces background scroll at screen coordinates `(screen_x, screen_y)`.
pub fn notify_scroll(
    backend: ComputerBackendKind,
    screen_x: i32,
    screen_y: i32,
    dx_ticks: i32,
    dy_ticks: i32,
) {
    notify_scroll_rect(backend, screen_x, screen_y, None, dx_ticks, dy_ticks);
}

#[cfg(windows)]
mod win32 {
    use super::*;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr::null_mut;
    use std::sync::OnceLock;
    use std::sync::mpsc::{self, RecvTimeoutError, Sender};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
        ReleaseDC, SelectObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HTTRANSPARENT, MSG,
        PM_REMOVE, PeekMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow,
        TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_NCHITTEST, WNDCLASSEXW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    };

    // High-speed Skydive-class timing: crisp 65ms glide, snappy 320ms pulse, clean fade-out.
    const GLIDE_DURATION: Duration = Duration::from_millis(65);
    const PULSE_DURATION: Duration = Duration::from_millis(320);
    const IDLE_HOLD: Duration = Duration::from_millis(2200);
    const FADE_OUT: Duration = Duration::from_millis(320);
    const HIGHLIGHT_DURATION: Duration = Duration::from_millis(480);
    const FRAME_INTERVAL: Duration = Duration::from_millis(8);

    pub(crate) enum CursorCmd {
        Action {
            backend: ComputerBackendKind,
            x: i32,
            y: i32,
            highlight: Option<ScreenRect>,
            pulse: PulseKind,
        },
    }

    static CURSOR_TX: OnceLock<Option<Sender<CursorCmd>>> = OnceLock::new();

    pub(crate) fn send(cmd: CursorCmd) {
        let tx = CURSOR_TX.get_or_init(spawn_cursor_thread);
        if let Some(sender) = tx {
            let _ = sender.send(cmd);
        }
    }

    fn spawn_cursor_thread() -> Option<Sender<CursorCmd>> {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("quench-agent-cursor".to_owned())
            .spawn(move || run_cursor_loop(rx))
            .ok()?;
        Some(tx)
    }

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCHITTEST {
            return HTTRANSPARENT as LRESULT;
        }
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    struct LayeredCanvas {
        hwnd: HWND,
        mem_dc: *mut c_void,
        dib: *mut c_void,
        old_obj: *mut c_void,
        bits: *mut u8,
        width: usize,
        height: usize,
        visible: bool,
    }

    impl LayeredCanvas {
        fn create(title_str: &str, width: usize, height: usize) -> Option<Self> {
            let class_name = wide_nul("QuenchAgentCursorOverlayClass");
            let title = wide_nul(title_str);
            unsafe {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(wnd_proc),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    hInstance: null_mut(),
                    hIcon: null_mut(),
                    hCursor: null_mut(),
                    hbrBackground: null_mut(),
                    lpszMenuName: null_mut(),
                    lpszClassName: class_name.as_ptr(),
                    hIconSm: null_mut(),
                };
                let _ = RegisterClassExW(&wc);

                let ex_style = WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW;
                let hwnd = CreateWindowExW(
                    ex_style,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    0,
                    0,
                    width as i32,
                    height as i32,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                );
                if hwnd.is_null() {
                    return None;
                }

                let screen_dc = GetDC(null_mut());
                if screen_dc.is_null() {
                    DestroyWindow(hwnd);
                    return None;
                }
                let mem_dc = CreateCompatibleDC(screen_dc);
                if mem_dc.is_null() {
                    ReleaseDC(null_mut(), screen_dc);
                    DestroyWindow(hwnd);
                    return None;
                }

                let Some((dib, bits)) = Self::alloc_dib(screen_dc, width, height) else {
                    ReleaseDC(null_mut(), screen_dc);
                    DeleteDC(mem_dc);
                    DestroyWindow(hwnd);
                    return None;
                };
                ReleaseDC(null_mut(), screen_dc);
                let old_obj = SelectObject(mem_dc, dib);
                Some(Self {
                    hwnd,
                    mem_dc,
                    dib,
                    old_obj,
                    bits,
                    width,
                    height,
                    visible: false,
                })
            }
        }

        unsafe fn alloc_dib(
            screen_dc: *mut c_void,
            width: usize,
            height: usize,
        ) -> Option<(*mut c_void, *mut u8)> {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down BGRA
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [Default::default(); 1],
            };
            let mut raw_bits: *mut c_void = null_mut();
            let dib = unsafe {
                CreateDIBSection(
                    screen_dc,
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut raw_bits,
                    null_mut(),
                    0,
                )
            };
            if dib.is_null() || raw_bits.is_null() {
                None
            } else {
                Some((dib, raw_bits.cast::<u8>()))
            }
        }

        fn ensure_size(&mut self, width: usize, height: usize) -> bool {
            if self.width == width && self.height == height {
                return true;
            }
            if width == 0 || height == 0 || width > MAX_HIGHLIGHT_DIM || height > MAX_HIGHLIGHT_DIM
            {
                return false;
            }
            unsafe {
                let screen_dc = GetDC(null_mut());
                if screen_dc.is_null() {
                    return false;
                }
                let Some((new_dib, new_bits)) = Self::alloc_dib(screen_dc, width, height) else {
                    ReleaseDC(null_mut(), screen_dc);
                    return false;
                };
                ReleaseDC(null_mut(), screen_dc);
                let prev = SelectObject(self.mem_dc, new_dib);
                DeleteObject(prev);
                self.dib = new_dib;
                self.bits = new_bits;
                self.width = width;
                self.height = height;
            }
            true
        }

        fn present_at(&mut self, left: i32, top: i32, frame: &[u8]) {
            let byte_len = self.width * self.height * 4;
            if frame.len() < byte_len {
                return;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(frame.as_ptr(), self.bits, byte_len);
                let dst = POINT { x: left, y: top };
                let src = POINT { x: 0, y: 0 };
                let sz = SIZE {
                    cx: self.width as i32,
                    cy: self.height as i32,
                };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    self.hwnd,
                    null_mut(),
                    &dst,
                    &sz,
                    self.mem_dc,
                    &src,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
                if !self.visible {
                    ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    self.visible = true;
                }
            }
        }

        fn hide(&mut self) {
            if self.visible {
                unsafe {
                    ShowWindow(self.hwnd, SW_HIDE);
                }
                self.visible = false;
            }
        }
    }

    impl Drop for LayeredCanvas {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.mem_dc, self.old_obj);
                DeleteObject(self.dib);
                DeleteDC(self.mem_dc);
                DestroyWindow(self.hwnd);
            }
        }
    }

    fn pump_messages() {
        let mut msg = MSG {
            hwnd: null_mut(),
            message: 0,
            wParam: 0,
            lParam: 0,
            time: 0,
            pt: POINT { x: 0, y: 0 },
        };
        unsafe {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn ease_out_cubic(t: f32) -> f32 {
        let u = 1.0 - clamp01(t);
        1.0 - u * u * u
    }

    fn run_cursor_loop(rx: mpsc::Receiver<CursorCmd>) {
        let Some(mut cursor) =
            LayeredCanvas::create(CURSOR_OVERLAY_TITLE, CANVAS_SIZE, CANVAS_SIZE)
        else {
            return;
        };
        let mut highlight = LayeredCanvas::create(HIGHLIGHT_OVERLAY_TITLE, 64, 64);

        let mut cursor_frame = vec![0u8; CANVAS_SIZE * CANVAS_SIZE * 4];
        let mut hl_frame = Vec::<u8>::new();

        let mut backend = ComputerBackendKind::Freefall;
        let mut start_pos = (0.0f32, 0.0f32);
        let mut cur_pos = (0.0f32, 0.0f32);
        let mut target_pos = (0.0f32, 0.0f32);
        let mut has_pos = false;
        let mut move_at = Instant::now();
        let mut pulse_at = Instant::now();
        let mut last_active = Instant::now();
        let mut pulse = PulseKind::None;

        let mut hl_rect: Option<ScreenRect> = None;
        let mut hl_at = Instant::now();

        loop {
            pump_messages();
            let hl_visible = highlight.as_ref().is_some_and(|h| h.visible);
            let first = if cursor.visible || hl_visible {
                match rx.recv_timeout(FRAME_INTERVAL) {
                    Ok(cmd) => Some(cmd),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(cmd) => Some(cmd),
                    Err(_) => break,
                }
            };

            let mut apply = |cmd: CursorCmd| match cmd {
                CursorCmd::Action {
                    backend: kind,
                    x,
                    y,
                    highlight: rect,
                    pulse: kind_pulse,
                } => {
                    let now = Instant::now();
                    backend = kind;
                    if !has_pos || !cursor.visible {
                        cur_pos = (x as f32, y as f32);
                        start_pos = cur_pos;
                        target_pos = cur_pos;
                        has_pos = true;
                        move_at = now - GLIDE_DURATION;
                    } else {
                        start_pos = cur_pos;
                        target_pos = (x as f32, y as f32);
                        move_at = now;
                    }
                    pulse = kind_pulse;
                    pulse_at = now;
                    last_active = now;
                    if let Some(r) = rect
                        && r.width() >= 4
                        && r.height() >= 4
                        && (r.width() as usize) <= MAX_HIGHLIGHT_DIM
                        && (r.height() as usize) <= MAX_HIGHLIGHT_DIM
                    {
                        hl_rect = Some(r);
                        hl_at = now;
                    }
                }
            };

            if let Some(cmd) = first {
                apply(cmd);
                while let Ok(extra) = rx.try_recv() {
                    apply(extra);
                }
            }

            let now = Instant::now();

            // Render / fade target highlight box independently.
            if let Some(hl_win) = highlight.as_mut() {
                if let Some(r) = hl_rect {
                    let age = now.saturating_duration_since(hl_at);
                    if age >= HIGHLIGHT_DURATION {
                        hl_win.hide();
                        hl_rect = None;
                    } else {
                        let w = r.width() as usize;
                        let h = r.height() as usize;
                        let op =
                            1.0 - (age.as_secs_f32() / HIGHLIGHT_DURATION.as_secs_f32()).powi(2);
                        let need = w * h * 4;
                        if hl_frame.len() < need {
                            hl_frame.resize(need, 0);
                        }
                        if hl_win.ensure_size(w, h) {
                            render_highlight_frame(backend, w, h, op, &mut hl_frame[..need]);
                            hl_win.present_at(r.left, r.top, &hl_frame[..need]);
                        }
                    }
                } else {
                    hl_win.hide();
                }
            }

            let idle = now.saturating_duration_since(last_active);
            let total_life = IDLE_HOLD + FADE_OUT;
            if idle >= total_life {
                cursor.hide();
                pulse = PulseKind::None;
                continue;
            }

            let move_t = (now.saturating_duration_since(move_at).as_secs_f32()
                / GLIDE_DURATION.as_secs_f32())
            .clamp(0.0, 1.0);
            let eased = ease_out_cubic(move_t);
            cur_pos = (
                start_pos.0 + (target_pos.0 - start_pos.0) * eased,
                start_pos.1 + (target_pos.1 - start_pos.1) * eased,
            );

            let pulse_t = (now.saturating_duration_since(pulse_at).as_secs_f32()
                / PULSE_DURATION.as_secs_f32())
            .clamp(0.0, 1.0);
            let press = if matches!(pulse, PulseKind::Click(_)) && pulse_t < 0.35 {
                1.0 - pulse_t / 0.35
            } else {
                0.0
            };
            let opacity = if idle <= IDLE_HOLD {
                1.0
            } else {
                1.0 - (idle - IDLE_HOLD).as_secs_f32() / FADE_OUT.as_secs_f32()
            };

            render_cursor_frame(
                FrameSpec {
                    backend,
                    opacity,
                    press,
                    pulse_t,
                    pulse,
                },
                &mut cursor_frame,
            );
            cursor.present_at(
                (cur_pos.0.round() as i32).saturating_sub(HOTSPOT),
                (cur_pos.1.round() as i32).saturating_sub(HOTSPOT),
                &cursor_frame,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_premultiplied(buf: &[u8]) {
        for chunk in buf.as_chunks::<4>().0 {
            let a = chunk[3];
            assert!(
                chunk[0] <= a && chunk[1] <= a && chunk[2] <= a,
                "invalid premultiplied BGRA pixel: {chunk:?}"
            );
        }
    }

    #[test]
    fn renders_distinct_premultiplied_sprites_for_freefall_and_cua() {
        let mut ff = vec![0u8; CANVAS_SIZE * CANVAS_SIZE * 4];
        let mut cua = vec![0u8; CANVAS_SIZE * CANVAS_SIZE * 4];
        render_cursor_frame(
            FrameSpec {
                backend: ComputerBackendKind::Freefall,
                opacity: 1.0,
                press: 0.0,
                pulse_t: 0.25,
                pulse: PulseKind::Click(NativeMouseButton::Left),
            },
            &mut ff,
        );
        render_cursor_frame(
            FrameSpec {
                backend: ComputerBackendKind::Cua,
                opacity: 1.0,
                press: 0.0,
                pulse_t: 0.25,
                pulse: PulseKind::Click(NativeMouseButton::Left),
            },
            &mut cua,
        );
        assert_premultiplied(&ff);
        assert_premultiplied(&cua);
        assert_ne!(ff, cua, "Freefall and Cua cursors must look distinct");

        let tip = (HOTSPOT as usize * CANVAS_SIZE + HOTSPOT as usize) * 4;
        assert!(ff[tip + 3] > 180, "expected opaque arrow tip alpha");

        let ring = (HOTSPOT as usize * CANVAS_SIZE + (HOTSPOT as usize - 11)) * 4;
        assert!(ff[ring + 3] > 0, "expected click ripple alpha");
    }

    #[test]
    fn zero_opacity_produces_fully_transparent_frame() {
        let mut buf = vec![0xAAu8; CANVAS_SIZE * CANVAS_SIZE * 4];
        render_cursor_frame(
            FrameSpec {
                backend: ComputerBackendKind::Freefall,
                opacity: 0.0,
                press: 0.0,
                pulse_t: 0.1,
                pulse: PulseKind::Click(NativeMouseButton::Right),
            },
            &mut buf,
        );
        assert!(buf.iter().all(|&b| b == 0));

        for pulse in [
            PulseKind::None,
            PulseKind::Type,
            PulseKind::Scroll { dx: 0, dy: -1 },
        ] {
            render_cursor_frame(
                FrameSpec {
                    backend: ComputerBackendKind::Cua,
                    opacity: 1.0,
                    press: 0.0,
                    pulse_t: 0.4,
                    pulse,
                },
                &mut buf,
            );
            assert_premultiplied(&buf);
        }
    }

    #[test]
    fn renders_premultiplied_highlight_frame_border_and_tint() {
        let (w, h) = (120usize, 44usize);
        let mut buf = vec![0u8; w * h * 4];
        render_highlight_frame(ComputerBackendKind::Freefall, w, h, 1.0, &mut buf);
        assert_premultiplied(&buf);
        // Border pixel near top edge should be strongly visible.
        let top_border = (2 * w + w / 2) * 4;
        assert!(buf[top_border + 3] > 150, "expected crisp highlight border");
        // Center pixel should have soft translucent fill only.
        let center = (h / 2 * w + w / 2) * 4;
        assert!(buf[center + 3] > 0 && buf[center + 3] < 60);
    }
}
