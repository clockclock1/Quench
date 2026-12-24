//! Manual component gallery: native controls, invented data, no provider or session store.
use super::*;
use crate::motion::{ApprovalDisplay, ApprovalFrame, ApprovalScope};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{Bounds, WindowBounds, WindowOptions, point, size};
use std::{cell::Cell, path::PathBuf, sync::Arc, time::Duration};
struct Sample {
    mode: UiThemeMode,
    question: Entity<AskChoiceDock>,
    approval: ApprovalFrame,
    reason: Entity<InputState>,
}
impl Render for Sample {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = ThemeTokens::for_mode(self.mode);
        let eyebrow = |num: &str, name: &str| {
            div()
                .px(px(16.))
                .pb(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.accent)
                        .child(num.to_owned()),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(t.text_secondary)
                        .child(name.to_owned()),
                )
        };
        let approval = crate::views::approval::render(
            Locale::ZhCn,
            &self.approval.request,
            self.reason.clone(),
            &self.approval,
            |_, _| {},
            |_, _| {},
            |_, _| {},
            |_, _| {},
            |_, _, _, _| {},
            &t,
            cx.theme(),
        );
        div()
            .size_full()
            .bg(t.canvas)
            .text_color(t.text_primary)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(52.))
                    .w_full()
                    .px(px(30.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(t.border_subtle)
                    .child(Icons::brand(19., t.accent))
                    .child(
                        div()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("Quench"),
                    )
                    .child(div().w(px(1.)).h(px(12.)).bg(t.border))
                    .child(
                        div()
                            .text_color(t.text_secondary)
                            .text_size(px(13.))
                            .child("交互预览"),
                    ),
            )
            .child(
                div()
                    .px(px(36.))
                    .pt(px(27.))
                    .pb(px(17.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(24.))
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("从选择方向，到审阅变更"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(t.text_secondary)
                            .child("两个独立示例 · 所有内容均为演示数据"),
                    ),
            )
            .child(
                div()
                    .px(px(18.))
                    .flex()
                    .w_full()
                    .items_start()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(eyebrow("01", "提问卡"))
                            .child(self.question.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(eyebrow("02", "审批卡"))
                            .child(approval),
                    ),
            )
    }
}

