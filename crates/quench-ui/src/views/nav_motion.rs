//! Navigation indicators have stable identities and consume no layout space.
use gpui_kit::{
    App, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    SharedString, Styled as _, Window, div, px,
};

#[derive(IntoElement)]
pub(super) struct RowMark {
    pub key: SharedString,
    pub selected: bool,
    pub color: Hsla,
    pub center_y: f32,
}

fn sample(key: ElementId, target: f32, window: &mut Window, cx: &mut App) -> f32 {
    if cx.reduce_motion() {
        return target;
    }
    gpui_kit::base::motion::transition(
        (key, "nav-position"),
        target,
        crate::motion::focus_transition().ease(crate::motion::ease_out()),
        window,
        cx,
    )
}

impl RenderOnce for RowMark {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = sample(
            self.key.into(),
            if self.selected { 1. } else { 0. },
            window,
            cx,
        );
        let height = 14. * t;
        div()
            .absolute()
            .left(px(0.))
            .top(px(self.center_y - height * 0.5))
            .w(px(2.5))
            .h(px(height))
            .rounded_r_full()
            .bg(self.color.opacity(t))
    }
}

/// Navigation hover follows GPUI's live hit test, not per-row animation state.
/// A pointer can cross many rows in one redraw. Exit tweens would keep every
/// departed row highlighted; an instantaneous hit-test paint has no trail and
/// requires no timer, notify, or extra animation frame. Selection motion remains
/// separate in RowMark, and keyboard focus remains modality-aware.
#[derive(IntoElement)]
pub(super) struct HoverFill {
    pub button: gpui_kit::component::button::Button,
    pub idle: Hsla,
    pub hover: Hsla,
}
impl RenderOnce for HoverFill {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        use super::controls::FocusVisibleButton as _;
        use gpui_kit::component::button::{ButtonCustomVariant, ButtonVariants as _};
        let clear = self.idle.opacity(0.);
        let hovered = self.hover;
        // GPUI Button uses the instance background on several inner layers.
        // Keep those transparent so the native row style is the sole painter.
        div()
            .flex_none()
            .w_full()
            .rounded(px(10.))
            .bg(self.idle)
            .hover(move |surface| surface.bg(hovered))
            .child(
                self.button
                    .custom(ButtonCustomVariant::new(cx).hover(clear).active(clear))
                    .bg(clear)
                    .keyboard_focus_ring(),
            )
    }
}
