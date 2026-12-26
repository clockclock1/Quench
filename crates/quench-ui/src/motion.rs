//! Motion tokens shared by every view.
//!
//! The values mirror the reference desktop shell so hover/enter/exit feedback
//! feels identical across both apps:
//!
//! | token | duration | used for |
//! |---|---|---|
//! | [`FAST_MS`] | 150 | hover, press and control feedback |
//! | [`NORMAL_MS`] | 200 | entering or leaving a surface |
//! | [`SLOW_MS`] | 300 | larger or staggered entrances |
//!
//! Easing: [`ease_out`] for anything appearing (and hover), [`ease_in`] for
//! exits. GPUI renders animated elements in their static end state when
//! [`gpui::App::reduce_motion`] is set, so every helper here honours the OS
//! reduced-motion preference without extra branching.

use std::time::Duration;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Duration of hover / press / control feedback transitions.
pub const FAST_MS: u64 = 150;
/// Short tactile state transitions on already-mounted controls.
pub const CONTROL_FEEDBACK_MS: u64 = 110;
/// Sheet entrance: a clear, one-shot movement rather than an ongoing pulse.
pub const PICKER_ENTER_MS: u64 = 180;

pub fn control_feedback() -> gpui_kit::base::motion::Transition {
    gpui_kit::base::motion::Transition::new(Duration::from_millis(CONTROL_FEEDBACK_MS))
        .ease(ease_out())
}

pub fn picker_entrance() -> Animation {
    enter(PICKER_ENTER_MS)
}
/// Delay the neutral cold-history indicator so brief reads never flash it.
pub const SESSION_PREVIEW_INDICATOR_DELAY: Duration = Duration::from_millis(180);
/// Duration of a surface entering or leaving.
pub const NORMAL_MS: u64 = 200;
/// Duration of a larger or staggered entrance.
pub const SLOW_MS: u64 = 300;
/// Distance a surface travels while entering, in pixels.
pub const SURFACE_ENTER_OFFSET: f32 = 8.0;
/// Scale a surface starts from while entering.
pub const SURFACE_ENTER_SCALE: f32 = 0.98;

/// Builds a one-shot animation id for a surface that can re-enter.
///
/// GPUI keeps the start time with the element id. Keep the id stable during one
/// presentation and increment `epoch` only when a new entrance should play.
pub fn scoped_id(name: &'static str, epoch: u64) -> ElementId {
    ElementId::Name(format!("{name}-{epoch}").into())
}

/// `cubic-bezier(0.22, 1, 0.36, 1)` — a fast start with a long, soft landing.
pub fn ease_out() -> impl Fn(f32) -> f32 + 'static {
    |t: f32| {
        let t = t.clamp(0.0, 1.0);
        // Approximates the reference curve closely enough for 150-300ms motion.
        let inv = 1.0 - t;
        1.0 - inv * inv * inv
    }
}

/// `cubic-bezier(0.4, 0, 1, 1)` — reserved for exits.
pub fn ease_in() -> impl Fn(f32) -> f32 + 'static {
    |t: f32| {
        let t = t.clamp(0.0, 1.0);
        t * t * t
    }
}

/// Quintic smootherstep — zero velocity and zero acceleration at both ends, ideal
/// for auto-collapse accordions and symmetric height transitions.
pub fn smootherstep() -> impl Fn(f32) -> f32 + 'static {
    |t: f32| {
        let t = t.clamp(0.0, 1.0);
        t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
    }
}

/// Opacity curve for unfolding/retracting disclosure content: avoids washed-out mid-frames.
pub fn disclosure_opacity(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

/// One-shot animation lasting `ms` and using [`ease_out`].
pub fn enter(ms: u64) -> Animation {
    Animation::new(Duration::from_millis(ms)).with_easing(ease_out())
}

/// One-shot animation lasting `ms` and using [`ease_in`].
pub fn exit(ms: u64) -> Animation {
    Animation::new(Duration::from_millis(ms)).with_easing(ease_in())
}

/// A one-shot 200ms `ease_out` animation, the default for a surface appearing.
pub fn surface_in() -> Animation {
    enter(NORMAL_MS)
}

/// A crisp 150ms `ease_out` entrance for popovers, menus, and inline panels.
pub fn pop_in() -> Animation {
    enter(FAST_MS)
}

/// Opacity multiplier for a fade-in that has progressed `progress` of the way.
pub fn fade(progress: f32) -> f32 {
    progress.clamp(0.0, 1.0)
}

/// Stationary entrance that keeps focused or pointer-addressable content legible
/// before the first animation frame. Intended for small, already interactive surfaces.
pub(crate) fn settle_opacity(progress: f32) -> f32 {
    lerp(0.62, 1.0, progress)
}

/// Stationary entrance for a keyed presentation. No hit boxes move and the
/// editor remains focusable even on the first frame. Do not key on live text.
pub(crate) fn enter_in_place<E: IntoElement + Styled + 'static>(
    content: E,
    id: &'static str,
    reduced: bool,
) -> AnyElement {
    if reduced {
        content.into_any_element()
    } else {
        content
            .with_animation(id, pop_in(), |el, p| el.opacity(settle_opacity(p)))
            .into_any_element()
    }
}

/// Vertical offset in pixels for a surface that slides up while entering.
pub fn slide_up(progress: f32, distance: f32) -> f32 {
    (1.0 - progress.clamp(0.0, 1.0)) * distance
}

/// Vertical offset in pixels for a top-anchored surface that glides gently down into place.
pub fn slide_down(progress: f32, distance: f32) -> f32 {
    -(1.0 - progress.clamp(0.0, 1.0)) * distance
}

/// Crisp 150ms stateful value transition policy (chevrons, focus rings, active indicators).
pub fn focus_transition() -> gpui_kit::base::motion::Transition {
    gpui_kit::base::motion::Transition::new(Duration::from_millis(FAST_MS))
}

/// Scale for a surface that grows from [`SURFACE_ENTER_SCALE`] into place.
pub fn surface_scale(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    SURFACE_ENTER_SCALE + (1.0 - SURFACE_ENTER_SCALE) * p
}

/// Interpolate `from`→`to` along an eased `progress`.
pub fn lerp(from: f32, to: f32, progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    from + (to - from) * p
}

/// Repeating low-contrast pulse, fully opaque with reduced motion.
///
/// Runs uncapped on the display's native VSync clock (60–240Hz+).
pub(crate) fn pulse() -> Animation {
    Animation::new(Duration::from_millis(1100))
        .repeat_synced()
        .with_easing(|p| 0.72 + 0.28 * (p * std::f32::consts::TAU).cos())
}

/// Only the standalone first-token row runs this repeating animation.
///
/// Runs uncapped on the display's native VSync clock (60–240Hz+).
pub(crate) fn generation_wait_cycle() -> Animation {
    Animation::new(Duration::from_millis(1100)).repeat_synced()
}

pub(crate) fn generation_dot_opacity(phase: f32, index: usize) -> f32 {
    let sweep = (phase - index as f32 * 0.16) * std::f32::consts::TAU;
    0.28 + 0.72 * (0.5 + 0.5 * sweep.cos()).powi(3)
}

/// Opt-in, local diagnostics only. Times calls into the root render path during a
/// dock transition, not DXGI presents, scan-out, or GPU completion.
pub(crate) struct DockRenderTrace {
    surface: &'static str,
    last: Option<std::time::Instant>,
    micros: Vec<u64>,
}

impl DockRenderTrace {
    pub(crate) fn from_env() -> Option<Self> {
        Self::for_surface("dock")
    }

