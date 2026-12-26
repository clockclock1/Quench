//! Timeline-specific virtual list. Large histories get provisional extent without
//! having to render every message before a scrollbar can reach the middle.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, App, AvailableSpace, Bounds, Context, DispatchPhase, Entity, FollowMode,
    InteractiveElement as _, IntoElement as _, ListAlignment, ListOffset, ListState,
    MouseDownEvent, ParentElement as _, Pixels, Point, Role, ScrollDelta, ScrollEvent,
    ScrollSource, Size, StatefulInteractiveElement as _, Styled as _, Window,
    base::{
        ScrollBounce, ScrollbarHandle,
        motion::{Transition, transition},
    },
    canvas,
    component::{
        ActiveTheme as _, Disableable as _, IconName,
        button::{Button, ButtonVariants as _},
        scroll::ScrollableElement as _,
    },
    div, list,
    prelude::FluentBuilder as _,
    px, rems, size,
};

const ESTIMATED_AT: usize = 512;
const ROW_ESTIMATE: f32 = 105.;
// A large speculative layout band tends to parse new Markdown ahead of every
// flick. Keep a small look-ahead; wheel scrolling measures only the exact rows
// it crosses so unmeasured rows above the viewport can never cause drift.
const OVERDRAW: f32 = 140.;
// Synthetic headroom reported to `ScrollBounce` whenever unmeasured items sit
// above or below the current anchor, preventing premature edge-clamping without
// shifting `ListState`'s real `(item_ix, offset_in_item)` anchor.
const HEADROOM_MIN_PX: f32 = 2000.;

/// Exact last-laid-out pixel height for each timeline row at the current width.
/// `None` means the row is unmeasured (or invalidated) and must be measured
/// before wheel scrolling crosses into it.
#[derive(Default)]
struct RowHeights {
    width: Option<Pixels>,
    entries: Vec<Option<f32>>,
}

impl RowHeights {
    fn reset(&mut self, count: usize, width: Option<Pixels>) {
        self.width = width;
        self.entries.clear();
        self.entries.resize(count, None);
    }

    fn ensure_width(&mut self, count: usize, width: Pixels) {
        if self.width != Some(width) || self.entries.len() != count {
            self.reset(count, Some(width));
        }
    }

    fn clear_all(&mut self) {
        self.entries.fill(None);
    }

    fn invalidate(&mut self, range: Range<usize>) {
        let end = range.end.min(self.entries.len());
        if range.start < end {
            self.entries[range.start..end].fill(None);
        }
    }

    fn resize(&mut self, count: usize) {
        self.entries.resize(count, None);
    }

    fn record(&mut self, index: usize, height: f32) {
        if let Some(slot) = self.entries.get_mut(index) {
            *slot = Some(height.max(0.));
        }
    }

    fn get(&self, index: usize) -> Option<f32> {
        self.entries.get(index).copied().flatten()
    }
}

pub(crate) struct MessageScrollerState {
    list: ListState,
    hint_width: Option<Pixels>,
    hint_pending: Cell<bool>,
    // A horizontal gesture must not animate the thumb through transient, unmeasured extents.
    divider_thumb: Cell<Option<(Pixels, Pixels)>>,
    wheel: Rc<RefCell<WheelProgress>>,
    heights: Rc<RefCell<RowHeights>>,
}

impl MessageScrollerState {
    pub(crate) fn new(count: usize, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(count, ListAlignment::Top, px(OVERDRAW));
        list.set_follow_mode(FollowMode::Tail);
        let weak = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            let state = weak.clone();
            cx.defer(move |cx| {
                let _ = state.update(cx, |_, cx| cx.notify());
            });
        });
        let heights = Rc::new(RefCell::new(RowHeights {
            width: None,
            entries: vec![None; count],
        }));
        Self {
            list,
            hint_width: None,
            hint_pending: Cell::new(false),
            divider_thumb: Cell::new(None),
            wheel: Default::default(),
            heights,
        }
    }

    pub(crate) fn item_count(&self) -> usize {
        self.list.item_count()
    }

    pub(crate) fn cancel_wheel(&self) {
        self.wheel.borrow_mut().cancel();
    }

    fn scrollbar(&self) -> TranscriptScrollbar {
        TranscriptScrollbar {
            list: self.list.clone(),
            divider_thumb: self.divider_thumb.get(),
            motion: self.wheel.clone(),
        }
    }

    #[cfg(all(test, windows, feature = "ui-test-support"))]
    pub(crate) fn painted_thumb(&self) -> (Pixels, Pixels, bool) {
        let bar = self.scrollbar();
        (
            bar.content_size().height,
            bar.offset().y,
            bar.divider_thumb.is_some(),
        )
    }

    pub(crate) fn begin_divider_drag(&self) {
        self.cancel_wheel();
        if !self.list.is_scrollbar_dragging() {
            self.divider_thumb.set(Some((
                self.list.content_size().height,
                self.list.offset().y,
            )));
        }
    }

    pub(crate) fn end_divider_drag(&self) {
        self.divider_thumb.set(None);
    }

    pub(crate) fn prepare_width_change(&self) {
        self.cancel_wheel();
        self.heights.borrow_mut().clear_all();
        if self.list.is_following_tail() || self.list.is_scrollbar_dragging() {
            return;
        }
        // Clearing width-dependent offscreen heights can make GPUI's paused Tail
        // appear to have reached the bottom. Only real wheel/thumb input should
        // re-engage following. Keep the current row and clamp its in-row inset if
        // the newly wrapped row is shorter; never restore a stale global pixel Y.
        self.list.set_follow_mode(FollowMode::Normal);
        let ix = self.list.logical_scroll_top().item_ix;
        if ix < self.item_count() {
            self.list.remeasure_items(ix..ix + 1);
        }
    }

    pub(crate) fn reset(&mut self, count: usize, cx: &mut Context<Self>) {
        // An outstanding frame belongs to the old viewport, even if its
        // native callback has already been queued.
        self.wheel.borrow_mut().cancel();
        self.wheel = Default::default();
        self.end_divider_drag();
        let width = self.list.viewport_bounds().size.width;
        self.heights
            .borrow_mut()
            .reset(count, (width > px(0.)).then_some(width));
        if count >= ESTIMATED_AT && width > px(0.) {
            self.list.reset_with_uniform_height(count, px(ROW_ESTIMATE));
            self.hint_width = Some(width);
        } else {
            self.list.reset(count);
            self.hint_width = None;
        }
        self.list.set_follow_mode(FollowMode::Tail);
        cx.notify();
    }

    /// The two transcript boundary wrappers (the former and current last
    /// rows) may have changed padding. A live row can disappear without
    /// invalidating the height tree or the reader's historical anchor.
    pub(crate) fn update_tail(&mut self, count: usize, cx: &mut Context<Self>) {
        let old = self.item_count();
        if old != count {
            let shared = old.min(count);
            self.list.splice(shared..old, count - shared);
            self.heights.borrow_mut().resize(count);
            if shared > 0 && shared < count {
                self.list.remeasure_items(shared - 1..shared);
                self.heights.borrow_mut().invalidate(shared - 1..shared);
            }
        }
        if count > 0 {
            self.list.remeasure_items(count - 1..count);
            self.heights.borrow_mut().invalidate(count - 1..count);
        }
        cx.notify();
    }

    pub(crate) fn remeasure(&mut self, cx: &mut Context<Self>) {
        self.cancel_wheel();
        self.heights.borrow_mut().clear_all();
        self.list.remeasure();
        cx.notify();
    }

    /// Remeasures rows after a user clicks a disclosure toggle without shifting
    /// the clicked button upward: converts any end-of-list tail anchor (`item_ix == count`)
    /// into the concrete current top pixel offset in `FollowMode::Normal` and remeasures
    /// with `ScrollAnchorMode::Absolute`.
    pub(crate) fn remeasure_anchored(&mut self, cx: &mut Context<Self>) {
        self.remeasure_anchored_range(0..self.item_count(), cx);
    }

    /// A user disclosure changes one virtual block. Preserve the exact row anchor
    /// without round-tripping through a global pixel offset when already anchored
    /// on a real row (global Y collapses whenever unmeasured rows sit above).
    pub(crate) fn remeasure_anchored_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if range.is_empty() || range.end > self.item_count() {
            return;
        }
        self.wheel.borrow_mut().cancel();
        let needs_materialize = self.list.logical_scroll_top().item_ix >= self.item_count();
        if needs_materialize {
            let offset = clamped_list_offset(&self.list);
            self.list.set_follow_mode(FollowMode::Normal);
            self.list.set_offset_from_scrollbar(offset);
        } else {
            self.list.set_follow_mode(FollowMode::Normal);
        }
        self.heights.borrow_mut().invalidate(range.clone());
        self.list.remeasure_items(range);
        cx.notify();
    }

    pub(crate) fn remeasure_items(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if range.start <= range.end && range.end <= self.item_count() {
            self.heights.borrow_mut().invalidate(range.clone());
            self.list.remeasure_items(range);
            cx.notify();
        }
    }

    pub(crate) fn logical_scroll_top(&self) -> ListOffset {
        self.list.logical_scroll_top()
    }

    pub(crate) fn is_following_tail(&self) -> bool {
        self.list.is_following_tail()
    }

    pub(crate) fn scroll_to_offset(&mut self, offset: ListOffset, cx: &mut Context<Self>) -> bool {
        if offset.item_ix >= self.item_count() {
            return false;
        }
        self.wheel.borrow_mut().cancel();
        self.list.pause_following_tail();
        self.list.scroll_to(offset);
        cx.notify();
        true
    }

    pub(crate) fn scroll_to_item(&mut self, index: usize, cx: &mut Context<Self>) -> bool {
        self.scroll_to_offset(
            ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            },
            cx,
        )
    }

    /// Jumps back to the live tail and re-engages auto-follow immediately.
    pub(crate) fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.wheel.borrow_mut().cancel();
        follow_tail(&self.list);
        cx.notify();
    }

    /// Glides smoothly down to the live tail using native VSync frames.
    /// Falls back to an instant jump when reduced motion is enabled or when
    /// the viewport is not yet laid out.
    pub(crate) fn smooth_scroll_to_end(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let vp_h = f32::from(self.list.viewport_bounds().size.height);
        if cx.reduce_motion() || self.item_count() == 0 || vp_h <= 0. {
            self.scroll_to_end(cx);
            return;
        }
        let mut motion = self.wheel.borrow_mut();
        motion.cancel();
        motion.glide = Some(BottomGlide {
            started: cx.background_executor().now(),
            duration: Duration::from_millis(300),
            total_px: 0.,
            applied_px: 0.,
            needs_stage: true,
            scheduled: false,
        });
        drop(motion);
        window.refresh();
        cx.notify();
    }
}

