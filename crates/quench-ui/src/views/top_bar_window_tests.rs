//! Synthetic integration of the real titlebar and dock strip; no user workspace or desktop pixels.
use super::*;
use crate::state::{DockTab, UiThemeMode, WorkDrawerTab, WorkbenchState};
use crate::views::worktree_drawer::{WorktreePanelActions, render_tab_strip};
use gpui_kit::{AppContext as _, Context, Render, ScrollHandle, TestAppContext, base::Root, size};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

const CASES: [(f32, f32, f32); 3] = [(1280., 720., 420.), (800., 600., 300.), (500., 600., 300.)];
const BODY_COLOR: u32 = 0xe9eef6;
#[derive(Default)]
struct DockMotionFixture {
    open: Cell<bool>,
    width: Cell<f32>,
    focus_phase: Cell<Option<f32>>,
    strip_width: Cell<Option<f32>>,
    strip_reveal: Cell<Option<f32>>,
}
struct Scene {
    drawer: f32,
    motion: Option<Rc<DockMotionFixture>>,
    workspace: Option<Rc<RefCell<WorkbenchState>>>,
    selected: DockTab,
    tabs: Vec<DockTab>,
    events: Rc<RefCell<Vec<String>>>,
    focus: gpui_kit::FocusHandle,
    tabs_scroll: ScrollHandle,
    // Real rendered children are registered as scroll items for GPU geometry.
    rows: ScrollHandle,
    stripe: ScrollHandle,
}
impl Scene {
    fn new(drawer: f32, events: Rc<RefCell<Vec<String>>>, cx: &mut Context<Self>) -> Self {
        Self {
            drawer,
            motion: None,
            workspace: None,
            selected: DockTab::Tool(WorkDrawerTab::Terminal),
            tabs: vec![
                DockTab::Tool(WorkDrawerTab::Files),
                DockTab::Tool(WorkDrawerTab::Terminal),
            ],
            events,
            focus: cx.focus_handle(),
            tabs_scroll: ScrollHandle::new(),
            rows: ScrollHandle::new(),
            stripe: ScrollHandle::new(),
        }
    }
}
impl Render for Scene {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = f32::from(w.viewport_size().width);
        let actual = self
            .workspace
            .as_ref()
            .map(|model| model.borrow().target_pane_layout(width));
        let maximized = actual.is_some_and(|a| a.drawer_maximized);
        let side = actual.map_or(if width < 1000. { 34. } else { 180. }, |a| a.left);
        let model = self.workspace.clone();
        let log_maximize = self.events.clone();
        let tokens = ThemeTokens::for_mode(UiThemeMode::PureWhite);
        let e = self.events.clone();
        let add = e.clone();
        let toggle = e.clone();
        let close = e.clone();
        let weak = cx.weak_entity();
        let actions = Rc::new(WorktreePanelActions {
            panel_maximized: maximized,
            toggle_panel_maximized: Some(Rc::new(move |w, _| {
                if let Some(model) = &model {
                    assert!(model.borrow_mut().toggle_drawer_maximized());
                    log_maximize.borrow_mut().push("panel-size".into());
                    w.refresh();
                }
            })),
            select_dock_tab: Some(Rc::new(move |tab, _, cx| {
                e.borrow_mut().push(format!("select:{tab:?}"));
                let _ = weak.update(cx, |v, cx| {
                    v.selected = tab;
                    cx.notify();
                });
            })),
            select_tab: Some(Rc::new(move |tab, _, _| {
                add.borrow_mut().push(format!("open:{tab:?}"))
            })),
            close_tab: Some(Rc::new(move |tab, _, _| {
                close.borrow_mut().push(format!("close:{tab:?}"))
            })),
            ..Default::default()
        });
        let visible = self.motion.as_ref().map_or_else(
            || actual.map_or(self.drawer, |a| a.right),
            |m| m.width.get(),
        );
        let drawer_open = self.motion.as_ref().is_none_or(|m| m.open.get());
        let motion = self.motion.clone();
        let phase = motion
            .as_ref()
            .and_then(|m| m.focus_phase.get())
            .unwrap_or(if maximized { 1. } else { 0. });
        let strip_width = motion
            .as_ref()
            .and_then(|m| m.strip_width.get())
            .unwrap_or(visible);
        let reveal = motion
            .as_ref()
            .and_then(|m| m.strip_reveal.get())
            .unwrap_or(1.);
        let (lane, caption_side) = workspace_caption_layout_phase(width, strip_width, side, phase);
        let strip = render_tab_strip(
            Locale::ZhCn,
            Some(self.selected),
            &self.tabs,
            &[],
            &self.tabs_scroll,
            &self.focus,
            actions,
            &tokens,
            lane.unwrap_or(self.drawer),
        );
        let mut strip = Some(
            div()
                .id("fixture-stripe-bounds")
                .size_full()
                .track_scroll(&self.stripe)
                .child(strip)
                .into_any_element(),
        );
        let upper = super::render(
            Locale::ZhCn,
            width,
            "Example conversation",
            true,
            AgentState::Idle,
            side < 100.,
            caption_side,
            drawer_open,
            phase,
            lane.map(|n| {
                (
                    n * reveal,
                    div()
                        .w(px(n))
                        .h_full()
                        .opacity(reveal)
                        .child(strip.take().unwrap())
                        .into_any_element(),
                )
            }),
            None,
            None,
            None,
            |_, _| {},
            |_, _| {},
            |_, _| {},
            |_, _| {},
            move |w, _| {
                toggle.borrow_mut().push("toggle".into());
                if let Some(m) = &motion {
                    m.open.set(!m.open.get());
                    w.refresh();
                }
            },
            &tokens,
        );
        let body = div()
            .id("fixture-right-body")
            .debug_selector(|| "fixture-right-body".into())
            .w(px(visible))
            .min_w(px(0.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(gpui_kit::rgb(BODY_COLOR))
            .children(strip.map(|s| div().h(px(TOP_BAR_HEIGHT)).flex_none().child(s)))
            .child(
                div()
                    .p(px(16.))
                    .text_color(tokens.text_secondary)
                    .child("Workspace · src"),
            );
        div()
            .id("fixture-frame")
            .size_full()
            .flex()
            .flex_col()
            .track_scroll(&self.rows)
            .child(
                div()
                    .id("fixture-real-title")
                    .debug_selector(|| "fixture-real-title".into())
                    .flex_none()
                    .w_full()
                    .child(upper),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(div().flex_1().h_full().bg(tokens.canvas))
                    .when(visible > 0., |row| row.child(body)),
            )
    }
}

#[gpui_kit::test]
fn dock_titlebar_actual_coordinates_and_actions(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (width, height, drawer) in CASES {
        let log = Rc::new(RefCell::new(Vec::new()));
        let events = log.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let scene = cx.new(|cx| Scene::new(drawer, events, cx));
            Root::new(scene, w, cx)
        });
        v.simulate_resize(size(px(width), px(height)));
        v.run_until_parked();
        v.update(|w, cx| w.draw(cx).clear(cx));
        let bar = v.debug_bounds("fixture-real-title").expect("title");
        let body = v.debug_bounds("fixture-right-body").expect("right content");
        let strip = v.debug_bounds("unified-dock-strip").expect("dock strip");
        let toggle = v.debug_bounds("topbar-drawer-toggle").expect("toggle");
        let tab = v.debug_bounds("dock-hit-Files").expect("files tab");
        let add = v.debug_bounds("dock-add").expect("add");
        let menu = v.debug_bounds("dock-overflow").expect("overflow");
        let upper = v.debug_bounds("titlebar-dock-lane").is_some();
        eprintln!(
            "dock layout {width}x{height} drawer={drawer} in_titlebar={upper} title={bar:?} strip={strip:?} body={body:?} toggle={toggle:?}"
        );
        assert!((bar.bottom() - body.top()).abs() <= px(1.));
        assert!((body.left() - px(width - drawer)).abs() <= px(1.));
        if upper {
            assert!(strip.top() >= bar.top() - px(1.) && strip.bottom() <= bar.bottom() + px(1.));
            assert!(strip.right() <= toggle.left() + px(1.));
            assert!(
                tab.center().y < body.top()
                    && add.center().y < body.top()
                    && menu.center().y < body.top()
            );
        } else {
            assert!(width <= 500.);
            assert!(strip.top() >= bar.bottom() - px(1.));
        }
        // Buttons are actual native GPUI elements, not calls straight into state.
        // In compact windows the active Terminal has already scrolled Files out
        // of the viewport. Use the same overflow path a user can reach.
        if width >= 1000. {
            v.simulate_click(tab.center(), Default::default());
        } else {
            v.simulate_click(menu.center(), Default::default());
            v.run_until_parked();
            v.update(|w, cx| w.draw(cx).clear(cx));
            v.simulate_keystrokes("down enter");
        }
        v.run_until_parked();
        v.update(|w, cx| w.draw(cx).clear(cx));
        assert_eq!(
            &*log.borrow(),
            &["select:Tool(Files)"],
            "tab activation at {width}"
        );
        let x = v.debug_bounds("dock-close-Files").unwrap();
        assert!(
            x.center().x >= strip.left() && x.center().x < add.left(),
            "active Files close must be reachable at {width}: {x:?}"
        );
        v.simulate_click(x.center(), Default::default());
        v.simulate_click(add.center(), Default::default());
        v.simulate_click(toggle.center(), Default::default());
        // A click in the real titlebar gap is not an application command.
        // This is a logical-input test, not a claim about OS window movement.
        if upper && toggle.left() - strip.right() > px(2.) {
            let gap = gpui_kit::point(
                strip.right() + (toggle.left() - strip.right()) * 0.5,
                toggle.center().y,
            );
            v.simulate_click(gap, Default::default());
        }
        assert_eq!(
            &*log.borrow(),
            &[
                "select:Tool(Files)",
                "close:Tool(Files)",
                "open:Home",
                "toggle"
            ],
            "{width}x{height}"
        );
        v.simulate_click(menu.center(), Default::default());
        v.run_until_parked();
        v.update(|w, cx| w.draw(cx).clear(cx));
        v.simulate_keystrokes("down down enter");
        v.run_until_parked();
        assert!(
            log.borrow()
                .get(4)
                .is_some_and(|e| e.starts_with("select:")),
            "overflow menu must activate an actual tab: {:?}",
            log.borrow()
        );
    }
}