    pub(crate) fn for_surface(surface: &'static str) -> Option<Self> {
        (std::env::var("QUENCH_MOTION_TRACE").as_deref() == Ok("1")).then(|| Self {
            surface,
            last: None,
            micros: Vec::new(),
        })
    }

    pub(crate) fn observe(&mut self, moving: bool, now: std::time::Instant) {
        if let Some(previous) = self.last {
            if self.micros.len() < 2048 {
                self.micros
                    .push(now.duration_since(previous).as_micros() as u64);
            }
        }
        self.last = moving.then_some(now);
        if !moving && !self.micros.is_empty() {
            self.micros.sort_unstable();
            let n = self.micros.len();
            tracing::info!(
                target: "quench_ui::motion",
                samples = n,
                p50_us = self.micros[(n - 1) / 2],
                p95_us = self.micros[(n * 95).div_ceil(100).saturating_sub(1)],
                max_us = self.micros[n - 1],
                "{} render intervals (CPU entry, not presents)", self.surface
            );
            self.micros.clear();
        }
    }
}

const MIN_CHAT_WIDTH: f32 = 444.;
const MIN_SIDEBAR_WIDTH: f32 = 240.;
const MIN_DRAWER_WIDTH: f32 = 300.;

/// Allocated widths with a minimum usable chat column. Overlays do not consume
/// space and are used only where even a single dock cannot fit.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Layout {
    /// Workspace preview occupies the chat column without resizing the native window.
    pub drawer_maximized: bool,
    pub left: f32,
    pub right: f32,
    pub overlay: bool,
    pub width: f32,
}
impl Layout {
    pub fn fit(width: f32, left: f32, right: f32) -> Self {
        let room = (width - MIN_CHAT_WIDTH).max(0.);
        let mut left = left.min(width);
        let mut right = right.min(width);
        if left > 0. && right > 0. && room < MIN_SIDEBAR_WIDTH + MIN_DRAWER_WIDTH {
            left = 0.;
        }
        let overlay =
            (right > 0. && room < MIN_DRAWER_WIDTH) || (left > 0. && room < MIN_SIDEBAR_WIDTH);
        if !overlay {
            if right == 0. && width < 860. {
                // Reserve space for the composer without rewriting the user's saved rail width.
                // Fit the rail continuously so crossing the compact threshold does not snap.
                let compact_limit = 208. + ((width - 760.) / 100.).clamp(0., 1.) * 67.;
                left = left.min(compact_limit);
            }
            let left_reserve = if left > 0. { MIN_SIDEBAR_WIDTH } else { 0. };
            right = right.min((room - left_reserve).max(0.));
            left = left.min((room - right).max(0.));
        }
        Self {
            drawer_maximized: false,
            left,
            right,
            overlay,
            width,
        }
    }
    /// Expand from the *displayed* split: keep any visible left rail, including
    /// its responsive collapse, but release the entire chat-width reservation.
    pub fn maximize_drawer(self) -> Self {
        let width = self.width.max(0.);
        let left = self.left.clamp(0., width);
        Self {
            width,
            left,
            right: width - left,
            overlay: false,
            drawer_maximized: true,
        }
    }

    /// Computes the visible frame from the sampled dock widths, not their targets.
    pub fn with_sampled_widths(self, left: f32, right: f32) -> Self {
        self.clip_sample(left, right, self.drawer_maximized)
    }

    fn clip_sample(self, left: f32, right: f32, full_client_budget: bool) -> Self {
        let available = if full_client_budget {
            self.width.max(0.)
        } else {
            (self.width - MIN_CHAT_WIDTH).max(0.)
        };
        let combined = left + right;
        let scale = if !self.overlay && combined > available {
            available / combined
        } else {
            1.
        };
        Self {
            left: left * scale,
            right: right * scale,
            ..self
        }
    }

    pub fn center(self) -> f32 {
        if self.overlay {
            self.width / 2.
        } else {
            (self.width + self.left - self.right) / 2.
        }
    }
    pub fn column(self) -> f32 {
        if self.overlay {
            self.width
        } else {
            self.width - self.left - self.right
        }
    }
}

/// Converts the visible dock content rectangle from GPUI logical pixels to the
/// parent HWND's physical pixels, using the same rounded edges at fractional DPI.
pub(crate) fn browser_host_rect(
    viewport_width: f32,
    viewport_height: f32,
    panel_width: f32,
    insets: [f32; 3],
    scale: f32,
) -> Option<[i32; 4]> {
    let [top, side, bottom] = insets;
    if !(panel_width > side * 2.
        && panel_width <= viewport_width
        && top + bottom < viewport_height
        && scale > 0.)
    {
        return None;
    }
    let x = ((viewport_width - panel_width + side) * scale).round() as i32;
    let y = (top * scale).round() as i32;
    let width = ((viewport_width - side) * scale).round() as i32 - x;
    let height = ((viewport_height - bottom) * scale).round() as i32 - y;
    (width > 0 && height > 0).then_some([x, y, width, height])
}

/// The panel stays mounted until its allocation reaches zero. Reversing a
/// toggle starts at the current allocation, even before the last frame.
#[derive(Default)]
pub(crate) struct Dock {
    pub width: f32,
    target: f32,
    from: f32,
    start: Option<std::time::Instant>,
    fade_width: f32,
    opacity: f32,
    from_opacity: f32,
}
impl Dock {
    pub fn sample(&mut self, target: f32, now: std::time::Instant, snap: bool) -> f32 {
        if snap {
            self.width = target;
            self.target = target;
            self.fade_width = 0.;
            self.opacity = if target > 0. { 1. } else { 0. };
            self.from_opacity = self.opacity;
            self.start = None;
            return target;
        }
        // Sample the outgoing transition at this exact timestamp, even when
        // render skipped a frame just before a quick second click.
        if let Some(start) = self.start {
            let t = now.saturating_duration_since(start).as_secs_f32() * 1000. / NORMAL_MS as f32;
            if t >= 1. {
                self.width = self.target;
                self.opacity = if self.target > 0. { 1. } else { 0. };
                self.start = None;
            } else {
                // Quintic smootherstep stays symmetric at t = 0.5 (preserving paired dock
                // budget invariants) while delivering zero-jerk starts and landings at high Hz.
                let progress = t * t * t * (t * (t * 6. - 15.) + 10.);
                self.width = lerp(self.from, self.target, progress);
                self.opacity = lerp(
                    self.from_opacity,
                    if self.target > 0. { 1. } else { 0. },
                    progress,
                );
            }
        }
        if self.target != target {
            self.fade_width = if self.target == 0. || target == 0. {
                self.target.max(target)
            } else {
                0.
            };
            self.from = self.width;
            self.from_opacity = self.opacity;
            self.target = target;
            self.start = (self.width != target
                || self.opacity != if target > 0. { 1. } else { 0. })
            .then_some(now);
        }
        self.width
    }

    pub fn moving(&self) -> bool {
        self.start.is_some()
    }

    /// Stable width for the content under the moving clip, even on exit.
    pub fn content_width(&self) -> f32 {
        if self.target > 0. {
            self.target
        } else {
            self.fade_width
        }
    }

    /// A reveal clips a stable final layout. An already visible pane resizing
    /// between split and preview must instead lay out its native surfaces at
    /// this actual, sampled width (not at the final destination on frame one).
    pub fn render_width(&self) -> f32 {
        if self.moving() && self.fade_width == 0. {
            self.width
        } else {
            self.content_width()
        }
    }