fn follow_tail(list: &ListState) {
    let max = list.max_offset_for_scrollbar().y;
    // Never overwrite an already settled tail anchor with GPUI's `(item_count, 0)`
    // sentinel: `ListState::scroll_px_offset_for_scrollbar` temporarily reports
    // `-content_height` (one full viewport past `-max`) until the next prepaint,
    // which triggers a false scroll change and upward twitch on downward wheel ticks.
    if list.is_following_tail()
        && (list.is_scrolled_to_end().unwrap_or(false)
            || (max > px(0.) && list.offset().y <= -max + px(0.5)))
    {
        return;
    }
    list.set_follow_mode(FollowMode::Tail);
    list.scroll_to_end();
}

/// Clamp `ListState`'s scrollbar offset to `[-max, 0]` so GPUI's unresolved
/// `(item_count, 0)` tail sentinel never leaks as `-content_height`.
fn clamped_list_offset(list: &ListState) -> Point<Pixels> {
    let mut offset = list.offset();
    let max = list.max_offset_for_scrollbar().y;
    offset.y = offset.y.clamp(-max, px(0.));
    offset
}

// Test the actual requested position, not the layout of a newly collapsed
// row. Content reflow must never silently reattach a reader's scroll anchor.
fn reader_reached_tail(list: &ListState, previous: Pixels, requested: Pixels) -> bool {
    let max = list.max_offset_for_scrollbar().y;
    max > px(0.) && requested <= previous && requested <= -max + px(0.5)
}

/// Ease-out glide triggered by the floating jump-to-latest button.
/// For far-off positions in long histories, stages ~1.6 viewports above the
/// tail before animating so the app never has to measure thousands of rows.
struct BottomGlide {
    started: Instant,
    duration: Duration,
    total_px: f32,
    applied_px: f32,
    needs_stage: bool,
    scheduled: bool,
}

impl BottomGlide {
    fn ease_out_cubic(t: f32) -> f32 {
        let inv = 1. - t.clamp(0., 1.);
        1. - inv * inv * inv
    }
}

/// Distribute coarse wheel notches over native frames without changing how
/// trackpads, drag, or nested code/output panes receive input. A reversal
/// drops any unpainted inertia in the old direction.
///
/// All wheel deltas are tracked relative to `ListState::logical_scroll_top()`
/// rather than a global pixel Y coordinate so unmeasured or estimated rows
/// above the viewport can never cause drift, teleportation, or edge stalls.
#[derive(Default)]
struct WheelProgress {
    remaining: f32,
    pending: f32,
    scheduled: bool,
    armed: bool,
    last_frame: Option<Instant>,
    glide: Option<BottomGlide>,
}

impl WheelProgress {
    fn cancel(&mut self) {
        self.remaining = 0.;
        self.pending = 0.;
        self.last_frame = None;
        self.armed = false;
        self.glide = None;
    }

    fn cancel_inertia(&mut self) {
        self.remaining = 0.;
        self.last_frame = None;
        self.armed = false;
        self.glide = None;
    }

    fn queue(&mut self, delta: f32, limit: f32) {
        if delta == 0. {
            return;
        }
        if self.remaining * delta < 0. {
            self.remaining = 0.;
        }
        self.remaining = (self.remaining + delta).clamp(-limit, limit);
    }

    fn start_packet(&mut self, delta: f32, limit: f32) -> f32 {
        // Cold or reversed wheel input should move on the very next paint with a gentle
        // nudge (not a jarring 22% lunge), then coast seamlessly across frame ticks.
        let leading = if self.remaining * delta <= 0. {
            delta * crate::motion::WHEEL_LEADING_FRACTION
        } else {
            0.0
        };
        self.queue(delta - leading, limit);
        leading
    }

    fn take_step(&mut self, seconds: f32) -> f32 {
        if self.remaining.abs() <= crate::motion::WHEEL_STOP_PX {
            return std::mem::take(&mut self.remaining);
        }
        // Clamp down to 1 ms so 144Hz/240Hz/360Hz displays get exact frame-accurate decay.
        let amount = self.remaining
            * (1. - (-seconds.clamp(0.001, 0.06) / crate::motion::WHEEL_DECAY_TAU).exp());
        self.remaining -= amount;
        amount
    }
}