fn panel_workspace(width: f32, drawer: f32) -> Rc<RefCell<WorkbenchState>> {
    let mut work = WorkbenchState::new("test", "test");
    work.sidebar_collapsed = width < 1000.;
    work.set_sidebar_width(220.);
    work.open_drawer(WorkDrawerTab::Terminal);
    work.set_drawer_width_for_viewport(drawer, width);
    Rc::new(RefCell::new(work))
}

#[gpui_kit::test]
fn panel_expand_click_uses_workspace_not_window_and_restores_exact_split(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (width, height, drawer) in CASES {
        let model = panel_workspace(width, drawer);
        let anchor = model.borrow().target_pane_layout(width);
        let shared = model.clone();
        let log = Rc::new(RefCell::new(Vec::new()));
        let out = log.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let view = cx.new(|cx| {
                let mut scene = Scene::new(drawer, out, cx);
                scene.workspace = Some(shared);
                scene
            });
            Root::new(view, w, cx)
        });
        v.simulate_resize(size(px(width), px(height)));
        v.run_until_parked();
        v.update(|w, cx| w.draw(cx).clear(cx));
        let toggle = v.debug_bounds("topbar-drawer-toggle").unwrap();
        let start = v.debug_bounds("fixture-right-body").unwrap();
        for focus in [true, false] {
            let b = v
                .debug_bounds("dock-maximize")
                .expect("dedicated work-panel sizing button");
            assert!(b.right() <= toggle.left());
            v.simulate_click(b.center(), Default::default());
            v.run_until_parked();
            v.update(|w, cx| w.draw(cx).clear(cx));
            assert_eq!(model.borrow().drawer_is_maximized(), focus);
            let area = v.debug_bounds("fixture-right-body").unwrap();
            let real = model.borrow().target_pane_layout(width);
            assert_eq!(area.size.width, px(real.right));
            assert_eq!(v.debug_bounds("topbar-drawer-toggle").unwrap(), toggle);
            assert_eq!(
                v.debug_bounds("fixture-real-title").unwrap().size.width,
                px(width)
            );
            assert_eq!(area.bottom(), px(height));
            assert_eq!(area.top(), px(40.));
            if focus {
                assert_eq!(real.column(), 0.);
                assert_eq!(real.right + real.left, width);
                assert!(area.size.width > start.size.width);
            } else {
                assert_eq!(area, start);
                assert_eq!(real.right, anchor.right);
            }
            eprintln!(
                "window {width}x{height}; focus={focus}, left={}, dock={}, canvas_y={:?}, toggle={toggle:?}",
                real.left,
                real.right,
                area.top()
            );
        }
        assert_eq!(&*log.borrow(), &["panel-size", "panel-size"]);
    }
}