    /// Continuous even when an opening pane is maximized or reversed mid-flight.
    pub fn fraction(&self) -> f32 {
        self.opacity.clamp(0., 1.)
    }
}

/// Coordinates pane geometry and caption progress on the same display callback.
/// Contains no timer: the owner requests a native frame only while any lane is moving.
#[derive(Default)]
pub(crate) struct PaneMotion {
    previous: Option<Layout>,
    focus: Dock,
    crossing_focus: bool,
    overlay_during_focus: bool,
    was_overlay: bool,
}
impl PaneMotion {
    pub fn focus_progress(&self) -> f32 {
        self.focus.width.clamp(0., 1.)
    }
    pub fn focus_transitioning(&self) -> bool {
        self.crossing_focus || self.focus.moving()
    }

    pub fn sample(
        &mut self,
        goal: Layout,
        left: &mut Dock,
        right: &mut Dock,
        now: std::time::Instant,
        snap: bool,
    ) -> Layout {
        // Live viewport resize and explicit user dragging follow physical geometry directly.
        let instant = snap || self.previous.is_none_or(|old| old.width != goal.width);
        let changed = self
            .previous
            .is_some_and(|old| old.drawer_maximized != goal.drawer_maximized);
        if changed && !instant {
            self.crossing_focus = true;
            self.overlay_during_focus |= self.was_overlay || goal.overlay;
        }
        let l = left.sample(goal.left, now, instant);
        let r = right.sample(goal.right, now, instant);
        self.focus
            .sample(if goal.drawer_maximized { 1. } else { 0. }, now, instant);
        if instant || !(left.moving() || right.moving() || self.focus.moving()) {
            self.crossing_focus = false;
            self.overlay_during_focus = false;
        }
        let mut frame = goal;
        if self.crossing_focus && self.overlay_during_focus {
            // Preserve overlay stacking as its edge moves over the chat. Switch
            // to the docked tree only when it completely covers the hidden pane.
            frame.overlay = true;
        } else if !instant && self.was_overlay && goal.left == 0. && goal.right == 0. {
            // Keep the outgoing scrim out of the split row through the final frame.
            frame.overlay = l > 0. || r > 0.;
        }
        let full_budget = goal.drawer_maximized || self.crossing_focus;
        frame.drawer_maximized = goal.drawer_maximized && !self.crossing_focus;
        self.previous = Some(goal);
        self.was_overlay = frame.overlay;
        if self.crossing_focus {
            frame.clip_sample(l, r, full_budget)
        } else {
            frame.with_sampled_widths(l, r)
        }
    }
}

/// Duration of smooth measured-height disclosure expand transitions.
pub const DISCLOSURE_OPEN_MS: u64 = 240;
/// Duration of smooth measured-height disclosure collapse transitions.
pub const DISCLOSURE_CLOSE_MS: u64 = 190;
/// Legacy default disclosure duration alias (matches open duration).
pub const DISCLOSURE_MS: u64 = DISCLOSURE_OPEN_MS;

/// Fraction of a cold or reversed mouse-wheel notch applied immediately so input
/// responds on the very next paint without a jarring 20%+ lunge.
pub const WHEEL_LEADING_FRACTION: f32 = 0.08;
/// Exponential decay time constant (seconds) for mouse-wheel momentum.
/// ~88ms bridges the typical 120–200ms gap between discrete wheel notches so
/// consecutive clicks blend into one unbroken, silky glide across 60–360Hz+.
pub const WHEEL_DECAY_TAU: f32 = 0.088;
/// Sub-pixel threshold below which wheel inertia snaps cleanly to rest.
pub const WHEEL_STOP_PX: f32 = 0.15;

/// Shared VSync-driven mouse-wheel momentum state for standard `ScrollHandle` panes
/// (sidebar, settings rail/body, drawer lists). Ignores precision trackpads (`Pixels`)
/// and honors `reduce_motion`.
#[derive(Default)]
pub struct SmoothWheelState {
    remaining: f32,
    scheduled: bool,
    last_frame: Option<std::time::Instant>,
}

impl SmoothWheelState {
    pub fn cancel(&mut self) {
        self.remaining = 0.0;
        self.last_frame = None;
    }

    pub fn start_packet(&mut self, delta: f32, limit: f32) -> f32 {
        if delta == 0.0 {
            return 0.0;
        }
        let leading = if self.remaining * delta <= 0.0 {
            self.remaining = 0.0;
            delta * WHEEL_LEADING_FRACTION
        } else {
            0.0
        };
        self.remaining = (self.remaining + (delta - leading)).clamp(-limit, limit);
        leading
    }

    pub fn take_step(&mut self, seconds: f32) -> f32 {
        if self.remaining.abs() <= WHEEL_STOP_PX {
            return std::mem::take(&mut self.remaining);
        }
        let amount = self.remaining * (1.0 - (-seconds.clamp(0.001, 0.06) / WHEEL_DECAY_TAU).exp());
        self.remaining -= amount;
        amount
    }
}

fn schedule_smooth_wheel_tick(
    state: std::rc::Rc<std::cell::RefCell<SmoothWheelState>>,
    handle: ScrollHandle,
    view: EntityId,
    window: &mut Window,
    cx: &App,
) {
    let mut s = state.borrow_mut();
    if s.scheduled || s.remaining == 0.0 {
        return;
    }
    s.scheduled = true;
    s.last_frame
        .get_or_insert_with(|| cx.background_executor().now());
    drop(s);
    window.on_next_frame(move |window, cx| {
        let mut s = state.borrow_mut();
        s.scheduled = false;
        if cx.reduce_motion() || s.remaining == 0.0 {
            s.cancel();
            return;
        }
        let now = cx.background_executor().now();
        let dt = s.last_frame.replace(now).map_or(0.01, |last| {
            now.saturating_duration_since(last).as_secs_f32()
        });
        let step = s.take_step(dt);
        if s.remaining == 0.0 {
            s.last_frame = None;
        }
        let max = handle.max_offset().y;
        let cur = handle.offset();
        let next_y = (cur.y + px(step)).clamp(-max, px(0.0));
        let hit_edge = (next_y == px(0.0) && step > 0.0) || (next_y == -max && step < 0.0);
        if hit_edge {
            s.cancel();
        }
        let keep_going = s.remaining != 0.0;
        drop(s);
        handle.set_offset(point(cur.x, next_y));
        cx.notify(view);
        if keep_going {
            schedule_smooth_wheel_tick(state, handle, view, window, cx);
        }
    });
}