/// Applies as much of `delta_y` (`> 0` up toward older history, `< 0` down
/// toward the latest message) as cached row heights allow, returning any
/// unresolved remainder so `render()` can measure only the exact crossed rows
/// before `gpui::list` paints.
fn apply_cached_relative_scroll(list: &ListState, heights: &RowHeights, delta_y: f32) -> f32 {
    let count = list.item_count();
    if count == 0 || delta_y == 0. {
        return 0.;
    }
    let mut anchor = list.logical_scroll_top();
    if delta_y > 0. {
        // Scrolling up toward history: always leave tail-follow cleanly.
        if list.is_following_tail() && anchor.item_ix >= count {
            return delta_y;
        }
        list.set_follow_mode(FollowMode::Normal);
        let mut rem = delta_y;
        while rem > 0. {
            let off = f32::from(anchor.offset_in_item);
            if off >= rem {
                anchor.offset_in_item = px((off - rem).max(0.));
                break;
            }
            rem -= off;
            anchor.offset_in_item = px(0.);
            if anchor.item_ix == 0 {
                break;
            }
            let prev = anchor.item_ix - 1;
            let Some(prev_h) = heights.get(prev) else {
                list.scroll_to(anchor);
                return rem;
            };
            anchor.item_ix = prev;
            anchor.offset_in_item = px(prev_h);
        }
        list.scroll_to(anchor);
        0.
    } else {
        // Scrolling down toward latest: never clobber an already settled tail anchor.
        let max = list.max_offset_for_scrollbar().y;
        if list.is_following_tail()
            && (list.is_scrolled_to_end().unwrap_or(false)
                || (max > px(0.) && list.offset().y <= -max + px(0.5)))
        {
            return 0.;
        }
        let vp_h = f32::from(list.viewport_bounds().size.height);
        if anchor.item_ix >= count {
            follow_tail(list);
            return 0.;
        }
        let mut rem = -delta_y;
        while rem > 0. {
            let Some(h) = heights.get(anchor.item_ix) else {
                list.scroll_to(anchor);
                return -rem;
            };
            let left = (h - f32::from(anchor.offset_in_item)).max(0.);
            if rem < left {
                anchor.offset_in_item += px(rem);
                break;
            }
            if anchor.item_ix + 1 >= count {
                follow_tail(list);
                return 0.;
            }
            rem -= left;
            anchor.item_ix += 1;
            anchor.offset_in_item = px(0.);
        }
        // Only re-engage sticky tail if we can verify from cached heights that
        // the bottom of the last row now sits inside the viewport.
        if vp_h > 0. {
            let mut visible = -f32::from(anchor.offset_in_item);
            let mut ix = anchor.item_ix;
            let mut reached_end = true;
            while ix < count {
                let Some(h) = heights.get(ix) else {
                    reached_end = false;
                    break;
                };
                visible += h;
                if visible > vp_h + 0.5 {
                    reached_end = false;
                    break;
                }
                ix += 1;
            }
            if reached_end {
                follow_tail(list);
                return 0.;
            }
        }
        list.scroll_to(anchor);
        0.
    }
}

/// Resolves any remaining relative wheel delta by measuring only the exact
/// unmeasured rows crossed, immediately before `gpui::list` paints.
fn resolve_pending_relative_scroll(
    list: &ListState,
    heights: &Rc<RefCell<RowHeights>>,
    pending: f32,
    measure: &mut impl FnMut(usize, &mut Window, &mut App) -> f32,
    window: &mut Window,
    cx: &mut App,
) {
    let count = list.item_count();
    if count == 0 || pending == 0. {
        return;
    }
    let vp_h = f32::from(list.viewport_bounds().size.height);
    if vp_h <= 0. {
        return;
    }
    let mut row_height = |ix: usize, window: &mut Window, cx: &mut App| -> f32 {
        if let Some(h) = heights.borrow().get(ix) {
            return h;
        }
        let h = measure(ix, window, cx).max(0.);
        heights.borrow_mut().record(ix, h);
        h
    };
    let mut anchor = list.logical_scroll_top();
    // Materialize a tail sentinel into a concrete top row before walking up.
    if anchor.item_ix >= count {
        if pending < 0. {
            follow_tail(list);
            return;
        }
        let mut filled = 0.;
        let mut ix = count;
        while ix > 0 && filled < vp_h {
            ix -= 1;
            filled += row_height(ix, window, cx);
        }
        anchor = ListOffset {
            item_ix: ix,
            offset_in_item: px((filled - vp_h).max(0.)),
        };
    }
    if pending > 0. {
        list.set_follow_mode(FollowMode::Normal);
        let mut rem = pending;
        while rem > 0. {
            let off = f32::from(anchor.offset_in_item);
            if off >= rem {
                anchor.offset_in_item = px((off - rem).max(0.));
                break;
            }
            rem -= off;
            anchor.offset_in_item = px(0.);
            if anchor.item_ix == 0 {
                break;
            }
            let prev = anchor.item_ix - 1;
            let prev_h = row_height(prev, window, cx);
            anchor.item_ix = prev;
            anchor.offset_in_item = px(prev_h);
        }
        list.scroll_to(anchor);
    } else {
        let mut rem = -pending;
        while rem > 0. {
            let h = row_height(anchor.item_ix, window, cx);
            let left = (h - f32::from(anchor.offset_in_item)).max(0.);
            if rem < left {
                anchor.offset_in_item += px(rem);
                break;
            }
            if anchor.item_ix + 1 >= count {
                follow_tail(list);
                return;
            }
            rem -= left;
            anchor.item_ix += 1;
            anchor.offset_in_item = px(0.);
        }
        let mut visible = -f32::from(anchor.offset_in_item);
        let mut ix = anchor.item_ix;
        let mut reached_end = true;
        while ix < count {
            let h = row_height(ix, window, cx);
            visible += h;
            if visible > vp_h + 0.5 {
                reached_end = false;
                break;
            }
            ix += 1;
        }
        if reached_end {
            follow_tail(list);
        } else {
            list.scroll_to(anchor);
        }
    }
}

/// Stages a [`BottomGlide`] immediately before `gpui::list` paints.
/// Returns `true` when an animated glide is ready to tick.
fn stage_bottom_glide(
    list: &ListState,
    heights: &Rc<RefCell<RowHeights>>,
    wheel_state: &Rc<RefCell<WheelProgress>>,
    measure: &mut impl FnMut(usize, &mut Window, &mut App) -> f32,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let needs_stage = wheel_state
        .borrow()
        .glide
        .as_ref()
        .is_some_and(|glide| glide.needs_stage);
    if !needs_stage {
        return wheel_state.borrow().glide.is_some();
    }
    let count = list.item_count();
    let vp_h = f32::from(list.viewport_bounds().size.height);
    if count == 0 || vp_h <= 0. {
        wheel_state.borrow_mut().glide = None;
        follow_tail(list);
        return false;
    }
    let mut row_height = |ix: usize, window: &mut Window, cx: &mut App| -> f32 {
        if let Some(h) = heights.borrow().get(ix) {
            return h;
        }
        let h = measure(ix, window, cx).max(0.);
        heights.borrow_mut().record(ix, h);
        h
    };
    let anchor = list.logical_scroll_top();
    if anchor.item_ix >= count {
        wheel_state.borrow_mut().glide = None;
        follow_tail(list);
        return false;
    }
    let max_direct = (vp_h * 2.2).max(960.);
    let mut below = -f32::from(anchor.offset_in_item);
    let mut ix = anchor.item_ix;
    let mut reached_end = true;
    while ix < count {
        below += row_height(ix, window, cx);
        if below - vp_h > max_direct {
            reached_end = false;
            break;
        }
        ix += 1;
    }
    let (total_px, duration_ms) = if reached_end {
        let dist = (below - vp_h).max(0.);
        if dist <= 1. {
            wheel_state.borrow_mut().glide = None;
            follow_tail(list);
            return false;
        }
        let ms = (180. + (dist / max_direct).clamp(0., 1.) * 140.).round() as u64;
        (dist, ms)
    } else {
        // Far above the tail: stage ~1.6 viewports above the bottom without
        // laying out thousands of intermediate messages.
        let stage_dist = (vp_h * 1.6).max(680.);
        let need = vp_h + stage_dist;
        let mut filled = 0.;
        let mut stage_ix = count;
        while stage_ix > 0 && filled < need {
            stage_ix -= 1;
            filled += row_height(stage_ix, window, cx);
        }
        let stage_offset = (filled - need).max(0.);
        let actual_dist = (filled - stage_offset - vp_h).max(0.);
        if actual_dist <= 1. {
            wheel_state.borrow_mut().glide = None;
            follow_tail(list);
            return false;
        }
        list.set_follow_mode(FollowMode::Normal);
        list.scroll_to(ListOffset {
            item_ix: stage_ix,
            offset_in_item: px(stage_offset),
        });
        (actual_dist, 300)
    };
    let mut motion = wheel_state.borrow_mut();
    if let Some(glide) = motion.glide.as_mut() {
        glide.started = cx.background_executor().now();
        glide.duration = Duration::from_millis(duration_ms);
        glide.total_px = total_px;
        glide.applied_px = 0.;
        glide.needs_stage = false;
        true
    } else {
        false
    }
}