#[gpui_kit::test]
fn focus_animation_tracks_drawer_and_caption_at_every_frame_through_a_reversal(
    cx: &mut TestAppContext,
) {
    use crate::motion::{Dock, PaneMotion};
    use std::time::{Duration, Instant};
    cx.update(gpui_kit::init);
    for (width, height, drawer) in CASES {
        let model = panel_workspace(width, drawer);
        let motion = Rc::new(DockMotionFixture::default());
        motion.open.set(true);
        motion.width.set(drawer);
        let shared = model.clone();
        let probe = motion.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let scene = cx.new(|cx| {
                let mut scene = Scene::new(drawer, Default::default(), cx);
                scene.workspace = Some(shared);
                scene.motion = Some(probe);
                scene
            });
            Root::new(scene, w, cx)
        });
        v.simulate_resize(size(px(width), px(height)));
        v.run_until_parked();
        v.update(|w, cx| w.draw(cx).clear(cx));
        let anchor = v.debug_bounds("topbar-drawer-toggle").unwrap();
        let start = Instant::now();
        let mut clock = PaneMotion::default();
        let mut l = Dock::default();
        let mut r = Dock::default();
        let mut interior = 0;
        for step in 0..36 {
            if step == 1 || step == 9 {
                let button = v.debug_bounds("dock-maximize").unwrap().center();
                v.simulate_click(button, Default::default());
            }
            let goal = model.borrow().target_pane_layout(width);
            let frame = clock.sample(
                goal,
                &mut l,
                &mut r,
                start + Duration::from_millis(step * 10),
                step == 0,
            );
            let f = clock.focus_progress();
            if f > 0. && f < 1. {
                interior += 1;
            }
            motion.width.set(frame.right);
            motion.focus_phase.set(Some(f));
            motion.strip_width.set(Some(r.render_width()));
            motion.strip_reveal.set(Some(r.fraction()));
            v.update(|w, cx| {
                w.refresh();
                w.draw(cx).clear(cx);
            });
            let body = v.debug_bounds("fixture-right-body").unwrap();
            assert!((f32::from(body.size.width) - frame.right).abs() < 1.);
            assert_eq!(v.debug_bounds("topbar-drawer-toggle").unwrap(), anchor);
            assert!(v.debug_bounds("dock-maximize").unwrap().right() <= anchor.left());
        }
        assert!(
            interior >= 6,
            "several actual intermediate render sizes required"
        );
        assert!(!clock.focus_transitioning() && !r.moving() && !l.moving());
        assert!((r.width - drawer).abs() < 1.);
    }
}

