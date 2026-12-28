//! Opt-in Windows frame timing for a real titlebar, tab strip and animated pane split.
//! In-memory content only. Do not interpret callback or Render cadence as GPU presents.
use super::*;
use crate::motion::{Dock, PaneMotion};
use crate::state::{UiThemeMode, WorkDrawerTab, WorkbenchState};
use crate::views::worktree_drawer::{WorktreePanelActions, render_tab_strip};
use gpui_kit::{
    AppContext as _, Bounds, Context, Render, ScrollHandle, WindowBounds, WindowOptions, point,
    size,
};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Series {
    last: Option<Instant>,
    gaps: Vec<f64>,
}
impl Series {
    fn push(&mut self, now: Instant) {
        if let Some(last) = self.last.replace(now) {
            self.gaps
                .push(now.duration_since(last).as_secs_f64() * 1000.);
        }
    }
    fn pause(&mut self) {
        self.last = None;
    }
    fn print(&self, name: &str) {
        let mut v = self.gaps.clone();
        assert!(v.len() >= 3, "too few active {name} samples: {}", v.len());
        v.sort_by(f64::total_cmp);
        let median = v[(v.len() - 1) / 2];
        let p95 = v[((v.len() * 95).div_ceil(100) - 1).min(v.len() - 1)];
        let mean = v.iter().sum::<f64>() / v.len() as f64;
        eprintln!(
            "{name}: intervals={}, median_ms={median:.2} p95_ms={p95:.2} mean_hz={:.1}",
            v.len(),
            1000. / mean
        );
    }
}
#[derive(Default)]
struct Metrics {
    cb: Series,
    render: Series,
    interval: Option<Duration>,
    actions: usize,
    in_flight: bool,
    idle_rendered: bool,
    seen_full: bool,
    seen_closed: bool,
}
struct Probe {
    w: WorkbenchState,
    left: Dock,
    right: Dock,
    panes: PaneMotion,
    metrics: Rc<RefCell<Metrics>>,
    scroll: ScrollHandle,
    focus: gpui_kit::FocusHandle,
    started: Instant,
}
impl Probe {
    fn act(&mut self, idx: usize, cx: &mut Context<Self>) {
        match idx {
            0 | 1 | 2 | 4 => {
                assert!(self.w.toggle_drawer_maximized());
            }
            3 => self.w.open_drawer(WorkDrawerTab::Terminal),
            5 => self.w.close_drawer(),
            6 => self.w.open_drawer(WorkDrawerTab::Files),
            _ => unreachable!(),
        }
        self.metrics.borrow_mut().actions += 1;
        cx.notify();
    }
}
impl Render for Probe {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let width = f32::from(window.viewport_size().width);
        let goal = self.w.target_pane_layout(width);
        let frame = self.panes.sample(
            goal,
            &mut self.left,
            &mut self.right,
            now,
            cx.reduce_motion(),
        );
        let moving = self.left.moving() || self.right.moving() || self.panes.focus_transitioning();
        let mut stats = self.metrics.borrow_mut();
        stats.interval = window.refresh_interval(cx).or(stats.interval);
        stats.seen_full |= frame.drawer_maximized;
        stats.seen_closed |= stats.actions >= 6 && frame.right < 1.;
        stats.idle_rendered = !moving;
        if moving && now.duration_since(self.started) >= Duration::from_millis(240) {
            stats.render.push(now);
        } else {
            stats.render.pause();
            stats.cb.pause();
        }
        // This production-equivalent invalidation is paced by the compositor, not a timer.
        // At most one next-frame callback may be outstanding.
        if moving && !stats.in_flight {
            stats.in_flight = true;
            let weak = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                let _ = weak.update(cx, |view, cx| {
                    let t = Instant::now();
                    let mut s = view.metrics.borrow_mut();
                    s.in_flight = false;
                    if t.duration_since(view.started) >= Duration::from_millis(240) {
                        s.cb.push(t);
                    }
                    cx.notify();
                });
            });
        }
        drop(stats);
        let tokens = ThemeTokens::for_mode(UiThemeMode::PureWhite);
        let focus = self.panes.focus_progress();
        let (lane, caption_left) =
            workspace_caption_layout_phase(width, self.right.render_width(), frame.left, focus);
        let tabs = lane.map(|n| {
            (
                n,
                render_tab_strip(
                    Locale::En,
                    self.w.active_dock_tab(),
                    &self.w.drawer_tab_order,
                    &self.w.browser_tabs,
                    &self.scroll,
                    &self.focus,
                    Rc::new(WorktreePanelActions {
                        panel_maximized: self.w.drawer_is_maximized(),
                        toggle_panel_maximized: Some(Rc::new(|_, _| {})),
                        ..Default::default()
                    }),
                    &tokens,
                    n,
                ),
            )
        });
        let title = super::render(
            Locale::En,
            width,
            "Synthetic workbench preview",
            true,
            AgentState::Idle,
            true,
            caption_left,
            self.w.drawer_open,
            focus,
            tabs,
            None,
            None,
            None,
            |_, _| {},
            |_, _| {},
            |_, _| {},
            |_, _| {},
            |_, _| {},
            &tokens,
        );
        let mut chat = div()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .overflow_hidden()
            .p(px(14.))
            .bg(tokens.canvas)
            .flex()
            .flex_col()
            .gap(px(6.));
        let mut panel = div()
            .w(px(frame.right))
            .h_full()
            .overflow_hidden()
            .p(px(14.))
            .bg(tokens.surface)
            .opacity(self.right.fraction())
            .flex()
            .flex_col()
            .gap(px(6.));
        for i in 1..=10 {
            chat = chat.child(
                div()
                    .text_color(tokens.text_secondary)
                    .text_size(px(13.))
                    .child(format!("Message {i:02} · sample conversation")),
            );
            panel = panel.child(
                div()
                    .text_color(tokens.text_primary)
                    .text_size(px(13.))
                    .child(format!(
                        "{i:02}   {}",
                        if self.w.drawer_tab == WorkDrawerTab::Terminal {
                            "synthetic console output"
                        } else {
                            "example-workspace/src/file.rs"
                        }
                    )),
            );
        }
        div().size_full().flex().flex_col().child(title).child(
            div()
                .min_h(px(0.))
                .w_full()
                .flex_1()
                .flex()
                .flex_row()
                .when(!frame.drawer_maximized, |row| row.child(chat))
                .child(panel),
        )
    }
}