#[test]
#[ignore = "opt-in native Windows screenshot; writes only synthetic samples to the requested output folder"]
fn capture_native_ai_interaction_cards() {
    let output = PathBuf::from(
        std::env::var_os("QUENCH_CARD_PREVIEW").expect("set a preview output directory"),
    );
    std::fs::create_dir_all(&output).unwrap();
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move|cx|{
        gpui_kit::init(cx);cx.set_reduce_motion(true);
        let mut handles=Vec::new();
        for (name,mode) in [("quench-interaction-v2-light",UiThemeMode::PureWhite),("quench-interaction-v2-dark",UiThemeMode::PiDark)]{
            let sz=size(px(1120.),px(640.));
            let question_slot=Rc::new(std::cell::RefCell::new(None));
            let slot=question_slot.clone();
            let h=cx.open_window(WindowOptions{window_bounds:Some(WindowBounds::Windowed(Bounds::new(point(px(0.),px(0.)),sz))),focus:false,show:false,..Default::default()},move|w,cx|{
                let question=cx.new(|cx|AskChoiceDock::new(ActiveAskForm{call_id:"fixture-q".into(),header:"选择发布范围".into(),questions:vec![
                    quench_core::AskQuestion{question:"这次先交付哪个版本？".into(),options:vec!["小范围试用，先验证关键流程".into(),"完整版本，包含全部示例".into()],multi_select:false}
                ]},Rc::new(move |_|(Locale::ZhCn,ThemeTokens::for_mode(mode))),Rc::new(|_,_|false),w,cx));
                question.update(cx,|q,cx|q.pick(0,0,w,cx));
                *slot.borrow_mut()=Some(question.clone());
                let request=quench_core::ApprovalRequest{turn_id:1,call_id:"fixture-review".into(),kind:quench_core::ApprovalKind::Diff{
                    tool_name:"edit_file".into(),preview:quench_core::DiffPreview{
                        display_path:"demo/settings.toml".into(),unified_diff:"--- a/demo/settings.toml\n+++ b/demo/settings.toml\n@@ -1,3 +1,4 @@\n [preview]\n-scope = \"all\"\n+scope = \"pilot\"\n+sample = true\n policy = \"review\"\n".into(),additions:2,deletions:1,base_sha256:None
                    }}};
                let approval=ApprovalFrame{scope:ApprovalScope{session:quench_core::SessionId::new("preview").unwrap(),turn:1,call:"fixture-review".into()},
                    request:Arc::new(request),natural_height:Rc::new(Cell::new(0.)),display:Rc::new(ApprovalDisplay::default()),visible:1.,interactive:true,moving:false};
                let reason=cx.new(|cx|InputState::new(w,cx));
                reason.update(cx,|r,cx|r.set_placeholder("拒绝原因（可选）",w,cx));
                let v=cx.new(|_|Sample{mode,question,approval,reason});cx.new(|cx|gpui_kit::base::Root::new(v,w,cx))
            }).unwrap();cx.update_window(h.into(),|_,w,_|w.resize(sz)).unwrap();
            let q=question_slot.borrow_mut().take().unwrap();
            handles.push((name,mode,h,q));
        }
        cx.spawn(async move|cx|{
            for(name,mode,h,q)in handles{
                cx.update(|cx|{cx.set_reduce_motion(true);crate::theme::apply_to_gpui(mode,cx);});
                cx.background_executor().timer(Duration::from_millis(220)).await;
                let img=cx.update_window(h.into(),|_,w,cx|{w.refresh();w.draw(cx).clear(cx);w.draw(cx).clear(cx);w.render_to_image().unwrap()}).unwrap();
                assert!(img.width()>=1120 && img.height()>=640);img.save(output.join(format!("{name}.png"))).unwrap();
                let result=cx.update_window(h.into(),|_,w,cx| card_focus_probe(w,cx,&q,mode,&output)).unwrap();
                if let Err(reason)=result {cx.update(|cx|cx.quit());panic!("{reason}");}
                if mode==UiThemeMode::PureWhite {
                    // Hidden fixture: feed native GPUI frames, not a fabricated drawing.
                    cx.update(|cx|cx.set_reduce_motion(false));
                    cx.update_window(h.into(),|_,w,cx| {w.refresh();w.draw(cx).clear(cx);}).unwrap();
                    cx.background_executor().timer(Duration::from_millis(240)).await;
                    let first=cx.update_window(h.into(),|_,w,cx| {w.refresh();w.draw(cx).clear(cx);q.update(cx,|q,cx|q.pick(0,1,w,cx));w.draw(cx).clear(cx);w.render_to_image().unwrap()}).unwrap();
                    let mut frames=vec![first];
                    for delay in [25,140] {
                        cx.background_executor().timer(Duration::from_millis(delay)).await;
                        let image=cx.update_window(h.into(),|_,w,cx|{w.refresh();w.draw(cx).clear(cx);w.render_to_image().unwrap()}).unwrap();
                        frames.push(image);
                    }
                    let mut pixels=Vec::new();
                    for (index,image) in frames.into_iter().enumerate(){
                        // Ignore the independent approval input/caret at the right.
                        let (width,height)=image.dimensions();
                        let part=image.pixels().enumerate().filter(|(i,_)|i%(width as usize)<width as usize/2 && i/(width as usize)>height as usize/4 && i/(width as usize)<height as usize*4/5).map(|(_,p)|p.0).collect::<Vec<_>>();
                        pixels.push(part);
                        image.save(output.join(format!("question-selection-{index}.png"))).unwrap();
                    }
                    cx.update_window(h.into(),|_,w,cx|{q.update(cx,|d,cx|{d.expanded=false;cx.notify();});w.draw(cx).clear(cx);}).unwrap();
                    cx.background_executor().timer(Duration::from_millis(200)).await;
                    let folded=cx.update_window(h.into(),|_,w,cx|{w.refresh();w.draw(cx).clear(cx);w.render_to_image().unwrap()}).unwrap();
                    folded.save(output.join("question-collapsed.png")).unwrap();
                    for pair in pixels.windows(2){let changes=pair[0].iter().zip(&pair[1]).filter(|(a,b)|a!=b).count(); eprintln!("Native selection: {changes} changed pixels");if changes<=8 {cx.update(|cx|cx.quit());panic!("native selection did not visibly change");}}

                }
            }
            cx.update(|cx|cx.quit());
        }).detach();
    });
}