/// Non-intrusive capture overlay driven by a caller-owned [`SmoothWheelState`].
/// Turns discrete Windows `WM_MOUSEWHEEL` line clicks into silky,
/// refresh-rate-independent momentum scrolling on any container bound to `handle`.
pub fn smooth_wheel_canvas(
    state: std::rc::Rc<std::cell::RefCell<SmoothWheelState>>,
    handle: &ScrollHandle,
    excluded_bounds: Option<ScrollHandle>,
) -> AnyElement {
    let handle = handle.clone();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let view = window.current_view();
            let cancel_state = state.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
                if phase == DispatchPhase::Capture && bounds.contains(&event.position) {
                    cancel_state.borrow_mut().cancel();
                }
            });
            let scroll_state = state.clone();
            let handle = handle.clone();
            let excluded = excluded_bounds.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture
                    || !bounds.contains(&event.position)
                    || cx.reduce_motion()
                    || event.source != ScrollSource::Pointer
                    || event.modifiers.control
                    || event.modifiers.alt
                    || !matches!(event.delta, ScrollDelta::Lines(d) if d.x == 0.0 && d.y != 0.0)
                {
                    return;
                }
                if let Some(inner) = excluded.as_ref()
                    && inner.bounds().contains(&event.position)
                    && inner.max_offset().y > px(0.0)
                {
                    return;
                }
                let max = handle.max_offset().y;
                if max <= px(0.0) {
                    scroll_state.borrow_mut().cancel();
                    return;
                }
                let dy = f32::from(event.delta.pixel_delta(window.line_height()).y);
                let cur = handle.offset();
                if (dy > 0.0 && cur.y >= px(-0.5)) || (dy < 0.0 && cur.y <= -max + px(0.5)) {
                    scroll_state.borrow_mut().cancel();
                    return;
                }
                let limit = f32::from(bounds.size.height).max(480.0) * 1.8;
                let leading = scroll_state.borrow_mut().start_packet(dy, limit);
                if leading != 0.0 {
                    let next_y = (cur.y + px(leading)).clamp(-max, px(0.0));
                    handle.set_offset(point(cur.x, next_y));
                }
                cx.stop_propagation();
                cx.notify(view);
                schedule_smooth_wheel_tick(scroll_state.clone(), handle.clone(), view, window, cx);
            });
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Keyed convenience wrapper around [`smooth_wheel_canvas`] for callers with `window` and `cx`.
pub fn smooth_wheel_overlay(
    id: impl Into<ElementId>,
    handle: &ScrollHandle,
    excluded_bounds: Option<ScrollHandle>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let state = window
        .use_keyed_state(id.into(), cx, |_, _| {
            std::rc::Rc::new(std::cell::RefCell::new(SmoothWheelState::default()))
        })
        .read(cx)
        .clone();
    smooth_wheel_canvas(state, handle, excluded_bounds)
}
/// Duration of the flying user-message entrance after clicking Send.
pub const MESSAGE_SEND_MS: u64 = 280;
/// Vertical launch distance (logical pixels) for a freshly sent user bubble.
pub const MESSAGE_SEND_OFFSET: f32 = 34.0;
/// Vertical launch distance (logical pixels) for a freshly sent mid-turn supplement.
pub const SUPPLEMENT_SEND_OFFSET: f32 = 24.0;
/// Duration of the send-button icon launch-and-reload pulse.
pub const SEND_BUTTON_PULSE_MS: u64 = 260;

/// Duration of the welcome-center to bottom-dock composer glide on first send.
pub const COMPOSER_DOCK_MS: u64 = 380;

/// Opacity curve for a freshly sent message bubble: legible immediately, fully opaque quickly.
pub fn send_bubble_opacity(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    lerp(0.30, 1.0, (p * 1.45).min(1.0))
}

/// Fading accent halo intensity for a freshly sent message bubble as it lands.
pub fn send_bubble_glow(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    let inv = 1.0 - p;
    0.55 * inv * inv
}

/// Vertical offset for the send-button icon during a launch pulse.
/// Shoots upward out of the button in the first half, then glides back in from below.
pub fn send_icon_launch_offset(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    if p < 0.45 {
        let t = p / 0.45;
        lerp(0.0, -11.0, t * t)
    } else {
        let t = (p - 0.45) / 0.55;
        let inv = 1.0 - t;
        lerp(9.0, 0.0, 1.0 - inv * inv * inv)
    }
}

/// Opacity for the send-button icon during a launch pulse.
pub fn send_icon_launch_opacity(progress: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    if p < 0.45 {
        let t = p / 0.45;
        lerp(1.0, 0.0, t * t)
    } else {
        let t = (p - 0.45) / 0.55;
        let inv = 1.0 - t;
        lerp(0.0, 1.0, 1.0 - inv * inv)
    }
}

/// Computes the bottom spacer height that vertically centers the composer box itself inside
/// the main conversation area (`viewport_height - TOP_BAR_HEIGHT`), letting the welcome hero
/// ride directly above it while guaranteeing enough top headroom on compact windows.
pub fn welcome_composer_bottom_spacer(viewport_height: f32) -> f32 {
    const COMPOSER_ESTIMATED_HEIGHT: f32 = 132.0;
    const MIN_HERO_HEADROOM: f32 = 220.0;
    let column_height = (viewport_height - crate::theme::TOP_BAR_HEIGHT).max(0.0);
    let exact_center = ((column_height - COMPOSER_ESTIMATED_HEIGHT) * 0.5).max(0.0);
    let max_without_clip = (column_height - COMPOSER_ESTIMATED_HEIGHT - MIN_HERO_HEADROOM).max(0.0);
    exact_center.min(max_without_clip)
}

/// Smooth, VSync-locked vertical glide controller for the composer when transitioning
/// between a centered new-session welcome layout and the bottom-docked conversation layout.
#[derive(Default)]
pub(crate) struct ComposerDockMotion {
    initialized: bool,
    session_epoch: u64,
    centered: bool,
    spacer: f32,
    from: f32,
    target: f32,
    start: Option<std::time::Instant>,
}

impl ComposerDockMotion {
    /// Samples the current bottom spacer height in logical pixels.
    ///
    /// - Snaps immediately on initial paint, `reduced_motion`, switching between two empty
    ///   welcome sessions (`centered && self.centered`), or window resize while staying in the
    ///   same mode.
    /// - Smoothly glides over [`COMPOSER_DOCK_MS`] using a quartic ease-out curve when
    ///   transitioning between the centered welcome layout and the bottom-docked conversation
    ///   layout (both first send and clicking New Task from an active conversation).
    pub fn sample(
        &mut self,
        session_epoch: u64,
        centered: bool,
        target: f32,
        now: std::time::Instant,
        snap: bool,
    ) -> f32 {
        let target = if centered { target.max(0.0) } else { 0.0 };
        let switching_between_welcomes =
            self.session_epoch != session_epoch && centered && self.centered;
        if !self.initialized || snap || switching_between_welcomes {
            self.initialized = true;
            self.session_epoch = session_epoch;
            self.centered = centered;
            self.spacer = target;
            self.from = target;
            self.target = target;
            self.start = None;
            return target;
        }
        self.session_epoch = session_epoch;

        if let Some(start) = self.start {
            let t = now.saturating_duration_since(start).as_secs_f32() * 1000.0
                / COMPOSER_DOCK_MS as f32;
            if t >= 1.0 {
                self.spacer = self.target;
                self.start = None;
            } else {
                // Quartic ease-out: snappy launch on Send, silky zero-jerk landing at bottom.
                let inv = 1.0 - t.clamp(0.0, 1.0);
                let progress = 1.0 - inv * inv * inv * inv;
                self.spacer = lerp(self.from, self.target, progress);
            }
        }

        if self.centered != centered {
            self.centered = centered;
            self.from = self.spacer;
            self.target = target;
            self.start = ((self.spacer - target).abs() > 0.5).then_some(now);
            if self.start.is_none() {
                self.spacer = target;
            }
        } else if (self.target - target).abs() > 0.5 {
            // Window height changed while staying in the same centered/docked state.
            self.target = target;
            if self.start.is_none() {
                self.spacer = target;
                self.from = target;
            }
        }

        self.spacer
    }

    /// Returns `true` while the composer glide animation is in flight.
    pub fn moving(&self) -> bool {
        self.start.is_some()
    }
}

/// Stable identity for an approval. Never route a click from an old rendering
/// to a newer request, even when the same tool is called back-to-back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ApprovalScope {
    pub session: quench_core::SessionId,
    pub turn: quench_core::TurnId,
    pub call: String,
}