#[gpui_kit::test]
fn drawer_toggle_hitbox_is_stationary_through_open_close_and_every_sample(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for (width, height, drawer) in [
        (1920., 1080., 720.),
        (1280., 720., 420.),
        (800., 600., 300.),
        (500., 600., 300.),
        (460., 600., 300.),
    ] {
        let motion = Rc::new(DockMotionFixture::default());
        let probe = motion.clone();
        let log = Rc::new(RefCell::new(Vec::new()));
        let events = log.clone();
        let (_, v) = cx.add_window_view(move |w, cx| {
            let scene = cx.new(|cx| {
                let mut scene = Scene::new(drawer, events, cx);
                scene.motion = Some(probe);
                scene
            });
            Root::new(scene, w, cx)
        });
        v.simulate_resize(size(px(width), px(height)));
        v.run_until_parked();
        v.update(|w, cx| w.draw(cx).clear(cx));
        let start = v
            .debug_bounds("topbar-drawer-toggle")
            .expect("visible when closed");
        for opening in [true, false, true, false] {
            // Stay on the exact same pixels for both directions.
            v.simulate_click(start.center(), Default::default());
            assert_eq!(motion.open.get(), opening);
            for step in 0..=16 {
                let fraction = if opening {
                    step as f32 / 16.
                } else {
                    1. - step as f32 / 16.
                };
                motion.width.set(drawer * fraction);
                v.update(|w, cx| {
                    w.refresh();
                    w.draw(cx).clear(cx);
                });
                v.run_until_parked();
                let hit = v.debug_bounds("topbar-drawer-toggle").unwrap();
                assert_eq!(
                    hit, start,
                    "toggle moved at {width}×{height}, fraction {fraction}"
                );
                let search = v.debug_bounds("topbar-search").unwrap();
                assert!(search.right() <= hit.left());
                if let Some(tabs) = v.debug_bounds("titlebar-dock-lane") {
                    assert!(tabs.left() >= search.right() && tabs.right() <= hit.left());
                }
            }
        }
        assert_eq!(log.borrow().as_slice(), ["toggle"; 4]);
        eprintln!(
            "window={width}x{height}; 4 clicks, 68 animation samples, stable hitbox={start:?}"
        );
    }
}