/// Send native input through the real gallery rows; no accessibility mocks or desktop capture.
fn card_focus_probe(
    w: &mut Window,
    cx: &mut App,
    q: &Entity<AskChoiceDock>,
    mode: UiThemeMode,
    output: &std::path::Path,
) -> Result<(), String> {
    use gpui_kit::{
        KeyDownEvent, Keystroke, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput,
    };
    // Recorded by the option's own no-paint canvas during real native prepaint;
    // no hard-coded click coordinates that drift when density/layout changes.
    let row_bounds = q.read(cx).native_probe_rows.clone();
    let first = *row_bounds
        .borrow()
        .get(&(0, 0))
        .ok_or("missing first option bounds")?;
    let second = *row_bounds
        .borrow()
        .get(&(0, 1))
        .ok_or("missing second option bounds")?;
    // The prepaint canvas sits inside the one-pixel border on both sides.
    if first.origin.y + first.size.height > second.origin.y || first.size.height < px(34.) {
        return Err(format!(
            "invalid compact native rows: {first:?}; {second:?}"
        ));
    }
    let row = second.center();
    let outside = point(first.origin.x - px(8.), first.origin.y - px(10.));
    let mut edges = Vec::new();
    let mut fills = Vec::new();
    let label = if mode == UiThemeMode::PiDark {
        "dark"
    } else {
        "light"
    };
    for stage in [
        "idle",
        "hover",
        "down",
        "selected",
        "keyboard",
        "pointer-return",
    ] {
        let _ = match stage {
            "idle" | "pointer-return" | "hover" => w.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: if stage == "hover" { row } else { outside },
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                cx,
            ),
            "down" => w.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    position: row,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            ),
            "selected" => w.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    position: row,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                cx,
            ),
            _ => w.dispatch_event(
                PlatformInput::KeyDown(KeyDownEvent {
                    keystroke: Keystroke::parse("shift-tab").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            ),
        };
        w.refresh();
        w.draw(cx).clear(cx);
        w.draw(cx).clear(cx);
        let image = w.render_to_image().map_err(|e| e.to_string())?;
        let scale = image.width() as f32 / f32::from(w.viewport_size().width);
        let at = |x: f32, y: f32| {
            image
                .get_pixel((x * scale).round() as u32, (y * scale).round() as u32)
                .0
        };
        // Sample a small strip straddling the actual left border (canvas may be
        // positioned just inside the reserved one-pixel border).
        let contrast = |b: Bounds<gpui_kit::Pixels>| {
            let x = f32::from(b.origin.x);
            let y = f32::from(b.center().y);
            let fill = at(x + 5., y);
            [-1., 0., 1.]
                .into_iter()
                .map(|dx| {
                    let edge = at(x + dx, y);
                    (0..3)
                        .map(|k| edge[k].abs_diff(fill[k]) as u16)
                        .sum::<u16>()
                })
                .max()
                .unwrap_or(0)
        };
        edges.push((contrast(first), contrast(second)));
        fills.push(at(
            f32::from(second.origin.x) + 5.,
            f32::from(second.center().y),
        ));
        if matches!(stage, "hover" | "keyboard" | "selected") {
            image
                .save(output.join(format!("option-{label}-{stage}.png")))
                .map_err(|e| e.to_string())?;
        }
        if w.last_input_was_keyboard() != (stage == "keyboard") {
            return Err(format!("unexpected modality {stage}"));
        }
    }
    if q.read(cx).choices[0].len() != 1
        || q.read(cx).choices[0][0] != q.read(cx).form.questions[0].options[1]
    {
        return Err("native click did not select exactly the second option".into());
    }
    eprintln!("{label}: option-edge distances {edges:?} fills {fills:?}");
    if edges
        .iter()
        .enumerate()
        .any(|(i, (a, b))| i != 4 && (*a >= 28 || *b >= 28))
        || edges[4].0 < edges[3].0.saturating_add(25)
        || fills[0] == fills[1]
    {
        return Err(format!(
            "pointer/keyboard distinction failed: {edges:?}, {fills:?}"
        ));
    }
    q.update(cx, |d, cx| d.pick(0, 0, w, cx));
    Ok(())
}