/// Computes synthetic `(top_headroom, bottom_headroom)` so `ScrollBounce` never
/// clamps a wheel gesture prematurely while unmeasured rows sit above or below
/// the viewport, while preserving real rubber-band bounce at true top/bottom.
fn wheel_headroom(list: &ListState) -> (Pixels, Pixels) {
    let count = list.item_count();
    if count == 0 {
        return (px(0.), px(0.));
    }
    let anchor = list.logical_scroll_top();
    let pad = list.viewport_bounds().size.height.max(px(HEADROOM_MIN_PX));
    let top = if anchor.item_ix > 0 { pad } else { px(0.) };
    let bottom = if !list.is_following_tail() && anchor.item_ix + 1 < count {
        pad
    } else {
        px(0.)
    };
    (top, bottom)
}

#[derive(Clone)]
struct TranscriptWheel {
    list: ListState,
    motion: Rc<RefCell<WheelProgress>>,
    heights: Rc<RefCell<RowHeights>>,
    owner: Option<gpui_kit::WeakEntity<MessageScrollerState>>,
}

impl ScrollbarHandle for TranscriptWheel {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }
    fn content_size(&self) -> Size<Pixels> {
        let mut size = self.list.content_size();
        let (top, bottom) = wheel_headroom(&self.list);
        size.height += top + bottom;
        size
    }
    fn offset(&self) -> Point<Pixels> {
        let mut offset = clamped_list_offset(&self.list);
        let (top, _) = wheel_headroom(&self.list);
        offset.y -= top;
        offset.y += px(self.motion.borrow().pending);
        offset
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        let before = self.offset();
        let dy = (offset.y - before.y).as_f32();
        if dy == 0. {
            return;
        }
        let mut motion = self.motion.borrow_mut();
        if dy < 0. {
            let max = self.list.max_offset_for_scrollbar().y;
            if self.list.is_following_tail()
                && (self.list.is_scrolled_to_end().unwrap_or(false)
                    || (max > px(0.) && self.list.offset().y <= -max + px(0.5)))
            {
                motion.cancel();
                return;
            }
        }
        let step = if motion.armed {
            let limit = (self.list.viewport_bounds().size.height.as_f32() * 1.8)
                .max(960.)
                .max(dy.abs());
            motion.start_packet(dy, limit)
        } else {
            motion.cancel_inertia();
            dy
        };
        let to_apply = motion.pending + step;
        let unresolved = apply_cached_relative_scroll(&self.list, &self.heights.borrow(), to_apply);
        motion.pending = unresolved;
    }
}

impl TranscriptWheel {
    fn arm(frame: Rc<RefCell<WheelProgress>>) -> impl gpui_kit::IntoElement {
        // Do not take a hitbox or consume input. The existing ScrollBounce
        // ownership logic still decides whether a nested pane owns the wheel.
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let mouse = frame.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture && bounds.contains(&event.position) {
                        mouse.borrow_mut().cancel_inertia();
                    }
                });
                window.on_mouse_event(move |event: &ScrollEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture || !bounds.contains(&event.position) {
                        return;
                    }
                    let mut state = frame.borrow_mut();
                    state.armed = !cx.reduce_motion()
                        && event.source == ScrollSource::Pointer
                        && matches!(event.delta, ScrollDelta::Lines(d) if d.x == 0. && d.y != 0.)
                        && !event.modifiers.control
                        && !event.modifiers.alt;
                    if !state.armed {
                        state.cancel_inertia();
                        return;
                    }
                    drop(state);
                    let done = frame.clone();
                    cx.defer(move |_| {
                        let mut motion = done.borrow_mut();
                        motion.armed = false;
                    });
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn request_frame(&self, window: &mut Window, cx: &App) {
        let mut motion = self.motion.borrow_mut();
        if motion.scheduled || motion.remaining == 0. {
            return;
        }
        motion.scheduled = true;
        motion
            .last_frame
            .get_or_insert_with(|| cx.background_executor().now());
        drop(motion);
        let wheel = self.clone();
        window.on_next_frame(move |window, cx| wheel.tick(window, cx));
    }

    fn tick(self, window: &mut Window, cx: &mut App) {
        let mut motion = self.motion.borrow_mut();
        motion.scheduled = false;
        if self.list.is_scrollbar_dragging() || motion.remaining == 0. {
            motion.cancel_inertia();
            return;
        }
        let now = cx.background_executor().now();
        let seconds = motion.last_frame.replace(now).map_or(0.01, |last| {
            now.saturating_duration_since(last).as_secs_f32()
        });
        let delta = motion.take_step(seconds);
        if motion.remaining == 0. {
            motion.last_frame = None;
        }
        let to_apply = motion.pending + delta;
        let unresolved = apply_cached_relative_scroll(&self.list, &self.heights.borrow(), to_apply);
        motion.pending = unresolved;
        let keep_going = motion.remaining != 0.;
        drop(motion);
        if let Some(owner) = self.owner.as_ref() {
            let _ = owner.update(cx, |_, cx| cx.notify());
        } else {
            window.refresh();
        }
        if keep_going {
            self.request_frame(window, cx);
        }
    }

    fn request_glide_frame(&self, window: &mut Window) {
        let mut motion = self.motion.borrow_mut();
        let Some(glide) = motion.glide.as_mut() else {
            return;
        };
        if glide.scheduled || glide.needs_stage {
            return;
        }
        glide.scheduled = true;
        drop(motion);
        let wheel = self.clone();
        window.on_next_frame(move |window, cx| wheel.tick_glide(window, cx));
    }

    fn tick_glide(self, window: &mut Window, cx: &mut App) {
        let mut motion = self.motion.borrow_mut();
        let Some(glide) = motion.glide.as_mut() else {
            return;
        };
        glide.scheduled = false;
        if self.list.is_scrollbar_dragging() || glide.needs_stage {
            return;
        }
        let now = cx.background_executor().now();
        let elapsed = now.saturating_duration_since(glide.started).as_secs_f32();
        let duration = glide.duration.as_secs_f32().max(0.001);
        let t = (elapsed / duration).clamp(0., 1.);
        let eased = BottomGlide::ease_out_cubic(t);
        let target = glide.total_px * eased;
        let step = (target - glide.applied_px).max(0.);
        glide.applied_px = target;
        if t >= 1. {
            motion.cancel();
            drop(motion);
            follow_tail(&self.list);
            if let Some(owner) = self.owner.as_ref() {
                let _ = owner.update(cx, |_, cx| cx.notify());
            } else {
                window.refresh();
            }
            return;
        }
        let to_apply = motion.pending - step;
        let unresolved = apply_cached_relative_scroll(&self.list, &self.heights.borrow(), to_apply);
        motion.pending = unresolved;
        let reached_tail = self.list.is_following_tail();
        if reached_tail {
            motion.cancel();
        }
        drop(motion);
        if let Some(owner) = self.owner.as_ref() {
            let _ = owner.update(cx, |_, cx| cx.notify());
        } else {
            window.refresh();
        }
        if !reached_tail {
            self.request_glide_frame(window);
        }
    }
}

