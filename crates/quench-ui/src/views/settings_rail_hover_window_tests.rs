// Exercise the actual settings rail, including its native buttons, nested
// labels/icons and selected/focus styling. No provider, real desktop or I/O.
#[gpui_kit::test]
fn settings_rail_fast_cross_row_sweep_paints_only_live_pointer_and_selection(
    cx: &mut TestAppContext,
) {
    use SettingsTab::{Ai, Instructions, Mcp, Skills, Subagents};
    use gpui_kit::AppContext as _;
    use std::time::Duration;
    const ROWS: [SettingsTab; 5] = [Ai, Instructions, Skills, Mcp, Subagents];

    struct Sweep {
        inputs: SettingsInputs,
        mode: UiThemeMode,
    }
    impl Render for Sweep {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let tokens = ThemeTokens::for_mode(self.mode);
            div()
                .flex()
                .flex_col()
                .w(px(240.))
                .h(px(360.))
                .child(render_settings_rail(
                    Locale::ZhCn,
                    Ai,
                    &ROWS,
                    360.,
                    tokens.workbench_rail(),
                    w.focused(cx),
                    &self.inputs,
                    &Rc::new(SettingsActions::default()),
                    &tokens,
                ))
        }
    }

    cx.update(gpui_kit::init);
    for mode in [UiThemeMode::PureWhite, UiThemeMode::PiDark] {
        let (_, v) = cx.add_window_view(move |w, cx| {
            let view = cx.new(|cx| Sweep {
                inputs: SettingsInputs::new(Locale::ZhCn, w, cx),
                mode,
            });
            Root::new(view, w, cx)
        });
        v.simulate_resize(gpui_kit::size(px(400.), px(440.)));
        v.update(|w, cx| {
            w.activate_window();
            w.draw(cx).clear(cx);
        });
        v.run_until_parked();
        let rows = [
            "settings-rail-hit-Ai",
            "settings-rail-hit-Instructions",
            "settings-rail-hit-Skills",
            "settings-rail-hit-Mcp",
            "settings-rail-hit-Subagents",
        ]
        .map(|id| v.debug_bounds(id).unwrap());
        let colors = ThemeTokens::for_mode(mode);
        let assert_frame = |v: &mut gpui_kit::VisualTestContext, hovered: Option<usize>| {
            v.update(|w, cx| {
                w.draw(cx).clear(cx);
                let quads = w.painted_quads();
                for (idx, row) in rows.iter().enumerate() {
                    // Decorations inside the row are deliberately excluded: we want
                    // the actual whole-button surface, not an icon or the selection bar.
                    let scaled = row.scale(w.scale_factor());
                    let fill = quads.iter().rev().find_map(|q| {
                        let matches_bounds = (q.bounds.size.width.0 - scaled.size.width.0).abs()
                            < 1.5
                            && (q.bounds.size.height.0 - scaled.size.height.0).abs() < 1.5
                            && q.bounds.contains(&scaled.center());
                        matches_bounds
                            .then(|| q.background.as_solid())
                            .flatten()
                            .filter(|c| c.a > 0.)
                    });
                    let expected = if idx == 0 {
                        colors.accent_tint
                    } else if Some(idx) == hovered {
                        colors.tile_hover
                    } else {
                        colors.workbench_rail()
                    };
                    assert_eq!(
                        fill,
                        Some(expected),
                        "{mode:?} {} pointed={hovered:?}",
                        ROWS[idx].label()
                    );
                }
            });
        };
        for reduced in [false, true] {
            v.update(|_, cx| cx.set_reduce_motion(reduced));
            for hz in [60, 120, 144, 240] {
                let dt = Duration::from_secs_f64(1. / f64::from(hz));
                // No 150ms settle between rows. Traverse nonadjacent rows, the
                // selected model, and the row boundaries in both directions.
                for i in [1, 2, 4, 3, 0, 4, 1, 3, 2, 1] {
                    for dy in [1., f32::from(rows[i].size.height) - 1.] {
                        let p = gpui_kit::point(rows[i].left() + px(22.), rows[i].top() + px(dy));
                        v.simulate_mouse_move(p, None, Default::default());
                        v.executor().advance_clock(dt);
                        assert_frame(v, Some(i));
                    }
                }
                // More input samples than display frames must not keep a history
                // of hovered rows, even if no paint occurred between samples.
                for i in [4, 3, 2] {
                    v.simulate_mouse_move(rows[i].center(), None, Default::default());
                }
                assert_frame(v, Some(2));
                v.simulate_mouse_move(gpui_kit::point(px(300.), px(24.)), None, Default::default());
                assert_frame(v, None);
            }
        }
    }
}

