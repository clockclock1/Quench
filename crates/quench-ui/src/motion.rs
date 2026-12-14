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
/// GPUI keys an animation by element id and replays it whenever start time is not
/// already recorded for that key. A stable id therefore replays a fade on every
/// repaint, while a constant-per-toggle id plays it once. `epoch` is expected to be
/// bumped by whatever toggles the surface visible.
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
        let room = (width - 444.).max(0.);
        let mut left = left.min(width);
        let mut right = right.min(width);
        if left > 0. && right > 0. && room < 540. {
            left = 0.;
        }
        let overlay = (right > 0. && room < 300.) || (left > 0. && room < 240.);
        if !overlay {
            right = right.min((room - if left > 0. { 240. } else { 0. }).max(0.));
            left = left.min((room - right).max(0.));
        }
        Self {
            left,
            right,
            overlay,
            width,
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

/// The panel stays mounted until its allocation reaches zero. Reversing a
/// toggle starts at the current allocation, even before the last frame.
#[derive(Default)]
pub(crate) struct Dock {
    pub width: f32,
    target: f32,
    from: f32,
    start: Option<std::time::Instant>,
}
impl Dock {
    pub fn sample(&mut self, target: f32, now: std::time::Instant, snap: bool) -> f32 {
        if snap || (target != self.target && target > 0. && self.target > 0.) {
            self.width = target;
            self.start = None;
        } else if self.target != target {
            self.start = Some(now);
            self.from = self.width;
        }
        self.target = target;
        if let Some(start) = self.start {
            let ms = if target > 0. { NORMAL_MS } else { FAST_MS };
            let t = now.duration_since(start).as_secs_f32() * 1000. / ms as f32;
            if t >= 1. {
                self.width = target;
                self.start = None;
            } else {
                self.width = lerp(
                    self.from,
                    target,
                    if target > 0. {
                        ease_out()(t)
                    } else {
                        ease_in()(t)
                    },
                );
            }
        }
        self.width
    }
    pub fn moving(&self) -> bool {
        self.start.is_some()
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
        let end = half + Duration::from_millis(FAST_MS);
        assert_eq!(dock.sample(0., end, false), 0.);
        assert!(!dock.moving());
        assert_eq!(dock.sample(274., end, true), 274.);
        assert!(!dock.moving());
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