/// Preserve native variable-height list dragging/measurement. Only a real
/// thumb release (or track click) at its lower end resumes following.
#[derive(Clone)]
struct TranscriptScrollbar {
    list: ListState,
    divider_thumb: Option<(Pixels, Pixels)>,
    motion: Rc<RefCell<WheelProgress>>,
}

impl ScrollbarHandle for TranscriptScrollbar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }
    fn content_size(&self) -> Size<Pixels> {
        let mut size = self.list.content_size();
        if let Some((height, _)) = self.divider_thumb {
            size.height = height;
        }
        size
    }
    fn offset(&self) -> Point<Pixels> {
        let mut offset = clamped_list_offset(&self.list);
        if let Some((_, y)) = self.divider_thumb {
            offset.y = y;
        }
        offset
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        self.motion.borrow_mut().cancel();
        let before = clamped_list_offset(&self.list).y;
        let at_end = reader_reached_tail(&self.list, before, offset.y);
        if at_end && !self.list.is_scrollbar_dragging() {
            follow_tail(&self.list);
            return;
        }
        ScrollbarHandle::set_offset(&self.list, offset);
    }
    fn start_drag(&self) {
        self.motion.borrow_mut().cancel();
        ScrollbarHandle::start_drag(&self.list);
    }
    fn end_drag(&self) {
        let y = clamped_list_offset(&self.list).y;
        let at_end = reader_reached_tail(&self.list, y, y);
        ScrollbarHandle::end_drag(&self.list);
        if at_end {
            follow_tail(&self.list);
        }
    }
}

