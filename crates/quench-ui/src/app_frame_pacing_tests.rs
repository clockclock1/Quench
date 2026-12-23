//! Windows-only, explicitly invoked smoke probe. No OS setting, user data, GPU cache or
//! persistent preference is read or changed by the fixture. Do not interpret callbacks as scan-out.
use gpui_kit::{
    AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Render, Styled, WeakEntity,
    Window, WindowBounds, div, point, px, rgb, size,
};
use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Default)]
struct Samples {
    started: Option<Instant>,
    prev: Option<Instant>,
    micros: Vec<u64>,
    reported: Option<Duration>,
}
struct Probe {
    stats: Rc<RefCell<Samples>>,
    phase: f32,
}

impl Render for Probe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x242832))
            .flex()
            .items_center()
            .child(
                div()
                    .ml(px(12. + 160. * self.phase))
                    .w(px(12.))
                    .h(px(4.))
                    .bg(rgb(0xa5b4fc)),
            )
    }
}

fn next_frame(owner: WeakEntity<Probe>, window: &mut Window) {
    window.on_next_frame(move |window, cx| {
        let _ = owner.update(cx, |probe, cx| {
            let now = Instant::now();
            let mut data = probe.stats.borrow_mut();
            let started = *data.started.get_or_insert(now);
            let elapsed = now.duration_since(started);
            data.reported = window.refresh_interval(cx);
            if let Some(prev) = data.prev.replace(now)
                && elapsed >= Duration::from_millis(250)
            {
                data.micros
                    .push(now.duration_since(prev).as_micros() as u64);
            }
            drop(data);
            if elapsed >= Duration::from_millis(1500) {
                cx.quit();
                return;
            }
            probe.phase = (elapsed.as_secs_f32() * 0.85).fract();
            cx.notify();
            next_frame(cx.weak_entity(), window);
        });
    });
}

#[test]
#[ignore = "manual real compositor cadence measurement; briefly displays a non-focusing test window"]
fn native_display_callback_probe() {
    let samples = Rc::new(RefCell::new(Samples::default()));
    let collect = samples.clone();
    gpui_kit::application().run(move |cx| {
        let options = gpui_kit::WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(48.), px(48.)),
                size(px(240.), px(100.)),
            ))),
            titlebar: Some(gpui_kit::TitlebarOptions {
                title: Some("Quench frame sample".into()),
                ..Default::default()
            }),
            focus: false,
            show: true,
            ..super::window_options()
        };
        cx.open_window(options, move |window, cx| {
            let root = cx.new(|_| Probe {
                stats: collect,
                phase: 0.,
            });
            next_frame(root.downgrade(), window);
            root
        })
        .unwrap();
        // A watchdog for unavailable/occluded native compositors, never the frame clock.
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    let data = samples.borrow();
    assert!(
        data.micros.len() >= 3,
        "no usable visible-window callback sample"
    );
    let mut us = data.micros.clone();
    us.sort_unstable();
    let pct = |p: usize| us[(us.len() - 1) * p / 100] as f64 / 1000.;
    let mean = us.iter().map(|&x| x as f64).sum::<f64>() / us.len() as f64;
    eprintln!(
        "Native GPUI callback sample: count={} display_interval_ms={:?} median_ms={:.2} p95_ms={:.2} mean_hz={:.1}; not GPU/present FPS.",
        us.len(),
        data.reported.map(|d| d.as_secs_f64() * 1000.),
        pct(50),
        pct(95),
        1_000_000. / mean
    );
}
