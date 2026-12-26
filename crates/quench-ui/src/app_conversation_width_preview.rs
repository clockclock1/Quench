//! Production lane/composer/choice-card integration with synthetic panes and text only.
//! Tests don't create a QuenchApp (which would start an actual desktop data bridge).
use super::*;
use crate::state::ActiveAskForm;
use gpui_kit::base::slider::SliderState;
use gpui_kit::{Bounds, TestAppContext, point, size};
use quench_core::settings::AppSettings;
use std::cell::RefCell;

#[derive(Clone, Copy)]
struct Scene {
    left: f32,
    right: f32,
    reading: f32,
    theme: UiThemeMode,
}

struct Host {
    scene: Scene,
    textarea: Entity<TextareaState>,
    model_search: Entity<InputState>,
    reasoning: Entity<SliderState>,
    ask: Entity<ask_card::AskChoiceDock>,
    ask_tokens: Rc<RefCell<ThemeTokens>>,
    settings: AppSettings,
    focus: FocusHandle,
}

impl Host {
    fn new(scene: Scene, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let ask_tokens = Rc::new(RefCell::new(ThemeTokens::for_mode(scene.theme)));
        let presentation = ask_tokens.clone();
        let ask = cx.new(|cx| {
            ask_card::AskChoiceDock::new(
                ActiveAskForm {
                    call_id: "fixture-choice".into(),
                    header: "Confirm implementation".into(),
                    questions: vec![quench_core::AskQuestion {
                        question: "Which arrangement should we use?".into(),
                        options: vec![
                            "Recommended compact layout".into(),
                            "Keep the existing arrangement".into(),
                            "Use a wider layout".into(),
                            "Review more alternatives".into(),
                        ],
                        multi_select: false,
                    }],
                },
                Rc::new(move |_| (Locale::En, presentation.borrow().clone())),
                Rc::new(|_, _| true),
                w,
                cx,
            )
        });
        let textarea = cx.new(|cx| {
            let mut editor = TextareaState::new(w, cx);
            editor.set_value("Continue with the selected arrangement.", w, cx);
            editor
        });
        let model_search = cx.new(|cx| InputState::new(w, cx));
        let reasoning = cx.new(|_| SliderState::new().min(0.).max(3.).step(1.));
        Self {
            scene,
            textarea,
            model_search,
            reasoning,
            ask,
            ask_tokens,
            settings: serde_json::from_value(serde_json::json!({
                "active_profile_id":"fixture",
                "profiles":[{"id":"fixture","name":"Demo","model":"fixture-model","available_models":["fixture-model"],"api_base":"http://localhost/v1","api_key":""}]
            })).unwrap(),
            focus: cx.focus_handle(),
        }
    }
}