fn wrap_row(
    index: usize,
    count: usize,
    inner: AnyElement,
    heights: Option<Rc<RefCell<RowHeights>>>,
) -> AnyElement {
    div()
        .relative()
        .w_full()
        .when(index == 0, |el| el.pt_2())
        .when(index + 1 == count, |el| el.pb_2())
        .child(
            div()
                .w_full()
                .min_w_0()
                .px(px(crate::theme::CHAT_SCROLL_GUTTER))
                .when(index + 1 < count, |el| el.pb_8())
                .child(inner),
        )
        .when_some(heights, |el, heights| {
            el.child(
                canvas(
                    move |bounds, _, _| {
                        heights
                            .borrow_mut()
                            .record(index, f32::from(bounds.size.height));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
        })
        .into_any_element()
}

pub(crate) fn render(
    state: Entity<MessageScrollerState>,
    scope: usize,
    label: &'static str,
    mut row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl gpui_kit::IntoElement {
    let (count, list_state, heights, wheel_state, hint_width, hint_pending_cell) = {
        let state_ref = state.read(cx);
        (
            state_ref.item_count(),
            state_ref.list.clone(),
            state_ref.heights.clone(),
            state_ref.wheel.clone(),
            state_ref.hint_width,
            state_ref.hint_pending.get(),
        )
    };
    // GPUI clears estimates when the viewport width first becomes known or
    // changes. Seed using the last painted width, once it has settled, not
    // repeatedly during a dock/window resize. The normal scrolling path
    // never scans the whole height tree.
    let width = list_state.viewport_bounds().size.width;
    if width > px(0.) {
        heights.borrow_mut().ensure_width(count, width);
        let avail = size(AvailableSpace::Definite(width), AvailableSpace::MinContent);
        let pending = std::mem::take(&mut wheel_state.borrow_mut().pending);
        if pending != 0. {
            resolve_pending_relative_scroll(
                &list_state,
                &heights,
                pending,
                &mut |ix, window, cx| {
                    let mut el = wrap_row(ix, count, row(ix, window, cx), None);
                    f32::from(el.layout_as_root(avail, window, cx).height)
                },
                window,
                cx,
            );
        }
        if stage_bottom_glide(
            &list_state,
            &heights,
            &wheel_state,
            &mut |ix, window, cx| {
                let mut el = wrap_row(ix, count, row(ix, window, cx), None);
                f32::from(el.layout_as_root(avail, window, cx).height)
            },
            window,
            cx,
        ) {
            let glide_wheel = TranscriptWheel {
                list: list_state.clone(),
                motion: wheel_state.clone(),
                heights: heights.clone(),
                owner: Some(state.downgrade()),
            };
            glide_wheel.request_glide_frame(window);
        }
    }
    if count >= ESTIMATED_AT && Some(width) != hint_width && !hint_pending_cell {
        state.read(cx).hint_pending.set(true);
        let weak = state.downgrade();
        window.on_next_frame(move |_, cx| {
            let _ = weak.update(cx, |state, cx| {
                state.hint_pending.set(false);
                let painted = state.list.viewport_bounds().size.width;
                if painted > px(0.)
                    && (width == px(0.) || width == painted)
                    && Some(painted) != state.hint_width
                    && state.item_count() >= ESTIMATED_AT
                {
                    let _ = state
                        .list
                        .clone()
                        .with_uniform_item_height(px(ROW_ESTIMATE));
                    state.hint_width = Some(painted);
                    cx.notify();
                } else if painted > px(0.) && width != painted && state.item_count() >= ESTIMATED_AT
                {
                    // Render once more even if this was the final resize frame.
                    cx.notify();
                }
            });
        });
    }
    let scrolled_up = list_state.max_offset_for_scrollbar().y > px(0.)
        && !list_state.is_following_tail()
        && !list_state.is_scrolled_to_end().unwrap_or(false);
    let jump = transition(
        (
            gpui_kit::ElementId::from(("timeline", scope)),
            "jump-visibility",
        ),
        if scrolled_up { 1. } else { 0. },
        Transition::new(Duration::from_millis(200)),
        window,
        cx,
    );
    let row_heights = heights.clone();
    let list = list(list_state.clone(), move |index, window, cx| {
        wrap_row(
            index,
            count,
            row(index, window, cx),
            Some(row_heights.clone()),
        )
    })
    .size_full()
    .min_h_0();
    let weak = state.downgrade();
    let mut viewport = div()
        .id(("timeline-viewport", scope))
        .relative()
        .role(Role::Log)
        .size_full()
        .min_h_0()
        .min_w_0();
    if count > 0 {
        let wheel = TranscriptWheel {
            list: list_state.clone(),
            motion: wheel_state,
            heights,
            owner: Some(weak.clone()),
        };
        viewport = viewport
            .child(TranscriptWheel::arm(wheel.motion.clone()))
            .child(
                ScrollBounce::new(("timeline-bounce", scope), &wheel, list).on_scroll(
                    move |window, cx| {
                        let wants_frame = {
                            let m = wheel.motion.borrow();
                            m.armed || m.remaining != 0.
                        };
                        if wants_frame {
                            wheel.request_frame(window, cx);
                        }
                        let _ = weak.update(cx, |_, cx| cx.notify());
                    },
                ),
            );
    } else {
        viewport = viewport.child(
            ScrollBounce::new(("timeline-bounce", scope), &list_state, list).on_scroll(
                move |_, cx| {
                    let _ = weak.update(cx, |_, cx| cx.notify());
                },
            ),
        );
    }
    let viewport = viewport.vertical_scrollbar(&state.read(cx).scrollbar());
    let tokens = cx.theme().semantic_tokens();
    let radius = cx.theme().radius_full();
    div()
        .id(("timeline", scope))
        .relative()
        .size_full()
        .min_h_0()
        .overflow_hidden()
        .child(viewport)
        .when(jump > 0., |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(rems(0.5 + jump * 0.5))
                    .flex()
                    .justify_center()
                    .opacity(jump)
                    .child(
                        div()
                            .occlude()
                            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .on_mouse_up(gpui_kit::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation()
                            })
                            .child(
                                Button::new(("timeline-jump-to-latest", scope))
                                    .debug_selector(|| "timeline-jump-to-latest".into())
                                    .secondary()
                                    .icon(
                                        gpui_kit::component::Icon::new(IconName::ArrowDown)
                                            .size(px(20.)),
                                    )
                                    .w(px(40.))
                                    .h(px(40.))
                                    .accessibility_label(label)
                                    .tooltip(label)
                                    .rounded(radius)
                                    .border_1()
                                    .border_color(tokens.colors.border)
                                    .bg(tokens.colors.background)
                                    .text_color(tokens.colors.foreground)
                                    .disabled(!scrolled_up)
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        state.update(cx, |state, cx| {
                                            state.smooth_scroll_to_end(window, cx)
                                        })
                                    }),
                            ),
                    ),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::WheelProgress;
    #[test]
    fn wheel_reversal_discards_old_residual_and_settles_exactly() {
        let mut motion = WheelProgress::default();
        motion.queue(80., 400.);
        let first = motion.take_step(0.01);
        assert!(first > 0. && first < 80.);
        motion.queue(-50., 400.);
        let mut moved = 0.;
        for _ in 0..60 {
            let step = motion.take_step(0.01);
            assert!(step <= 0.);
            moved += step;
        }
        assert_eq!(motion.remaining, 0.);
        assert!((moved + 50.).abs() < 0.001);
        motion.queue(900., 400.);
        assert_eq!(motion.remaining, 400.);
        motion.cancel();
        assert_eq!(motion.take_step(0.2), 0.);
        assert!(
            (motion.start_packet(50., 400.) - 50. * crate::motion::WHEEL_LEADING_FRACTION).abs()
                < 0.001
        );
        assert_eq!(motion.start_packet(20., 400.), 0.);
        assert!(
            (motion.start_packet(-50., 400.) + 50. * crate::motion::WHEEL_LEADING_FRACTION).abs()
                < 0.001
        );
        assert!(
            (motion.remaining + 50. * (1. - crate::motion::WHEEL_LEADING_FRACTION)).abs() < 0.001
        );
    }

    #[test]
    fn wheel_notch_coasts_continuously_without_lunge_at_60_to_240hz() {
        let notch = 108.0_f32;
        for &(hz, step_s) in &[
            (60u32, 1. / 60.),
            (120, 1. / 120.),
            (144, 1. / 144.),
            (240, 1. / 240.),
        ] {
            let mut motion = WheelProgress::default();
            let leading = motion.start_packet(notch, 960.);
            assert!(
                leading > 0. && leading <= notch * 0.10,
                "{hz}Hz leading nudge must be gentle and immediate: {leading}"
            );
            let mut moved = leading;
            let mut active_frames = 0usize;
            for _ in 0..400 {
                let s = motion.take_step(step_s);
                if s <= 0. {
                    break;
                }
                moved += s;
                if s > 0.25 {
                    active_frames += 1;
                }
            }
            assert!(
                (moved - notch).abs() < 0.05,
                "{hz}Hz wheel must conserve exact distance: {moved}"
            );
            let min_frames = (hz / 8) as usize;
            assert!(
                active_frames >= min_frames,
                "{hz}Hz notch must glide continuously across >= {min_frames} frames (got {active_frames})"
            );
        }
    }
}

#[cfg(all(test, feature = "ui-test-support"))]
mod anchor_window_tests {
    use super::*;
    use gpui_kit::{AppContext as _, IntoElement, Render, TestAppContext};

    #[gpui_kit::test]
    fn timeline_jump_owns_the_click_and_manual_bottom_resumes_stream_follow(
        cx: &mut TestAppContext,
    ) {
        struct ClickableRows {
            scroller: Entity<MessageScrollerState>,
            hits: Rc<Cell<(usize, usize, usize)>>,
        }
        impl Render for ClickableRows {
            fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let hits = self.hits.clone();
                div().w(px(480.)).h(px(380.)).child(super::render(
                    self.scroller.clone(),
                    17,
                    "Back to bottom",
                    move |i, _, _| {
                        let (down, up, click) = (hits.clone(), hits.clone(), hits.clone());
                        div()
                            .id(("jump-clickable-row", i))
                            .debug_selector(move || format!("jump-clickable-row-{i}"))
                            .w_full()
                            .h(px(360.))
                            .on_mouse_down(gpui_kit::MouseButton::Left, move |_, _, _| {
                                let (a, b, c) = down.get();
                                down.set((a + 1, b, c));
                            })
                            .on_mouse_up(gpui_kit::MouseButton::Left, move |_, _, _| {
                                let (a, b, c) = up.get();
                                up.set((a, b + 1, c));
                            })
                            .on_click(move |_, _, _| {
                                let (a, b, c) = click.get();
                                click.set((a, b, c + 1));
                            })
                            .into_any_element()
                    },
                    w,
                    cx,
                ))
            }
        }
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let list = cx.update(|cx| cx.new(|cx| MessageScrollerState::new(40, cx)));
        let shared = list.clone();
        let hits = Rc::new(Cell::new((0, 0, 0)));
        let counter = hits.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let view = cx.new(|cx| {
                cx.observe(&shared, |_, _, cx| cx.notify()).detach();
                ClickableRows {
                    scroller: shared,
                    hits: counter,
                }
            });
            gpui_kit::base::Root::new(view, w, cx)
        });
        macro_rules! paint {
            () => {
                for _ in 0..3 {
                    v.run_until_parked();
                    v.update(|w, cx| w.draw(cx).clear(cx));
                }
            };
        }
        macro_rules! detach {
            () => {{
                list.update(v, |s, cx| {
                    s.scroll_to_item(20, cx);
                });
                paint!();
                list.update(v, |s, cx| s.remeasure_anchored_range(20..21, cx));
                paint!();
                assert!(!list.read_with(v, |s, _| s.is_following_tail()));
            }};
        }
        paint!();
        detach!();
        let button = v
            .debug_bounds("timeline-jump-to-latest")
            .expect("visible jump button");
        assert_eq!(button.size, gpui_kit::size(px(40.), px(40.)));
        let row = [
            "jump-clickable-row-19",
            "jump-clickable-row-20",
            "jump-clickable-row-21",
        ]
        .into_iter()
        .filter_map(|selector| v.debug_bounds(selector))
        .find(|r| r.contains(&button.center()))
        .expect("clickable content underneath the arrow");
        let control = gpui_kit::point(row.left() + px(8.), button.center().y);
        v.simulate_click(control, Default::default());
        assert_eq!(
            hits.get(),
            (1, 1, 1),
            "underlying row really handles press/release/click"
        );
        v.simulate_click(button.center(), Default::default());
        paint!();
        assert!(list.read_with(v, |s, _| s.is_following_tail()));
        assert_eq!(
            hits.get(),
            (1, 1, 1),
            "the arrow must intercept all mouse phases"
        );
        assert!(v.debug_bounds("timeline-jump-to-latest").is_none());
        // Normal mode is used after a disclosure; actually wheel back down
        // through the real rows until reaching the bottom, verifying we do not
        // prematurely resume tail follow while unmeasured rows still sit below,
        // and then append a new virtual row without pressing the jump button.
        detach!();
        let max = list.read_with(v, |s, _| s.list.max_offset_for_scrollbar().y);
        v.simulate_event(ScrollEvent {
            position: control,
            delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), -max - px(100.))),
            source: ScrollSource::Pointer,
            ..Default::default()
        });
        paint!();
        assert!(
            !list.read_with(v, |s, _| s.is_following_tail()),
            "must not teleport past unmeasured rows below row 20"
        );
        for _ in 0..16 {
            if list.read_with(v, |s, _| s.is_following_tail()) {
                break;
            }
            v.simulate_event(ScrollEvent {
                position: control,
                delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-1200.))),
                source: ScrollSource::Pointer,
                ..Default::default()
            });
            paint!();
        }
        assert!(
            list.read_with(v, |s, _| s.is_following_tail()),
            "wheel to end resumes following"
        );
        list.update(v, |s, cx| s.update_tail(41, cx));
        paint!();
        assert!(v.debug_bounds("jump-clickable-row-40").is_some());
        assert!(v.debug_bounds("timeline-jump-to-latest").is_none());
        detach!();
        list.update(v, |s, _| {
            let h = TranscriptScrollbar {
                divider_thumb: None,
                list: s.list.clone(),
                motion: s.wheel.clone(),
            };
            h.start_drag();
            h.set_offset(gpui_kit::point(
                px(0.),
                -s.list.max_offset_for_scrollbar().y,
            ));
            h.end_drag();
        });
        paint!();
        assert!(
            list.read_with(v, |s, _| s.is_following_tail()),
            "thumb release at bottom resumes following"
        );
    }

    struct Harness {
        scroller: Entity<MessageScrollerState>,
        height: Rc<Cell<f32>>,
    }
    impl Render for Harness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let height = self.height.clone();
            div()
                .debug_selector(|| "anchor-viewport".into())
                .size_full()
                .child(super::render(
                    self.scroller.clone(),
                    1,
                    "Jump",
                    move |i, _, _| {
                        div()
                            .debug_selector(move || format!("anchor-real-row-{i}"))
                            .w_full()
                            .h(px(if i == 47 { height.get() } else { 64. }))
                            .into_any_element()
                    },
                    window,
                    cx,
                ))
        }
    }
    #[gpui_kit::test]
    fn long_tail_updates_preserve_reading_anchor_and_follow_pinned_tail(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let height = Rc::new(Cell::new(80.));
        let scroller = cx.update(|cx| cx.new(|cx| MessageScrollerState::new(48, cx)));
        let list = scroller.clone();
        let h = height.clone();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|_| Harness {
                scroller: list.clone(),
                height: h.clone(),
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(|window, cx| {
            scroller.update(cx, |s, cx| s.scroll_to_item(14, cx));
            window.draw(cx).clear(cx);
            let old = scroller.read(cx).logical_scroll_top();
            height.set(640.);
            scroller.update(cx, |s, cx| s.remeasure_items(47..48, cx));
            window.draw(cx).clear(cx);
            let new = scroller.read(cx).logical_scroll_top();
            assert_eq!(old.item_ix, new.item_ix);
            assert_eq!(old.offset_in_item, new.offset_in_item);
            assert!(!scroller.read(cx).is_following_tail());
            scroller.update(cx, |s, cx| s.scroll_to_end(cx));
            window.draw(cx).clear(cx);
            height.set(1050.);
            scroller.update(cx, |s, cx| s.remeasure_items(47..48, cx));
            window.draw(cx).clear(cx);
            assert!(scroller.read(cx).is_following_tail());
        });
        // A virtual list can have unmeasured offscreen rows; its aggregate
        // is_scrolled_to_end may therefore be unknown. Check the painted tail.
        let viewport = cx.debug_bounds("anchor-viewport").expect("list viewport");
        let tail = cx
            .debug_bounds("anchor-real-row-47")
            .expect("last visible row");
        assert_eq!(
            tail.size.height,
            px(1050.),
            "the longer tail must be painted, not stale geometry"
        );
        let gap = f32::from(viewport.bottom() - tail.bottom());
        assert!(
            (0.0..=16.0).contains(&gap),
            "tail is not pinned: bottom gap {gap}"
        );
    }

    #[gpui_kit::test]
    fn scrolling_down_at_bottom_does_not_clobber_anchor_or_jump_offset(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
        });
        let height = Rc::new(Cell::new(64.));
        let scroller = cx.update(|cx| cx.new(|cx| MessageScrollerState::new(40, cx)));
        let list = scroller.clone();
        let h = height.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                cx.observe(&list, |_, _, cx| cx.notify()).detach();
                Harness {
                    scroller: list.clone(),
                    height: h.clone(),
                }
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        for _ in 0..3 {
            v.run_until_parked();
            v.update(|w, cx| w.draw(cx).clear(cx));
        }
        let anchor_before = scroller.read_with(v, |s, _| s.logical_scroll_top());
        let raw_before = scroller.read_with(v, |s, _| s.list.offset().y);
        let max = scroller.read_with(v, |s, _| s.list.max_offset_for_scrollbar().y);
        assert!(max > px(0.));
        assert_eq!(raw_before, -max);
        assert!(scroller.read_with(v, |s, _| s.is_following_tail()));
        let center = v.debug_bounds("anchor-viewport").unwrap().center();
        for delta in [
            ScrollDelta::Lines(gpui_kit::point(0., -3.)),
            ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-120.))),
            ScrollDelta::Lines(gpui_kit::point(0., -5.)),
        ] {
            v.simulate_event(ScrollEvent {
                position: center,
                delta,
                source: ScrollSource::Pointer,
                ..Default::default()
            });
            // Immediately after the downward wheel event (before prepaint),
            // neither the settled anchor nor the raw scrollbar offset may jump.
            assert_eq!(
                scroller.read_with(v, |s, _| s.logical_scroll_top()),
                anchor_before,
                "downward scroll at bottom clobbered settled anchor for {delta:?}"
            );
            assert_eq!(
                scroller.read_with(v, |s, _| s.list.offset().y),
                -max,
                "downward scroll at bottom jumped raw offset past -max for {delta:?}"
            );
            assert!(scroller.read_with(v, |s, _| s.is_following_tail()));
        }
    }

    struct VariableHarness {
        scroller: Entity<MessageScrollerState>,
        heights: Rc<Vec<f32>>,
    }

    impl Render for VariableHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let heights = self.heights.clone();
            div()
                .debug_selector(|| "variable-viewport".into())
                .w(px(480.))
                .h(px(380.))
                .child(super::render(
                    self.scroller.clone(),
                    29,
                    "Jump",
                    move |i, _, _| {
                        div()
                            .debug_selector(move || format!("variable-row-{i}"))
                            .w_full()
                            .h(px(heights[i]))
                            .into_any_element()
                    },
                    window,
                    cx,
                ))
        }
    }

    fn exact_abs_top(heights: &[f32], offset: ListOffset) -> f32 {
        let count = heights.len();
        let mut y = 0.;
        for (i, h) in heights.iter().enumerate().take(offset.item_ix.min(count)) {
            y += h;
            if i == 0 {
                y += 8.; // pt_2
            }
            if i + 1 < count {
                y += 32.; // pb_8
            } else {
                y += 8.; // pb_2
            }
        }
        y + f32::from(offset.offset_in_item)
    }

    #[gpui_kit::test]
    fn scrolling_up_through_unmeasured_short_history_tracks_wheel_without_drift(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        let heights: Rc<Vec<f32>> = Rc::new(
            (0..80)
                .map(|i| match i % 5 {
                    0 => 48.,
                    1 => 140.,
                    2 => 310.,
                    3 => 520.,
                    _ => 92.,
                })
                .collect(),
        );
        let scroller = cx.update(|cx| cx.new(|cx| MessageScrollerState::new(heights.len(), cx)));
        let list = scroller.clone();
        let h = heights.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                cx.observe(&list, |_, _, cx| cx.notify()).detach();
                VariableHarness {
                    scroller: list.clone(),
                    heights: h.clone(),
                }
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        let paint = |v: &mut gpui_kit::VisualTestContext| {
            for _ in 0..3 {
                v.run_until_parked();
                v.update(|w, cx| w.draw(cx).clear(cx));
            }
        };
        paint(v);
        let center = v.debug_bounds("variable-viewport").unwrap().center();
        let mut prev_y = exact_abs_top(
            &heights,
            scroller.read_with(v, |s, _| s.logical_scroll_top()),
        );
        // Scroll upward across many completely unmeasured rows (< ESTIMATED_AT = 512).
        for step in 0..35 {
            let dy = if step % 3 == 0 { 260. } else { 110. };
            v.simulate_event(ScrollEvent {
                position: center,
                delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
                source: ScrollSource::Pointer,
                ..Default::default()
            });
            paint(v);
            let anchor = scroller.read_with(v, |s, _| s.logical_scroll_top());
            let new_y = exact_abs_top(&heights, anchor);
            let moved = prev_y - new_y;
            assert!(
                (moved - dy).abs() <= 1.0,
                "step {step}: expected exact upward move {dy}px, got {moved}px (prev={prev_y}, new={new_y}, anchor={anchor:?})"
            );
            assert!(!scroller.read_with(v, |s, _| s.is_following_tail()));
            prev_y = new_y;
        }
        // Now remeasure a row above the viewport while unmeasured rows still sit above.
        let anchor_before = scroller.read_with(v, |s, _| s.logical_scroll_top());
        assert!(anchor_before.item_ix > 5);
        scroller.update(v, |s, cx| {
            s.remeasure_anchored_range(anchor_before.item_ix..anchor_before.item_ix + 1, cx);
        });
        paint(v);
        assert_eq!(
            scroller.read_with(v, |s, _| s.logical_scroll_top()),
            anchor_before,
            "remeasure_anchored_range must keep exact row anchor when unmeasured rows sit above"
        );
    }

    #[gpui_kit::test]
    fn scrolling_up_through_large_estimated_history_tracks_wheel_without_drift(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
        });
        // Exceeds ESTIMATED_AT (512) with real row heights wildly different from ROW_ESTIMATE (105).
        let heights: Rc<Vec<f32>> = Rc::new(
            (0..600)
                .map(|i| match i % 4 {
                    0 => 40.,
                    1 => 780.,
                    2 => 260.,
                    _ => 640.,
                })
                .collect(),
        );
        let scroller = cx.update(|cx| cx.new(|cx| MessageScrollerState::new(heights.len(), cx)));
        let list = scroller.clone();
        let h = heights.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                cx.observe(&list, |_, _, cx| cx.notify()).detach();
                VariableHarness {
                    scroller: list.clone(),
                    heights: h.clone(),
                }
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        let paint = |v: &mut gpui_kit::VisualTestContext| {
            for _ in 0..3 {
                v.run_until_parked();
                v.update(|w, cx| w.draw(cx).clear(cx));
            }
        };
        paint(v);
        let center = v.debug_bounds("variable-viewport").unwrap().center();
        let mut prev_y = exact_abs_top(
            &heights,
            scroller.read_with(v, |s, _| s.logical_scroll_top()),
        );
        for step in 0..20 {
            let dy = 180.;
            v.simulate_event(ScrollEvent {
                position: center,
                delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), px(dy))),
                source: ScrollSource::Pointer,
                ..Default::default()
            });
            paint(v);
            let anchor = scroller.read_with(v, |s, _| s.logical_scroll_top());
            let new_y = exact_abs_top(&heights, anchor);
            let moved = prev_y - new_y;
            assert!(
                (moved - dy).abs() <= 1.0,
                "step {step}: expected exact upward move {dy}px in estimated list, got {moved}px (prev={prev_y}, new={new_y}, anchor={anchor:?})"
            );
            prev_y = new_y;
        }
    }

    #[gpui_kit::test]
    fn jump_to_latest_glides_smoothly_and_yields_to_user_wheel(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(false);
        });
        let heights: Rc<Vec<f32>> = Rc::new(vec![120.; 30]);
        let scroller = cx.update(|cx| cx.new(|cx| MessageScrollerState::new(heights.len(), cx)));
        let list = scroller.clone();
        let h = heights.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                cx.observe(&list, |_, _, cx| cx.notify()).detach();
                VariableHarness {
                    scroller: list.clone(),
                    heights: h.clone(),
                }
            });
            gpui_kit::base::Root::new(view, window, cx)
        });
        let paint = |v: &mut gpui_kit::VisualTestContext| {
            v.update(|w, cx| w.draw(cx).clear(cx));
        };
        for _ in 0..3 {
            v.run_until_parked();
            paint(v);
        }
        // Detach near the bottom so the jump button fades in.
        scroller.update(v, |s, cx| {
            s.scroll_to_item(24, cx);
        });
        paint(v);
        v.executor().advance_clock(Duration::from_millis(250));
        for _ in 0..3 {
            v.run_until_parked();
            paint(v);
        }
        let start_y = exact_abs_top(
            &heights,
            scroller.read_with(v, |s, _| s.logical_scroll_top()),
        );
        let button = v
            .debug_bounds("timeline-jump-to-latest")
            .expect("visible jump button");
        v.simulate_click(button.center(), Default::default());
        assert!(
            scroller.read_with(v, |s, _| s.wheel.borrow().glide.is_some()),
            "clicking jump button must arm a BottomGlide"
        );
        paint(v);
        assert!(
            scroller.read_with(v, |s, _| s
                .wheel
                .borrow()
                .glide
                .as_ref()
                .is_some_and(|g| !g.needs_stage && g.total_px > 0.)),
            "paint must stage BottomGlide with positive distance"
        );
        // Should animate progressively instead of jumping straight to tail.
        let tick = |v: &mut gpui_kit::VisualTestContext, ms: u64| {
            v.executor().advance_clock(Duration::from_millis(ms));
            v.update(|w, cx| {
                let _ = w.simulate_next_frame(cx);
                w.draw(cx).clear(cx);
            });
        };
        tick(v, 80);
        let mid_y = exact_abs_top(
            &heights,
            scroller.read_with(v, |s, _| s.logical_scroll_top()),
        );
        assert!(
            mid_y > start_y,
            "glide should advance downward mid-animation (start={start_y}, mid={mid_y}, glide={:?})",
            scroller.read_with(v, |s, _| {
                s.wheel
                    .borrow()
                    .glide
                    .as_ref()
                    .map(|g| (g.total_px, g.applied_px, g.needs_stage, g.scheduled))
            })
        );
        assert!(
            !scroller.read_with(v, |s, _| s.is_following_tail()),
            "glide must not snap directly to tail at 80ms"
        );
        // Advance past duration: lands cleanly at the bottom following tail.
        for _ in 0..4 {
            tick(v, 100);
        }
        assert!(
            scroller.read_with(v, |s, _| s.is_following_tail()),
            "glide should settle at tail following"
        );
        // Far jump stages near the bottom, animates, and manual upward wheel
        // immediately cancels the active glide.
        scroller.update(v, |s, cx| {
            s.scroll_to_item(2, cx);
        });
        paint(v);
        v.executor().advance_clock(Duration::from_millis(250));
        for _ in 0..3 {
            v.run_until_parked();
            paint(v);
        }
        let button = v
            .debug_bounds("timeline-jump-to-latest")
            .expect("visible jump button");
        v.simulate_click(button.center(), Default::default());
        paint(v);
        assert!(
            scroller.read_with(v, |s, _| s.logical_scroll_top().item_ix > 2),
            "far jump should stage near the tail without laying out all rows"
        );
        tick(v, 60);
        assert!(!scroller.read_with(v, |s, _| s.is_following_tail()));
        let center = v.debug_bounds("variable-viewport").unwrap().center();
        v.simulate_event(ScrollEvent {
            position: center,
            delta: ScrollDelta::Pixels(gpui_kit::point(px(0.), px(90.))),
            source: ScrollSource::Pointer,
            ..Default::default()
        });
        assert!(
            scroller.read_with(v, |s, _| s.wheel.borrow().glide.is_none()),
            "manual wheel input must cancel an active bottom glide"
        );
        assert!(!scroller.read_with(v, |s, _| s.is_following_tail()));
    }
}