#[test]
#[ignore = "opt-in synthetic loaded Windows frame timing: brief non-activating window; not GPU presents"]
fn native_dock_motion_loaded_frame_cadence() {
    let all = Rc::new(RefCell::new(Metrics::default()));
    let observed = all.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            crate::theme::apply_to_gpui(UiThemeMode::PureWhite, cx);
            // No paint occurs before the synthetic window exists; never activate or capture another window.
            let start = Instant::now();
            let slot = Rc::new(RefCell::new(None));
            let save = slot.clone();
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(32.), px(48.)),
                        size(px(840.), px(420.)),
                    ))),
                    titlebar: Some(gpui_kit::TitlebarOptions {
                        title: Some("Quench · diagnostic preview".into()),
                        ..TitleBar::title_bar_options()
                    }),
                    show: true,
                    focus: false,
                    // Exercise the shipped animation clock; framework defaults throttle inactive windows.
                    ..crate::app::window_options()
                },
                move |window, cx| {
                    let root = cx.new(|cx| {
                        let mut w = WorkbenchState::new("synthetic-project", "fixture");
                        w.sidebar_collapsed = true;
                        w.open_drawer(WorkDrawerTab::Terminal);
                        w.open_drawer(WorkDrawerTab::Files);
                        w.set_drawer_width_for_viewport(322., 840.);
                        Probe {
                            w,
                            left: Default::default(),
                            right: Default::default(),
                            panes: Default::default(),
                            metrics: observed,
                            scroll: ScrollHandle::new(),
                            focus: cx.focus_handle(),
                            started: start,
                        }
                    });
                    *save.borrow_mut() = Some(root.downgrade());
                    cx.new(|cx| gpui_kit::base::Root::new(root, window, cx))
                },
            )
            .unwrap();
            let owner = slot.borrow().as_ref().unwrap().clone();
            // One-shot mock user gestures, never a frame clock: expand, restore, interrupt
            // restore with expand, select Terminal, restore, close, reopen, then idle.
            let shown = Instant::now();
            cx.spawn(async move |cx| {
                for (i, ms) in [250, 500, 565, 780, 860, 1100, 1360]
                    .into_iter()
                    .enumerate()
                {
                    let when = shown + Duration::from_millis(ms);
                    cx.background_executor()
                        .timer(when.saturating_duration_since(Instant::now()))
                        .await;
                    let _ = owner.update(cx, |p, cx| p.act(i, cx));
                }
            })
            .detach();
            cx.spawn(async move |cx| {
                // Unconditional wall-clock shutdown even if the compositor provides no callbacks.
                cx.background_executor()
                    .timer(Duration::from_millis(1850))
                    .await;
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
    let s = all.borrow();
    eprintln!(
        "Loaded native Quench dock: display_interval_ms={:?} gestures={} saw_expanded={} saw_closed={} settled={} pending={}; callback and Render entry only, not measured GPU presents.",
        s.interval.map(|d| d.as_secs_f64() * 1000.),
        s.actions,
        s.seen_full,
        s.seen_closed,
        s.idle_rendered,
        s.in_flight
    );
    assert_eq!(s.actions, 7, "synthetic gesture timeline did not finish");
    s.cb.print("Native next-frame callback");
    s.render.print("Actual loaded Render entry");
    assert!(
        s.idle_rendered && !s.in_flight,
        "native fixture did not stop requesting frames"
    );
}
