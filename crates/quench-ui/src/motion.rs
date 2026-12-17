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

use gpui_kit::*;

/// Duration of hover / press / control feedback transitions.
pub const FAST_MS: u64 = 150;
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

/// Opacity multiplier for a fade-in that has progressed `progress` of the way.
pub fn fade(progress: f32) -> f32 {
    progress.clamp(0.0, 1.0)
}

/// Vertical offset in pixels for a surface that slides up while entering.
pub fn slide_up(progress: f32, distance: f32) -> f32 {
    (1.0 - progress.clamp(0.0, 1.0)) * distance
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
pub(crate) fn pulse() -> Animation {
    Animation::new(Duration::from_millis(1100))
        .repeat_synced()
        .with_easing(|p| 0.72 + 0.28 * (p * std::f32::consts::TAU).cos())
}

const MIN_CHAT_WIDTH: f32 = 444.;
const MIN_SIDEBAR_WIDTH: f32 = 240.;
const MIN_DRAWER_WIDTH: f32 = 300.;

/// Allocated widths with a minimum usable chat column. Overlays do not consume
/// space and are used only where even a single dock cannot fit.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Layout {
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
            let left_reserve = if left > 0. { MIN_SIDEBAR_WIDTH } else { 0. };
            right = right.min((room - left_reserve).max(0.));
            left = left.min((room - right).max(0.));
        }
        Self {
            left,
            right,
            overlay,
            width,
        }
    }
    /// Computes the visible frame from the sampled dock widths, not their targets.
    pub fn with_sampled_widths(self, left: f32, right: f32) -> Self {
        let available = (self.width - MIN_CHAT_WIDTH).max(0.);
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
}
impl Dock {
    pub fn sample(&mut self, target: f32, now: std::time::Instant, snap: bool) -> f32 {
        if snap {
            self.width = target;
            self.target = target;
            self.fade_width = 0.;
            self.start = None;
            return target;
        }
        // Sample the outgoing transition at this exact timestamp, even when
        // render skipped a frame just before a quick second click.
        if let Some(start) = self.start {
            let t = now.saturating_duration_since(start).as_secs_f32() * 1000. / NORMAL_MS as f32;
            if t >= 1. {
                self.width = self.target;
                self.start = None;
            } else {
                // The same progress for either edge keeps the combined dock
                // allocation inside the budget when one opens as the other closes.
                let progress = t * t * (3. - 2. * t);
                self.width = lerp(self.from, self.target, progress);
            }
        }
        if self.target != target {
            self.fade_width = if self.target == 0. || target == 0. {
                self.target.max(target)
            } else {
                0.
            };
            self.from = self.width;
            self.target = target;
            self.start = (self.width != target).then_some(now);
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

    /// Visible fraction during opening/closing, without fading a resize.
    pub fn fraction(&self) -> f32 {
        if self.fade_width > 0. {
            (self.width / self.fade_width).clamp(0., 1.)
        } else if self.width > 0. {
            1.
        } else {
            0.
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FAST_MS, NORMAL_MS, SLOW_MS, SURFACE_ENTER_SCALE, ease_in, ease_out, fade, lerp, scoped_id,
    };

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
}