impl Render for Host {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = w.viewport_size();
        let width = f32::from(viewport.width);
        let height = f32::from(viewport.height);
        let layout = crate::motion::Layout::fit(width, self.scene.left, self.scene.right);
        let mut tokens = ThemeTokens::for_mode(self.scene.theme);
        tokens.reading_width = self.scene.reading;
        tokens.column_width = layout.column();
        self.ask_tokens.replace(tokens.clone());
        let draft = self.textarea.read(cx).value().to_string();
        let focus = self.focus.clone();
        let props = ComposerProps {
            locale: Locale::En,
            textarea: self.textarea.clone(),
            draft_text: &draft,
            busy: false,
            session_preview_pending: false,
            selections_locked: false,
            permission_selection_locked: false,
            model_selection_locked: false,
            execution_save_pending: false,
            focused: false,
            viewport_height: height,
            viewport_width: width,
            model_name: "fixture-model",
            needs_model_setup: false,
            settings: &self.settings,
            agent_mode: AgentMode::Agent,
            permission_mode: PermissionMode::Ask,
            thinking_level: ThinkingLevel::Off,
            mode_menu_open: false,
            permission_menu_open: false,
            model_menu_open: false,
            model_search_input: self.model_search.clone(),
            model_query: "",
            model_highlight: None,
            model_scroll: Default::default(),
            reasoning_slider: self.reasoning.clone(),
            reasoning_preview: 0,
            reasoning_focus: focus.clone(),
            model_source: None,
            model_recents: &[],
            model_save_pending: false,
            refreshing_models: false,
            model_picker_focus: focus.clone(),
            mode_picker_focus: focus.clone(),
            mode_row_focus: std::array::from_fn(|_| cx.focus_handle()),
            permission_picker_focus: focus,
            permission_row_focus: std::array::from_fn(|_| cx.focus_handle()),
            image_bytes: 0,
            image_preview_url: None,
            attachments: &[],
            image_count: 0,
            queued_prompts: &[],
            pending_supplements: &[],
            mention_query: None,
            mention_candidates: &[],
            mention_selected: 0,
            slash_selected: 0,
            show_context_pill: false,
            context_ratio: 0.,
            context_compaction_policy: quench_core::compaction::ContextCompactionPolicy::Fixed {
                threshold: 0.85,
            },
            retrying: None,
            completion_dismissed: true,
            compact_toolbar: crate::theme::conversation_content_width(
                tokens.column_width,
                tokens.reading_width,
            ) < super::COMPOSER_COMPACT_WIDTH,
            voice_enabled: true,
            voice_recording: false,
            voice_transcribing: false,
            send_epoch: 0,
        };
        let conversation = div()
            .debug_selector(|| "width-fixture-chat".into())
            .w(px(layout.column()))
            .h_full()
            .min_w_0()
            .flex_none()
            .flex()
            .flex_col()
            .child(div()
                .w_full()
                .min_w_0()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                // The production Timeline scroller reserves the same outer gutter.
                .px(px(crate::theme::CHAT_SCROLL_GUTTER))
                .child(crate::views::timeline::centered_row(
                    &tokens, 0, px(14.), px(6.),
                    div().w_full().flex().flex_col().gap(px(8.))
                        .child(div().w_full().rounded(px(12.)).px(px(14.)).py(px(10.))
                            .bg(tokens.user_bubble)
                            .child("Review the compact layout and confirm the arrangement."))
                        .child(div().text_size(px(18.)).font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("Implementation choices"))
                        .child(div().whitespace_normal().child("The chat and composer use the same adaptive reading column. Choose an arrangement below."))
                        .child(div().w_full().h(px(1.)).bg(tokens.border)),
                )))
            .child(self.ask.clone())
            .child(crate::views::composer::render(
                props, ComposerActions::default(), &tokens, w, cx,
            ));
        // The dock labels are placeholders, but their sampled dimensions use production Layout.
        let side = |label: &'static str, width: f32| {
            div()
                .w(px(width))
                .h_full()
                .min_w_0()
                .flex_none()
                .bg(tokens.sidebar)
                .border_1()
                .border_color(tokens.border_subtle)
                .p(px(14.))
                .overflow_hidden()
                .child(label)
        };
        div()
            .size_full()
            .bg(tokens.canvas)
            .text_color(tokens.text_primary)
            .flex()
            .items_start()
            .children((!layout.overlay && layout.left > 0.).then(|| side("Sessions", layout.left)))
            .child(conversation)
            .children(
                (!layout.overlay && layout.right > 0.).then(|| side("Workspace", layout.right)),
            )
    }
}

const CASES: [(f32, f32, f32, f32, f32); 9] = [
    (1338., 730., 240., 0., 760.),
    (1338., 730., 240., 0., 1150.),
    (1338., 730., 0., 0., 1400.),
    (1338., 730., 240., 380., 760.),
    (900., 730., 240., 300., 900.),
    (1600., 730., 240., 0., 1400.),
    (1180., 730., 240., 340., 1150.),
    (520., 730., 0., 0., 760.),
    (320., 730., 0., 0., 760.),
];