#[cfg(windows)]
#[test]
#[ignore = "opt-in hidden Windows GPU fixture; optional PNG of synthetic data only"]
fn dock_titlebar_native_hidden_gpu_readback() {
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, point};
    let output = Rc::new(RefCell::new(None));
    let report = output.clone();
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move|cx|{
        gpui_kit::init(cx);crate::theme::apply_to_gpui(UiThemeMode::PureWhite,cx);
        let sz=size(px(1280.),px(720.));let refs=Rc::new(RefCell::new(None));let captured=refs.clone();
        let motion=Rc::new(DockMotionFixture::default()); motion.open.set(true); motion.width.set(420.);
        let state=motion.clone();let workspace=panel_workspace(1280.,420.);let fixture_model=workspace.clone();
        let result=cx.open_window(WindowOptions{
            window_bounds:Some(WindowBounds::Windowed(Bounds::new(point(px(0.),px(0.)),sz))),
            show:false,focus:false,..crate::app::window_options()
        },move|w,cx|{
            let view=cx.new(|cx|{let mut scene=Scene::new(420.,Rc::new(RefCell::new(Vec::new())),cx);scene.motion=Some(state);scene.workspace=Some(fixture_model);
                captured.borrow_mut().replace((scene.rows.clone(),scene.stripe.clone(),scene.tabs_scroll.clone()));scene});
            cx.new(|cx|Root::new(view,w,cx))
        });
        let handle=match result{Ok(h)=>h,Err(e)=>{*report.borrow_mut()=Some(Err(e.to_string()));cx.quit();return;}};
        cx.spawn(async move|cx|{
            cx.update_window(handle.into(),|_,w,_|w.resize(sz)).unwrap();
            cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
            let verdict=cx.update_window(handle.into(),|_,w,cx|->Result<(),String>{
                w.draw(cx).clear(cx);w.refresh();w.draw(cx).clear(cx);
                let (rows,strip,tabs)=refs.borrow().clone().ok_or("missing rendered scene")?;
                let bar=rows.bounds_for_item(0).ok_or("title bounds missing")?;
                let body_row=rows.bounds_for_item(1).ok_or("body bounds missing")?;
                let header=strip.bounds_for_item(0).ok_or("strip bounds missing")?;
                let tab=tabs.bounds_for_item(0).ok_or("tab bounds missing")?;
                if (bar.bottom()-body_row.top()).abs()>px(1.)||header.bottom()>body_row.top()+px(1.)||tab.center().y>=body_row.top() {return Err(format!("not one title row: {bar:?}, {body_row:?}, {header:?}, {tab:?}"));}
                let im=w.render_to_image().map_err(|e|e.to_string())?;
                let view=w.viewport_size();let sx=im.width() as f32/f32::from(view.width);let sy=im.height() as f32/f32::from(view.height);
                let x=((f32::from(view.width)-14.)*sx).floor() as u32;let y=((f32::from(body_row.top())+4.)*sy).floor() as u32;
                if x>=im.width()||y>=im.height(){return Err(format!("GPU readback {x},{y} outside {}x{}",im.width(),im.height()));}
                let p=im.get_pixel(x,y).0;
                if (0..3).any(|c|p[c].abs_diff([233,238,246][c])>3){return Err(format!("dock content does not immediately follow the titlebar: {p:?} at {x},{y}"));}
                eprintln!("native hidden titlebar: view={view:?}, raster={}x{}, top={bar:?}, strip={header:?}, tab={tab:?}, body={body_row:?}, content_sample={p:?}", im.width(),im.height());
                // Compare only the glyph: a selected toggle legitimately changes its surrounding tile.
                // Bounds are expressed in native pixels, converting from the verified Win32 DIP slot.
                let icon_box=|buf:&[u8]|{
                    let origin=(f32::from(view.width)-133.)*sx;
                    let mut ext=None::<(u32,u32,u32,u32)>;
                    for y in (13.*sy).floor() as u32..(27.*sy).ceil() as u32 {
                        for x in (origin+5.*sx).floor() as u32..(origin+19.*sx).ceil() as u32 {
                            let i=4*(y as usize*im.width() as usize+x as usize);
                            if buf[i..i+3].iter().all(|c| *c<165) {
                                ext=Some(ext.map_or((x,y,x,y),|(l,t,r,b)|(l.min(x),t.min(y),r.max(x),b.max(y))));
                            }
                        }
                    }
                    ext
                };
                let active=icon_box(im.as_raw()).ok_or("missing open-state toggle icon")?;
                assert!(workspace.borrow_mut().toggle_drawer_maximized());
                motion.width.set(workspace.borrow().target_pane_layout(1280.).right);
                w.refresh();w.draw(cx).clear(cx);w.draw(cx).clear(cx);
                let enlarged=w.render_to_image().map_err(|e|e.to_string())?;
                let probe=(im.width()/2,(80.*sy).ceil() as u32);
                let old=im.get_pixel(probe.0,probe.1).0;
                let expanded=enlarged.get_pixel(probe.0,probe.1).0;
                if old==expanded || (0..3).any(|i|expanded[i].abs_diff([233,238,246][i])>3) {
                    return Err(format!("expanded panel did not take over the previous conversation area: {old:?} -> {expanded:?}"));
                }
                if let Some(path)=std::env::var_os("QUENCH_DOCK_MAXIMIZED_TEST_PNG"){enlarged.save(path).map_err(|e|e.to_string())?;}
                assert!(workspace.borrow_mut().toggle_drawer_maximized());
                motion.open.set(false);motion.width.set(0.);
                w.refresh();w.draw(cx).clear(cx);w.draw(cx).clear(cx);
                let closed=w.render_to_image().map_err(|e|e.to_string())?;
                let inactive=icon_box(closed.as_raw()).ok_or("closed-state toggle icon left its fixed slot")?;
                if [active.0.abs_diff(inactive.0),active.1.abs_diff(inactive.1),active.2.abs_diff(inactive.2),active.3.abs_diff(inactive.3)].into_iter().any(|v|v>1){
                    return Err(format!("toggle glyph drift: {active:?} -> {inactive:?}"));
                }
                eprintln!("native toggle ink bounds: open={active:?}, closed={inactive:?}");
                if let Some(path)=std::env::var_os("QUENCH_DOCK_TITLEBAR_TEST_PNG"){im.save(path).map_err(|e|e.to_string())?;}
                Ok(())
            }).map_err(|e|e.to_string()).and_then(|r|r);
            *report.borrow_mut()=Some(verdict);cx.update(|cx|cx.quit());
        }).detach();
    });
    output
        .borrow_mut()
        .take()
        .expect("GPU probe did not run")
        .expect("hidden titlebar GPU probe failed");
}