// This opt-in diagnostic paints only synthetic local settings; it never sets
// the OS pointer, activates the window, captures the desktop, or writes an image.
#[cfg(target_os = "windows")]
#[test]
#[ignore = "opt-in native Windows GPU readback; no desktop or hardware frame-rate measurement"]
fn settings_rail_native_gpu_pointer_sweep_no_hover_trail() {
    use gpui_kit::{
        AppContext as _, Bounds, MouseMoveEvent, PlatformInput, WindowBounds, WindowOptions, point,
        size,
    };
    use std::{cell::RefCell, rc::Rc};
    struct NativeRail {
        inputs: SettingsInputs,
    }
    impl Render for NativeRail {
        fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let t = ThemeTokens::for_mode(UiThemeMode::PureWhite);
            div().size_full().bg(t.workbench_rail()).child(
                div()
                    .w(px(240.))
                    .h(px(360.))
                    .flex()
                    .flex_col()
                    .child(render_settings_rail(
                        Locale::ZhCn,
                        SettingsTab::Ai,
                        &[
                            SettingsTab::Ai,
                            SettingsTab::Instructions,
                            SettingsTab::Skills,
                            SettingsTab::Mcp,
                            SettingsTab::Subagents,
                        ],
                        360.,
                        t.workbench_rail(),
                        w.focused(cx),
                        &self.inputs,
                        &Rc::new(SettingsActions::default()),
                        &t,
                    )),
            )
        }
    }
    let result = Rc::new(RefCell::new(None));
    let report = result.clone();
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move|cx|{
        gpui_kit::init(cx);
        crate::theme::apply_to_gpui(UiThemeMode::PureWhite,cx);
        let slot=Rc::new(RefCell::new(None)); let save=slot.clone();
        let sz=size(px(400.),px(420.));
        let h=match cx.open_window(WindowOptions{ window_bounds:Some(WindowBounds::Windowed(Bounds::new(point(px(0.),px(0.)),sz))), focus:false, show:false, ..Default::default()},move|w,cx|{
            let v=cx.new(|cx|{
                let inputs=SettingsInputs::new(Locale::ZhCn,w,cx);
                *save.borrow_mut()=Some(inputs.rail_scroll.clone());
                NativeRail{inputs}
            });
            cx.new(|cx|Root::new(v,w,cx))
        }) {Ok(h)=>h,Err(e)=>{*report.borrow_mut()=Some(Err(e.to_string()));cx.quit();return;}};
        cx.spawn(async move|cx|{
            cx.update_window(h.into(),|_,w,_|w.resize(sz)).unwrap();
            // Allow the hidden HWND to realize its requested size before reading GPU pixels.
            // This one-time test warm-up is not an animation clock.
            cx.background_executor().timer(std::time::Duration::from_millis(120)).await;
            let answer=cx.update_window(h.into(),|_,w,cx|->Result<(),String>{

                w.draw(cx).clear(cx);
                w.draw(cx).clear(cx);
                let scroll=slot.borrow().clone().ok_or("missing fixture rail")?;
                let rows=(1..=5).map(|i|scroll.bounds_for_item(i).ok_or_else(||format!("no rail row {i}"))).collect::<Result<Vec<_>,_>>()?;
                let outside=point(px(300.),px(30.));
                let mut frame=|target:Option<usize>|->Result<Vec<[u8;4]>,String>{
                    let pos=target.map_or(outside, |i|rows[i].center());
                    w.dispatch_event(PlatformInput::MouseMove(MouseMoveEvent{position:pos,pressed_button:None,modifiers:Default::default()}),cx);
                    w.draw(cx).clear(cx);
                    w.refresh(); w.draw(cx).clear(cx);
                    let image=w.render_to_image().map_err(|e|e.to_string())?;
                    let sx=image.width() as f32/f32::from(w.viewport_size().width);
                    let sy=image.height() as f32/f32::from(w.viewport_size().height);
                    rows.iter().map(|b|{
                        let x=(f32::from(b.right()-px(10.))*sx).round() as u32;
                        let y=(f32::from(b.center().y)*sy).round() as u32;
                        if x>=image.width() || y>=image.height(){return Err(format!("sample outside fixture raster at {x},{y}"));}
                        Ok(image.get_pixel(x,y).0)
                    }).collect()
                };
                let baseline=frame(None)?;
                let diff=|a:[u8;4],b:[u8;4]|->u8{(0..3).map(|c|a[c].abs_diff(b[c])).max().unwrap_or(0)};
                for t in [Some(1),Some(2),Some(4),Some(3),Some(0),Some(1),None] {
                    let now=frame(t)?;
                    for i in 0..rows.len(){
                        let d=diff(now[i],baseline[i]);
                        if Some(i)==t && i!=0 {
                            if d<3{return Err(format!("row {i} did not visibly highlight at {t:?} (pixel delta {d}); baseline={baseline:?} now={now:?}"));}
                        } else if d>1{
                            return Err(format!("row {i} left a trail at {t:?} (pixel delta {d}); baseline={baseline:?} now={now:?}"));
                        }
                    }
                }
                Ok(())
            }).map_err(|e|e.to_string()).and_then(|x|x);
            *report.borrow_mut()=Some(answer);
            cx.update(|cx|cx.quit());
        }).detach();
    });
    result
        .borrow_mut()
        .take()
        .expect("native probe returned no verdict")
        .expect("settings rail raster mismatch");
}
