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
        for (name,mode) in [("quench-cards-light",UiThemeMode::PureWhite),("quench-cards-dark",UiThemeMode::PiDark)]{
            let sz=size(px(1120.),px(640.));
            let h=cx.open_window(WindowOptions{window_bounds:Some(WindowBounds::Windowed(Bounds::new(point(px(0.),px(0.)),sz))),focus:false,show:false,..Default::default()},move|w,cx|{
                let question=cx.new(|cx|AskChoiceDock::new(ActiveAskForm{call_id:"fixture-q".into(),header:"选择发布范围".into(),questions:vec![
                    quench_core::AskQuestion{question:"这次先交付哪个版本？".into(),options:vec!["小范围试用，先验证关键流程".into(),"完整版本，包含全部示例".into()],multi_select:false}
                ]},Rc::new(move |_|(Locale::ZhCn,ThemeTokens::for_mode(mode))),Rc::new(|_,_|false),w,cx));
                question.update(cx,|q,cx|q.pick(0,0,w,cx));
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
            handles.push((name,mode,h));
        }
        cx.spawn(async move|cx|{
            for(name,mode,h)in handles{
                cx.update(|cx|crate::theme::apply_to_gpui(mode,cx));
                cx.background_executor().timer(Duration::from_millis(220)).await;
                let img=cx.update_window(h.into(),|_,w,cx|{w.refresh();w.draw(cx).clear(cx);w.draw(cx).clear(cx);w.render_to_image().unwrap()}).unwrap();
                assert!(img.width()>=1120 && img.height()>=640);img.save(output.join(format!("{name}.png"))).unwrap();
            }
            cx.update(|cx|cx.quit());
        }).detach();
    });
}