impl ApprovalScope {
    pub fn matches(
        &self,
        session: Option<&quench_core::SessionId>,
        request: Option<&quench_core::ApprovalRequest>,
    ) -> bool {
        session == Some(&self.session)
            && request.is_some_and(|r| r.turn_id == self.turn && r.call_id == self.call)
    }
}

#[derive(Clone)]
pub(crate) struct ApprovalFrame {
    pub scope: ApprovalScope,
    pub request: std::sync::Arc<quench_core::ApprovalRequest>,
    pub natural_height: std::rc::Rc<std::cell::Cell<f32>>,
    pub display: std::rc::Rc<ApprovalDisplay>,
    pub visible: f32,
    pub interactive: bool,
    pub moving: bool,
}

/// Preprocessed inspection content for this exact approval request. The live
/// widget and its visual exit share it; a different request never does.
#[derive(Default)]
pub(crate) struct ApprovalDisplay {
    pub json: std::cell::OnceCell<SharedString>,
    pub diff: std::cell::OnceCell<(Vec<crate::state::DiffLine>, (usize, usize))>,
}

/// The visual copy may fade out, but approval authority never lives here.
/// Keep it only for this session and drop it on task changes or reduced motion.
#[derive(Default)]
pub(crate) struct ApprovalMotion {
    snapshot: Option<ApprovalFrame>,
    allocation: Dock,
    measurement_frames: u8,
}

impl ApprovalMotion {
    pub fn update(
        &mut self,
        session: Option<&quench_core::SessionId>,
        request: Option<&quench_core::ApprovalRequest>,
        now: std::time::Instant,
        snap: bool,
    ) -> Option<ApprovalFrame> {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|old| session != Some(&old.scope.session))
        {
            *self = Self::default();
        }
        if let (Some(session), Some(request)) = (session, request)
            && !self
                .snapshot
                .as_ref()
                .is_some_and(|old| old.scope.matches(Some(session), Some(request)))
        {
            // A second request can replace an exiting one in the same session.
            // Seed its allocation from the last measurement, not a zero-height flash.
            let last_height = self
                .snapshot
                .as_ref()
                .map_or(0., |f| f.natural_height.get());
            self.measurement_frames = 0;
            self.snapshot = Some(ApprovalFrame {
                scope: ApprovalScope {
                    session: session.clone(),
                    turn: request.turn_id,
                    call: request.call_id.clone(),
                },
                request: std::sync::Arc::new(request.clone()),
                natural_height: std::rc::Rc::new(std::cell::Cell::new(last_height)),
                display: Default::default(),
                visible: 0.,
                interactive: true,
                moving: false,
            });
        }
        let frame = self.snapshot.as_mut()?;
        frame.interactive = frame.scope.matches(session, request);
        let unmeasured = frame.interactive && frame.natural_height.get() <= 0.;
        // Start the clock only after the cold card has an intrinsic height.
        // Bound the wait: a renderer unable to measure falls back to a visible card.
        if unmeasured && !snap && self.measurement_frames < 2 {
            self.measurement_frames += 1;
            // On the first pass the card is laid out below a zero-height clip.
            frame.visible = 0.;
            frame.moving = true;
            return self.snapshot.clone();
        }
        frame.visible = self.allocation.sample(
            if frame.interactive { 1. } else { 0. },
            now,
            snap || unmeasured,
        );
        frame.moving = self.allocation.moving();
        if !frame.interactive && frame.visible <= 0. {
            self.snapshot = None;
            return None;
        }
        self.snapshot.clone()
    }
}

/// Reusable measured-height disclosure transition driven directly by GPUI's uncapped VSync clock.
///
/// - Already-open disclosures mount immediately at `1.0` without startup flicker.
/// - First-time `closed -> open` transitions measure the real intrinsic height on a single hidden
///   pass (bounded to 2 frames for 0px content), then glide smoothly `0 -> height` at full monitor
///   refresh rate (60–360Hz+).
/// - Collapsing smoothly glides `height -> 0` and unmounts interactive content immediately.
pub(crate) struct DisclosureMotion {
    natural_height: std::rc::Rc<std::cell::Cell<f32>>,
    pub fraction: f32,
    pub moving: bool,
    pub needs_measure_frame: bool,
    pub just_finished: bool,
}

#[derive(Default)]
struct DisclosureCell {
    natural_height: std::rc::Rc<std::cell::Cell<f32>>,
    prev_open: std::cell::Cell<Option<bool>>,
    measure_frames: std::cell::Cell<u8>,
    was_moving: std::cell::Cell<bool>,
}

impl DisclosureMotion {
    pub fn sample(
        id: ElementId,
        open: bool,
        duration_ms: u64,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        Self::sample_with_initial_open(id, open, false, duration_ms, window, cx)
    }

    /// Same as [`Self::sample`], optionally unfurling from `0 -> natural_height` on the very
    /// first mount when `open == true` (e.g. a freshly arrived live thinking row in
    /// `follow_live_items` mode).
    pub fn sample_with_initial_open(
        id: ElementId,
        open: bool,
        animate_initial_open: bool,
        duration_ms: u64,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let cell = window
            .use_keyed_state((id.clone(), "disclosure-cell"), cx, |_, _| {
                std::rc::Rc::new(DisclosureCell::default())
            })
            .read(cx)
            .clone();

        let reduce = cx.reduce_motion();
        let prev = cell.prev_open.get();
        let height_known = cell.natural_height.get() > 0.5;
        let starts_closed = prev == Some(false) || (animate_initial_open && prev.is_none());
        let cold_opening =
            !reduce && open && starts_closed && !height_known && cell.measure_frames.get() < 2;

        let target = if cold_opening {
            if prev.is_none() {
                cell.prev_open.set(Some(false));
            }
            cell.measure_frames
                .set(cell.measure_frames.get().saturating_add(1));
            window.request_animation_frame();
            0.0_f32
        } else {
            cell.prev_open.set(Some(open));
            if !open {
                cell.measure_frames.set(0);
            }
            if open { 1.0_f32 } else { 0.0_f32 }
        };

        let (duration, easing_fn): (u64, fn(f32) -> f32) = if open {
            // Crisp cubic ease-out: snappy launch without spending the final 30% of
            // the window spinning sub-pixel frames.
            (duration_ms.max(DISCLOSURE_OPEN_MS), |t: f32| {
                let t = t.clamp(0.0, 1.0);
                let inv = 1.0 - t;
                1.0 - inv * inv * inv
            })
        } else {
            // Cubic ease-out on collapse moves noticeably from frame 1 instead of
            // freezing for several frames at the top of a quintic S-curve.
            (DISCLOSURE_CLOSE_MS, |t: f32| {
                let t = t.clamp(0.0, 1.0);
                let inv = 1.0 - t;
                1.0 - inv * inv * inv
            })
        };
        let sampled = gpui_kit::base::motion::transition_with_status(
            (id, "disclosure-progress"),
            target,
            gpui_kit::base::motion::Transition::new(Duration::from_millis(duration))
                .ease(easing_fn),
            window,
            cx,
        );
        let moving = matches!(
            sampled.status,
            gpui_kit::base::motion::MotionStatus::Delayed
                | gpui_kit::base::motion::MotionStatus::Running
        );
        let was_moving = cell.was_moving.replace(moving || cold_opening);
        let just_finished = was_moving && !moving && !cold_opening;

        Self {
            natural_height: cell.natural_height.clone(),
            fraction: sampled.value.clamp(0.0, 1.0),
            moving,
            needs_measure_frame: cold_opening,
            just_finished,
        }
    }