#[gpui_kit::test]
fn chat_composer_ask_edges_match_during_narrow_wide_and_dock_resize(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| cx.set_reduce_motion(true));
    let slot = Rc::new(RefCell::new(None));
    let found = slot.clone();
    let (_, v) = cx.add_window_view(move |w, cx| {
        let host = cx.new(|cx| {
            Host::new(
                Scene {
                    left: 0.,
                    right: 0.,
                    reading: 760.,
                    theme: UiThemeMode::PiDark,
                },
                w,
                cx,
            )
        });
        found.replace(Some(host.clone()));
        gpui_kit::base::Root::new(host, w, cx)
    });
    let host = slot.take().unwrap();
    for (width, height, left, right, reading) in CASES.into_iter().chain(CASES.into_iter().rev()) {
        v.simulate_resize(size(px(width), px(height)));
        host.update(v, |h, cx| {
            h.scene = Scene {
                left,
                right,
                reading,
                theme: UiThemeMode::PiDark,
            };
            h.ask.update(cx, |_, cx| cx.notify());
            cx.notify();
        });
        v.update(|w, cx| {
            w.draw(cx).clear(cx);
            w.draw(cx).clear(cx);
        });
        let chat = v.debug_bounds("width-fixture-chat").unwrap();
        let timeline = v.debug_bounds("timeline-content-column-0").unwrap();
        let composer = v.debug_bounds("chat-composer-capsule").unwrap();
        let ask = v.debug_bounds("ask-tool-card").unwrap();
        for b in [composer, ask] {
            assert!(
                (f32::from(b.origin.x) - f32::from(timeline.origin.x)).abs() < 0.6,
                "left mismatch {width} left={left} right={right} reading={reading}: {timeline:?} vs {b:?}"
            );
            assert!(
                (f32::from(b.size.width) - f32::from(timeline.size.width)).abs() < 0.6,
                "right mismatch {width} left={left} right={right}: {timeline:?} vs {b:?}"
            );
        }
        let expected =
            crate::theme::conversation_content_width(f32::from(chat.size.width), reading);
        assert!((f32::from(composer.size.width) - expected).abs() < 0.6);
        assert!(f32::from(composer.origin.x) >= f32::from(chat.origin.x));
        assert!(
            f32::from(composer.origin.x + composer.size.width)
                <= f32::from(chat.origin.x + chat.size.width) + 0.6
        );
        assert!(ask.origin.y + ask.size.height <= composer.origin.y);
        assert!(composer.origin.y + composer.size.height <= px(height));
        eprintln!(
            "{width}x{height}, dock {left}/{right}, reading {reading}: content [{},{}], ask height={}, composer height={}",
            f32::from(composer.origin.x),
            f32::from(composer.origin.x + composer.size.width),
            f32::from(ask.size.height),
            f32::from(composer.size.height)
        );
    }
}

#[cfg(windows)]
#[test]
#[ignore = "native hidden synthetic conversation capture; explicit output directory only"]
fn capture_native_adaptive_conversation() {
    use gpui_kit::{WindowBounds, WindowOptions};
    let out =
        PathBuf::from(std::env::var_os("QUENCH_CONVERSATION_CAPTURE").expect("output directory"));
    std::fs::create_dir_all(&out).unwrap();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            crate::theme::apply_to_gpui(UiThemeMode::PiDark, cx);
            let scene = Scene {
                left: 240.,
                right: 0.,
                reading: 760.,
                theme: UiThemeMode::PiDark,
            };
            let slot = Rc::new(RefCell::new(None));
            let found = slot.clone();
            let h = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(-10000.), px(-10000.)),
                            size(px(1338.), px(730.)),
                        ))),
                        focus: false,
                        show: false,
                        ..Default::default()
                    },
                    move |w, cx| {
                        let host = cx.new(|cx| Host::new(scene, w, cx));
                        found.replace(Some(host.clone()));
                        cx.new(|cx| gpui_kit::base::Root::new(host, w, cx))
                    },
                )
                .unwrap();
            let host = slot.take().unwrap();
            cx.spawn(async move |cx| {
                for (name, (width, height, left, right, reading)) in [
                    "1338",
                    "1338-wide-reading",
                    "1338-full-chat",
                    "1338-drawer",
                    "900-drawer",
                    "1600",
                    "1180-drawer",
                    "520",
                    "320",
                ]
                .into_iter()
                .zip(CASES)
                {
                    cx.update_window(h.into(), |_, w, cx| {
                        w.resize(size(px(width), px(height)));
                        host.update(cx, |h, cx| {
                            h.scene = Scene {
                                left,
                                right,
                                reading,
                                theme: UiThemeMode::PiDark,
                            };
                            h.ask.update(cx, |_, cx| cx.notify());
                            cx.notify();
                        });
                    })
                    .unwrap();
                    cx.background_executor()
                        .timer(Duration::from_millis(170))
                        .await;
                    let image = cx
                        .update_window(h.into(), |_, w, cx| {
                            for _ in 0..3 {
                                w.draw(cx).clear(cx);
                            }
                            w.render_to_image().unwrap()
                        })
                        .unwrap();
                    assert!(
                        image.pixels().any(|p| p != image.get_pixel(0, 0)),
                        "blank capture"
                    );
                    image
                        .save(out.join(format!("conversation-{name}.png")))
                        .unwrap();
                }
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
}
