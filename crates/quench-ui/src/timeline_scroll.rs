//! Timeline-specific virtual list. Large histories get provisional extent without
//! having to render every message before a scrollbar can reach the middle.
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, App, Bounds, Context, DispatchPhase, Entity, FollowMode, InteractiveElement as _,
    IntoElement as _, ListAlignment, ListOffset, ListState, MouseDownEvent, ParentElement as _,
    Pixels, Point, Role, ScrollDelta, ScrollEvent, ScrollSource, Size,
    StatefulInteractiveElement as _, Styled as _, Window,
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
    px, rems,
};

const ESTIMATED_AT: usize = 512;
const ROW_ESTIMATE: f32 = 105.;
// A large speculative layout band tends to parse new Markdown ahead of every
// flick. Keep a small look-ahead; the list still always measures visible rows.
const OVERDRAW: f32 = 140.;

pub(crate) struct MessageScrollerState {
    list: ListState,
    hint_width: Option<Pixels>,
    hint_pending: Cell<bool>,
    // A horizontal gesture must not animate the thumb through transient, unmeasured extents.
    divider_thumb: Cell<Option<(Pixels, Pixels)>>,
    wheel: Rc<RefCell<WheelProgress>>,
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
        Self {
            list,
            hint_width: None,
            hint_pending: Cell::new(false),
            divider_thumb: Cell::new(None),
            wheel: Default::default(),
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
            if shared > 0 && shared < count {
                self.list.remeasure_items(shared - 1..shared);
            }
        }
        if count > 0 {
            self.list.remeasure_items(count - 1..count);
        }
        cx.notify();
    }

    pub(crate) fn remeasure(&mut self, cx: &mut Context<Self>) {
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

    /// A user disclosure changes one virtual block. Preserve the pointer anchor
    /// without invalidating measured heights in the rest of a long transcript.
    pub(crate) fn remeasure_anchored_range(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if range.is_empty() || range.end > self.item_count() {
            return;
        }
        self.wheel.borrow_mut().cancel();
        let offset = self.list.offset();
        self.list.set_follow_mode(FollowMode::Normal);
        self.list.set_offset_from_scrollbar(offset);
        self.list.remeasure_items(range);
        cx.notify();
    }

    pub(crate) fn remeasure_items(&mut self, range: Range<usize>, cx: &mut Context<Self>) {
        if range.start <= range.end && range.end <= self.item_count() {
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

    /// Jumps back to the live tail and re-engages auto-follow.
    pub(crate) fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.wheel.borrow_mut().cancel();
        follow_tail(&self.list);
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

/// Distribute coarse wheel notches over native frames without changing how
/// trackpads, drag, or nested code/output panes receive input. A reversal
/// drops any unpainted inertia in the old direction.
#[derive(Default)]
struct WheelProgress {
    remaining: f32,
    scheduled: bool,
    armed: bool,
    projected: Option<Point<Pixels>>,
    last_frame: Option<Instant>,
}

impl WheelProgress {
    fn cancel(&mut self) {
        self.remaining = 0.;
        self.last_frame = None;
        self.armed = false;
        self.projected = None;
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
        // Cold or reversed wheel input should move on the very next paint,
        // not wait behind a separately scheduled animation callback.
        let leading = if self.remaining * delta <= 0. {
            delta * 0.22
        } else {
            0.0
        };
        self.queue(delta - leading, limit);
        leading
    }

    fn take_step(&mut self, seconds: f32) -> f32 {
        if self.remaining.abs() <= 0.5 {
            return std::mem::take(&mut self.remaining);
        }
        // Clamp down to 1 ms so 144Hz/240Hz/360Hz displays get exact frame-accurate decay.
        let amount = self.remaining * (1. - (-seconds.clamp(0.001, 0.06) / 0.036).exp());
        self.remaining -= amount;
        amount
    }
}

#[derive(Clone)]
struct TranscriptWheel {
    list: ListState,
    motion: Rc<RefCell<WheelProgress>>,
}

impl ScrollbarHandle for TranscriptWheel {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }
    fn content_size(&self) -> Size<Pixels> {
        self.list.content_size()
    }
    fn offset(&self) -> Point<Pixels> {
        self.motion
            .borrow()
            .projected
            .unwrap_or_else(|| clamped_list_offset(&self.list))
    }
    fn set_offset(&self, offset: Point<Pixels>) {
        let mut motion = self.motion.borrow_mut();
        let before = clamped_list_offset(&self.list);
        if reader_reached_tail(&self.list, before.y, offset.y) {
            motion.cancel();
            follow_tail(&self.list);
            return;
        }
        if motion.armed {
            let delta = (offset.y - motion.projected.unwrap_or(before).y).as_f32();
            let limit = self
                .list
                .viewport_bounds()
                .size
                .height
                .as_f32()
                .max(delta.abs());
            let leading = motion.start_packet(delta, limit);
            if leading != 0.0 {
                self.list
                    .set_offset(Point::new(before.x, before.y + px(leading)));
            }
            motion.projected = Some(offset);
        } else {
            self.list.set_offset(offset);
        }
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
                        mouse.borrow_mut().cancel();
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
                        state.cancel();
                        return;
                    }
                    state.projected = None;
                    drop(state);
                    let done = frame.clone();
                    cx.defer(move |_| {
                        let mut motion = done.borrow_mut();
                        motion.armed = false;
                        motion.projected = None;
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
            motion.cancel();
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
        drop(motion);
        let before = clamped_list_offset(&self.list);
        let max = self.list.max_offset_for_scrollbar().y;
        let y = (before.y + px(delta)).clamp(-max, px(0.));
        if reader_reached_tail(&self.list, before.y, y) {
            let was_following = self.list.is_following_tail();
            self.motion.borrow_mut().cancel();
            follow_tail(&self.list);
            if !was_following || y != before.y {
                window.refresh();
            }
            return;
        }
        if y == before.y {
            self.motion.borrow_mut().cancel();
            return;
        }
        self.list.set_offset(Point::new(before.x, y));
        window.refresh();
        self.request_frame(window, cx);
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

pub(crate) fn render(
    state: Entity<MessageScrollerState>,
    scope: usize,
    label: &'static str,
    mut row: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static,
    window: &mut Window,
    cx: &mut App,
) -> impl gpui_kit::IntoElement {
    let state_ref = state.read(cx);
    let count = state_ref.item_count();
    let list_state = state_ref.list.clone();
    // GPUI clears estimates when the viewport width first becomes known or
    // changes. Seed using the last painted width, once it has settled, not
    // repeatedly during a dock/window resize. The normal scrolling path
    // never scans the whole height tree.
    let width = list_state.viewport_bounds().size.width;
    if count >= ESTIMATED_AT
        && Some(width) != state_ref.hint_width
        && !state_ref.hint_pending.replace(true)
    {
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
    let list = list(list_state.clone(), move |index, window, cx| {
        div()
            .w_full()
            .when(index == 0, |el| el.pt_2())
            .when(index + 1 == count, |el| el.pb_2())
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(crate::theme::CHAT_SCROLL_GUTTER))
                    .when(index + 1 < count, |el| el.pb_8())
                    .child(row(index, window, cx)),
            )
            .into_any_element()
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
            motion: state.read(cx).wheel.clone(),
        };
        viewport = viewport
            .child(TranscriptWheel::arm(wheel.motion.clone()))
            .child(
                ScrollBounce::new(("timeline-bounce", scope), &wheel, list).on_scroll(
                    move |window, cx| {
                        if wheel.motion.borrow().armed {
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
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        state.update(cx, |state, cx| state.scroll_to_end(cx))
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
        for _ in 0..30 {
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
        assert!((motion.start_packet(50., 400.) - 11.).abs() < 0.001);
        assert_eq!(motion.start_packet(20., 400.), 0.);
        assert!((motion.start_packet(-50., 400.) + 11.).abs() < 0.001);
        assert!((motion.remaining + 39.).abs() < 0.001);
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
        // Normal mode is used after a disclosure; actually wheel back to the
        // end and append a new virtual row without pressing the jump button.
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
}