    /// Returns `true` when the row's height is changing (or just settled) and any virtualized
    /// list hosting it should re-measure on the next VSync frame.
    #[allow(dead_code)]
    pub fn needs_remeasure(&self) -> bool {
        self.moving || self.needs_measure_frame || self.just_finished
    }

    /// Returns `true` when a virtualized list needs an explicit `remeasure_items` pass
    /// (cold measurement or final settle). Mid-flight frames already re-layout every visible
    /// item via `window.request_animation_frame()`, so skipping redundant `remeasure_items`
    /// calls avoids double callbacks and per-frame `SumTree` rebuilds.
    pub fn needs_boundary_remeasure(&self) -> bool {
        self.needs_measure_frame || self.just_finished
    }

    /// Wraps `content` (when open) or emits a non-interactive collapsing guide/spacer (when closed
    /// and still animating out).
    pub fn body(
        self,
        content: Option<AnyElement>,
        leading: f32,
        guide_color: Option<Hsla>,
        guide_ml: f32,
    ) -> Option<AnyElement> {
        self.body_with_rows(content, leading, guide_color, guide_ml, 0)
    }

    /// Same as [`Self::body`], optionally rendering lightweight non-interactive horizontal
    /// preview bands (no hitboxes, no text layout, no `debug_selector`s) while collapsing so
    /// turn/thinking/tool collapses read as smooth physical motion at full refresh rate.
    pub fn body_with_rows(
        self,
        content: Option<AnyElement>,
        leading: f32,
        guide_color: Option<Hsla>,
        guide_ml: f32,
        preview_rows: usize,
    ) -> Option<AnyElement> {
        let measured = self.natural_height.get();
        let height = px(measured * self.fraction);
        if let Some(content) = content {
            let natural_height = self.natural_height;
            let clip = self.moving || self.needs_measure_frame;
            let clip_h = if self.needs_measure_frame {
                px(0.0)
            } else {
                height
            };
            let alpha = if self.needs_measure_frame {
                0.0
            } else {
                disclosure_opacity(self.fraction)
            };
            let unfurl_y = if clip && !self.needs_measure_frame {
                slide_down(self.fraction, 8.0)
            } else {
                0.0
            };
            return Some(
                div()
                    .flex_none()
                    .w_full()
                    .min_h(px(0.0))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .when(clip, |el| el.max_h(clip_h).opacity(alpha))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .flex_none()
                            .when(unfurl_y.abs() > 0.05, |el| el.top(px(unfurl_y)))
                            .when(leading > 0.0, |el| el.pt(px(leading)))
                            .child(content)
                            .child(
                                gpui_kit::canvas(
                                    move |bounds, _, _| {
                                        let h = f32::from(bounds.size.height);
                                        if h > 0.0 {
                                            natural_height.set(h);
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .left_0(),
                            ),
                    )
                    .into_any_element(),
            );
        }
        (self.moving && f32::from(height) > 0.5).then(|| {
            let fade = disclosure_opacity(self.fraction);
            let h_px = f32::from(height);
            let mut shell = div()
                .flex_none()
                .h(height)
                .w_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .rounded(px(5.0))
                .when(leading > 0.0, |el| el.pt(px(leading.min(h_px))));
            if let Some(color) = guide_color {
                shell = shell
                    .ml(px(guide_ml))
                    .pl(px(10.0))
                    .border_l_1()
                    .border_color(color.opacity(0.85 * fade))
                    .bg(color.opacity(0.11 * fade));
            }
            let auto_rows = ((measured - leading).max(0.0) / 26.0).ceil() as usize;
            let bar_count = preview_rows.max(auto_rows).clamp(1, 24);
            let mut bars = div()
                .flex_none()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .py(px(6.0))
                .pr(px(12.0));
            for i in 0..bar_count {
                let width_pct = match (bar_count, i % 4) {
                    (1, _) => 0.72,
                    (_, 0) => 0.86,
                    (_, 1) => 0.64,
                    (_, 2) => 0.78,
                    _ => 0.56,
                };
                if let Some(color) = guide_color {
                    bars = bars.child(
                        div()
                            .flex_none()
                            .h(px(12.0))
                            .w(relative(width_pct))
                            .rounded(px(4.0))
                            .bg(color.opacity(0.28 * fade)),
                    );
                }
            }
            shell.child(bars).into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FAST_MS, NORMAL_MS, SLOW_MS, SURFACE_ENTER_SCALE, ease_in, ease_out, fade, lerp, scoped_id,
        settle_opacity,
    };

    #[test]
    fn approval_exit_is_inert_and_session_changes_drop_it() {
        use quench_core::{ApprovalKind, ApprovalRequest, SessionId};
        use std::time::{Duration, Instant};

        let session = SessionId("one".into());
        let another = SessionId("two".into());
        let request = ApprovalRequest {
            turn_id: 1,
            call_id: "read-inventory".into(),
            kind: ApprovalKind::ToolExecution {
                tool_name: "mcp_inventory".into(),
                summary: "Read test item".into(),
                arguments: serde_json::json!({}),
            },
        };
        let t = Instant::now();
        let mut motion = super::ApprovalMotion::default();
        let enter = motion
            .update(Some(&session), Some(&request), t, false)
            .unwrap();
        assert_eq!(enter.visible, 0.);
        assert!(enter.interactive && enter.moving);
        // A slow first layout must not consume the transition before it has pixels.
        let waiting = t + Duration::from_millis(40);
        assert_eq!(
            motion
                .update(Some(&session), Some(&request), waiting, false)
                .unwrap()
                .visible,
            0.
        );
        enter.natural_height.set(240.);
        let started = motion
            .update(Some(&session), Some(&request), waiting, false)
            .unwrap();
        assert_eq!(started.visible, 0.);
        let end = waiting + Duration::from_millis(NORMAL_MS);
        let open = motion
            .update(Some(&session), Some(&request), end, false)
            .unwrap();
        assert_eq!(open.visible, 1.);
        assert!(!open.moving);
        let exit = motion.update(Some(&session), None, end, false).unwrap();
        assert_eq!(exit.visible, 1.);
        assert!(!exit.interactive && exit.moving);
        let half = end + Duration::from_millis(NORMAL_MS / 2);
        let fading = motion.update(Some(&session), None, half, false).unwrap();
        assert!((0. ..1.).contains(&fading.visible));
        assert!(!fading.scope.matches(Some(&session), None));
        assert!(motion.update(Some(&another), None, half, false).is_none());

        let calm = motion
            .update(Some(&session), Some(&request), t, true)
            .unwrap();
        assert_eq!(calm.visible, 1.);
        assert!(!calm.moving);
        assert!(motion.update(Some(&session), None, t, true).is_none());
    }

    #[test]
    fn docks_preserve_the_chat_column_and_reverse_without_a_jump() {
        use std::time::{Duration, Instant};
        for width in [640., 750., 850., 985., 1080., 1320.] {
            let layout = super::Layout::fit(width, 274., 360.);
            assert!(layout.column() >= 444.);
            assert_eq!(layout.overlay, width < 744.);
            assert_eq!(layout.left == 0., width < 984.);
        }
        let now = Instant::now();
        let mut dock = super::Dock::default();
        assert_eq!(dock.sample(274., now, false), 0.);
        let half = now + Duration::from_millis(NORMAL_MS / 2);
        let partial = dock.sample(274., half, false);
        assert!(partial > 0. && partial < 274.);
        assert_eq!(dock.sample(0., half, false), partial);
        let end = half + Duration::from_millis(NORMAL_MS);
        assert_eq!(dock.sample(0., end, false), 0.);
        assert!(!dock.moving());
        assert_eq!(dock.sample(274., end, true), 274.);
        assert!(!dock.moving());
    }

    #[test]
    fn a_compact_window_gives_more_room_to_the_composer() {
        let compact = super::Layout::fit(800., 275., 0.);
        let normal = super::Layout::fit(1160., 275., 0.);
        assert!(!compact.overlay && compact.left < normal.left);
        assert!(compact.column() > 540.);
        assert_eq!(normal.left, 275.);
        assert_eq!(super::Layout::fit(800., 0., 0.).left, 0.);
    }

    #[test]
    fn swapping_docks_keeps_the_actual_chat_column_and_reaches_the_target() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let before = super::Layout::fit(876., 274., 0.);
        let after = super::Layout::fit(876., 274., 360.);
        let mut left = super::Dock::default();
        let mut right = super::Dock::default();
        left.sample(before.left, now, true);
        right.sample(before.right, now, true);
        for elapsed in [0, 16, 48, 112, 160, NORMAL_MS] {
            let at = now + Duration::from_millis(elapsed);
            let l = left.sample(after.left, at, false);
            let r = right.sample(after.right, at, false);
            assert!(l + r <= 876. - 444.);
            let frame = after.with_sampled_widths(l, r);
            assert!(frame.column() >= 444.);
            assert_eq!(frame.center(), (876. + l - r) * 0.5);
        }
        assert_eq!(left.width, 0.);
        assert_eq!(right.width, 360.);
        assert!(!left.moving() && !right.moving());
    }

    #[test]
    fn dock_retargets_at_current_time_and_reduced_motion_stops_in_place() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let mut dock = super::Dock::default();
        dock.sample(360., now, false);
        let half = now + Duration::from_millis(NORMAL_MS / 2);
        // No sample of the still-opening target at the halfway timestamp.
        assert_eq!(dock.sample(0., half, false), 180.);
        assert_eq!(dock.fraction(), 0.5);
        assert_eq!(dock.content_width(), 360.);
        let later = half + Duration::from_millis(NORMAL_MS / 4);
        assert!(dock.sample(0., later, false) < 180.);
        assert!(dock.fraction() < 0.5);
        assert_eq!(dock.sample(360., later, true), 360.);
        assert_eq!(dock.fraction(), 1.);
        assert!(!dock.moving());
        assert_eq!(dock.sample(0., later, true), 0.);
        assert_eq!(dock.fraction(), 0.);
        assert!(!dock.moving());
    }

    #[test]
    fn preview_follows_every_display_sample_and_restores_without_min_chat_snap() {
        use super::{Dock, Layout, PaneMotion};
        use std::time::{Duration, Instant};
        let now = Instant::now();
        for hz in [60u32, 100, 144, 240] {
            let mut pane = PaneMotion::default();
            let (mut left, mut right) = (Dock::default(), Dock::default());
            let split = Layout::fit(1280., 240., 420.);
            let full = split.maximize_drawer();
            pane.sample(split, &mut left, &mut right, now, true);
            pane.sample(full, &mut left, &mut right, now, false);
            let mut prev = split.right;
            let mut count = 0;
            let frame = Duration::from_secs_f64(1. / f64::from(hz));
            for n in 1.. {
                let dt = frame * n;
                if dt >= Duration::from_millis(super::NORMAL_MS) {
                    break;
                }
                let f = pane.sample(full, &mut left, &mut right, now + dt, false);
                assert!(f.right >= prev && f.right <= full.right);
                assert!(!f.drawer_maximized && pane.focus_transitioning());
                assert!((f.right - right.render_width()).abs() < 0.01);
                assert!((f.width - f.right - f.left - f.column()).abs() < 0.01);
                assert!(pane.focus_progress() > 0. && pane.focus_progress() <= 1.);
                if f.right > prev {
                    count += 1;
                }
                prev = f.right;
            }
            assert!(
                count >= hz * super::NORMAL_MS as u32 / 1000 - 2,
                "{hz}Hz: repeated or skipped display samples: {count}"
            );
            let end = now + Duration::from_millis(super::NORMAL_MS);
            let last = pane.sample(full, &mut left, &mut right, end, false);
            assert!(last.drawer_maximized && !pane.focus_transitioning() && !right.moving());
            assert_eq!((last.column(), pane.focus_progress()), (0., 1.));
            let first = pane.sample(split, &mut left, &mut right, end, false);
            assert_eq!(
                first.right, full.right,
                "restore must start at the last drawn width, not width - minimum chat"
            );
            let next = pane.sample(split, &mut left, &mut right, end + frame, false);
            assert!(
                next.right > split.right
                    && next.right <= full.right
                    && next.column() < super::MIN_CHAT_WIDTH
            );
            let settled = pane.sample(
                split,
                &mut left,
                &mut right,
                end + Duration::from_millis(super::NORMAL_MS),
                false,
            );
            assert_eq!(settled.right, split.right);
            assert!(!left.moving() && !right.moving() && !pane.focus_transitioning());
        }
    }

    #[test]
    fn preview_retarget_samples_outgoing_geometry_and_alpha_before_reversing() {
        use super::{Dock, Layout, PaneMotion};
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let half = now + Duration::from_millis(super::NORMAL_MS / 2);
        let mut pane = PaneMotion::default();
        let (mut l, mut r) = (Dock::default(), Dock::default());
        let closed = Layout::fit(1280., 240., 0.);
        let split = Layout::fit(1280., 240., 420.);
        let full = split.maximize_drawer();
        pane.sample(closed, &mut l, &mut r, now, true);
        pane.sample(split, &mut l, &mut r, now, false);
        let opening = pane.sample(full, &mut l, &mut r, half, false);
        assert_eq!(
            (opening.right, r.fraction()),
            (210., 0.5),
            "maximize mid-reveal cannot flash opaque"
        );
        let mid = half + Duration::from_millis(super::NORMAL_MS / 2);
        let a = pane.sample(full, &mut l, &mut r, mid, false);
        let alpha = r.fraction();
        let b = pane.sample(split, &mut l, &mut r, mid, false);
        assert_eq!((a.left, a.right), (b.left, b.right));
        assert_eq!(r.fraction(), alpha);
        assert_eq!(pane.focus_progress(), 0.5);
        // Motion settings and live viewport resize can settle the UI mid-flight.
        let reduced = pane.sample(split, &mut l, &mut r, mid, true);
        assert_eq!(reduced.right, split.right);
        assert_eq!(pane.focus_progress(), 0.);
        assert!(!l.moving() && !r.moving() && !pane.focus_transitioning());
        pane.sample(full, &mut l, &mut r, mid, false);
        let narrow = Layout::fit(500., 240., 300.);
        let snap = pane.sample(narrow, &mut l, &mut r, mid, false);
        assert!(snap.overlay && !pane.focus_transitioning());
        assert_eq!(snap.right, narrow.right);
        let nfull = narrow.maximize_drawer();
        let s = pane.sample(nfull, &mut l, &mut r, mid, false);
        assert!(s.overlay && !s.drawer_maximized);
        let end = mid + Duration::from_millis(super::NORMAL_MS);
        let s = pane.sample(nfull, &mut l, &mut r, end, false);
        assert!(s.drawer_maximized && !s.overlay);
        let s = pane.sample(narrow, &mut l, &mut r, end, false);
        assert!(s.overlay && !s.drawer_maximized);
        assert_eq!(s.right, nfull.right);
    }

    #[test]
    fn browser_host_fits_the_panel_on_fractional_dpi() {
        assert_eq!(
            super::browser_host_rect(1000., 760., 360., [147., 15., 54.], 1.25),
            Some([819, 184, 412, 699])
        );
        assert_eq!(
            super::browser_host_rect(640., 760., 0., [147., 15., 54.], 1.),
            None
        );
        assert_eq!(
            super::browser_host_rect(640., 200., 360., [147., 15., 54.], 1.),
            None
        );
    }

    #[test]
    fn motion_helpers_follow_the_reference_curves() {
        // Both curves span and clamp the unit interval. Sample 0.75: ease-in is
        // 0.421875 and ease-out is 0.984375, so neither saturates.
        let out = ease_out()(0.75);
        let inn = ease_in()(0.75);
        assert_eq!(ease_out()(0.0), 0.0);
        assert_eq!(ease_out()(1.0), 1.0);
        assert_eq!(ease_out()(-3.0), 0.0);
        assert_eq!(ease_out()(4.0), 1.0);
        assert_eq!(ease_in()(0.0), 0.0);
        assert_eq!(ease_in()(1.0), 1.0);
        assert!(out > inn);
        assert!(inn > 0.0 && out < 1.0);
        // Fades and lerps hit both endpoints on the common input, so only the
        // distance-independent helpers are probed at mid-progress.
        assert_eq!(fade(0.0), 0.0);
        assert_eq!(fade(1.0), 1.0);
        assert_eq!(lerp(10.0, 20.0, 0.0), 10.0);
        assert_eq!(lerp(10.0, 20.0, 1.0), 20.0);
        assert_eq!(lerp(10.0, 20.0, -1.0), 10.0);
        assert_eq!(lerp(10.0, 20.0, 2.0), 20.0);
        // Durations ramp from interaction feedback to surface entrances; the entrance
        // starts just shy of full size so the surface reads as settling, not popping.
        // Checked at compile time so the scale cannot silently drift.
        const {
            assert!(FAST_MS < NORMAL_MS && NORMAL_MS < SLOW_MS);
            assert!(SURFACE_ENTER_SCALE > 0.9 && SURFACE_ENTER_SCALE < 1.0);
        }
    }

    #[test]
    fn stationary_entrance_remains_visible_and_finishes_opaque() {
        assert_eq!(settle_opacity(-1.0), 0.62);
        assert!(settle_opacity(0.5) > settle_opacity(0.0));
        assert_eq!(settle_opacity(1.0), 1.0);
        assert_eq!(settle_opacity(2.0), 1.0);
    }

    #[test]
    fn scoped_ids_separate_one_shot_playbacks() {
        // A toggle that bumps the epoch must produce a distinct animation id, so GPUI
        // records a fresh start time and replays the transition exactly once.
        assert_ne!(scoped_id("sidebar-in", 1), scoped_id("sidebar-in", 2));
        // Re-rendering without a toggle keeps the id stable, so the fade does not
        // restart on every repaint.
        assert_eq!(scoped_id("sidebar-in", 3), scoped_id("sidebar-in", 3));
        // Distinct surfaces stay distinct at the same epoch.
        assert_ne!(scoped_id("sidebar-in", 0), scoped_id("settings-in", 0));
    }

    #[test]
    fn composer_dock_motion_glides_on_send_and_snaps_on_session_switch() {
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let target = super::welcome_composer_bottom_spacer(780.0);
        let expected = (780.0 - crate::theme::TOP_BAR_HEIGHT - 132.0) * 0.5;
        assert!(
            (target - expected).abs() < 0.5,
            "unexpected target: {target}"
        );
        assert!(super::welcome_composer_bottom_spacer(1000.0) > target);

        let mut motion = super::ComposerDockMotion::default();
        // Initial paint snaps straight to centered position.
        assert_eq!(motion.sample(1, true, target, now, false), target);
        assert!(!motion.moving());

        // Sending the first message in session 1 starts a silky glide to 0.
        let at_send = now + Duration::from_millis(16);
        assert_eq!(motion.sample(1, false, 0.0, at_send, false), target);
        assert!(motion.moving());

        let mid = at_send + Duration::from_millis(super::COMPOSER_DOCK_MS / 2);
        let mid_spacer = motion.sample(1, false, 0.0, mid, false);
        // Quartic ease-out covers > 85% of the distance by the halfway point.
        assert!(mid_spacer > 0.0 && mid_spacer < target * 0.25);
        assert!(motion.moving());

        let end = at_send + Duration::from_millis(super::COMPOSER_DOCK_MS + 10);
        assert_eq!(motion.sample(1, false, 0.0, end, false), 0.0);
        assert!(!motion.moving());

        // Clicking New Task from a conversation smoothly glides the composer back to center.
        assert_eq!(motion.sample(2, true, target, end, false), 0.0);
        assert!(motion.moving());
        let mid_back = end + Duration::from_millis(super::COMPOSER_DOCK_MS / 2);
        let mid_back_spacer = motion.sample(2, true, target, mid_back, false);
        assert!(mid_back_spacer > target * 0.75 && mid_back_spacer < target);
        let end_back = end + Duration::from_millis(super::COMPOSER_DOCK_MS + 10);
        assert_eq!(motion.sample(2, true, target, end_back, false), target);
        assert!(!motion.moving());

        // Switching between two different empty welcome sessions snaps cleanly without bouncing.
        assert_eq!(motion.sample(3, true, target, end_back, false), target);
        assert!(!motion.moving());
    }

    #[test]
    fn message_send_curves_launch_and_settle_cleanly() {
        assert!((super::send_bubble_opacity(0.0) - 0.30).abs() < 1e-4);
        assert!(super::send_bubble_opacity(0.5) > 0.8);
        assert_eq!(super::send_bubble_opacity(1.0), 1.0);

        assert!((super::send_bubble_glow(0.0) - 0.55).abs() < 1e-4);
        assert!(super::send_bubble_glow(0.5) < super::send_bubble_glow(0.0));
        assert_eq!(super::send_bubble_glow(1.0), 0.0);

        assert_eq!(super::send_icon_launch_offset(0.0), 0.0);
        assert!(super::send_icon_launch_offset(0.35) < -5.0);
        assert!(super::send_icon_launch_offset(0.5) > 0.0);
        assert_eq!(super::send_icon_launch_offset(1.0), 0.0);

        assert_eq!(super::send_icon_launch_opacity(0.0), 1.0);
        assert!(super::send_icon_launch_opacity(0.45) < 0.01);
        assert_eq!(super::send_icon_launch_opacity(1.0), 1.0);
    }

    #[test]
    fn disclosure_curves_are_symmetric_and_smooth_at_both_ends() {
        let s = super::smootherstep();
        assert_eq!(s(0.0), 0.0);
        assert_eq!(s(0.5), 0.5);
        assert_eq!(s(1.0), 1.0);
        assert!(s(0.1) < 0.02, "close starts gently with zero jerk");
        assert!(s(0.9) > 0.98, "close lands gently with zero jerk");

        assert_eq!(super::disclosure_opacity(0.0), 0.0);
        assert_eq!(super::disclosure_opacity(0.5), 0.5);
        assert_eq!(super::disclosure_opacity(1.0), 1.0);
        assert!(super::disclosure_opacity(0.2) < 0.2);
        assert!(super::disclosure_opacity(0.8) > 0.8);
    }
}
