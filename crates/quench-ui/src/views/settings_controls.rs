//! Settings controls use GPUI semantics and local, interruption-safe visual motion.

use std::{rc::Rc, time::Duration};

use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::base::{LogicalStyledExt as _, Switch, SwitchTrack};
use gpui_kit::component::{ActiveTheme as _, ThemeStyled as _};
use gpui_kit::{
    App, ElementId, Hsla, IntoElement, ParentElement as _, RenderOnce, Rgba, SharedString,
    Styled as _, Window, div, px,
};

type Change = Rc<dyn Fn(&bool, &mut Window, &mut App)>;

/// The native base owns keyboard, focus and checked/disabled accessibility semantics.
/// The displayed thumb position and track color share one transition sampled on GPUI frames.
#[derive(IntoElement)]
pub(super) struct AnimatedSwitch {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    on_change: Option<Change>,
}

impl AnimatedSwitch {
    pub(super) fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            label: SharedString::default(),
            checked: false,
            disabled: false,
            on_change: None,
        }
    }

    pub(super) fn accessibility_label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = label.into();
        self
    }

    pub(super) fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub(super) fn on_change(
        mut self,
        on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_change = Some(Rc::new(on_change));
        self
    }
}

impl RenderOnce for AnimatedSwitch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let progress = transition(
            (self.id.clone(), "settings-switch"),
            if self.checked { 1.0_f32 } else { 0.0 },
            Transition::new(Duration::from_millis(crate::motion::FAST_MS))
                .ease(crate::motion::ease_out()),
            window,
            cx,
        );
        let focus = window
            .use_keyed_state((self.id.clone(), "focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focused = focus.is_focused(window) && !self.disabled;
        let colors = &cx.theme().tokens;
        let clear = cx.theme().transparent;
        let color = switch_fill(*colors.switch, *colors.primary, progress);
        let track = SwitchTrack::new((self.id.clone(), "track"))
            .checked(self.checked)
            .disabled(self.disabled)
            .relative()
            .w(px(36.))
            .h(px(20.))
            .flex_shrink_0()
            .rounded(px(10.))
            .border_1()
            .border_color(clear)
            .bg(if self.disabled {
                color.opacity(0.5)
            } else {
                color
            })
            .child(
                div()
                    .absolute()
                    .inset_s(px(1. + 16. * progress), cx)
                    .top(px(1.))
                    .size(px(16.))
                    .rounded(px(8.))
                    .bg(colors.switch_thumb),
            );
        let track = if focused {
            track.focus_ring_style(window, cx)
        } else {
            track
        };
        let mut switch = Switch::new(self.id)
            .track_focus(&focus)
            .tab_stop(true)
            .checked(self.checked)
            .disabled(self.disabled)
            .accessibility_label(self.label)
            .child(track);
        if let Some(callback) = self.on_change {
            switch = switch.on_change(move |next, _, window, cx| callback(&next, window, cx));
        }
        switch
    }
}

// Blend in RGB instead of rotating through unrelated hues between theme colors.
fn switch_fill(from: Hsla, to: Hsla, p: f32) -> Hsla {
    if p <= 0. || p >= 1. {
        return if p <= 0. { from } else { to };
    }
    let (a, b): (Rgba, Rgba) = (from.into(), to.into());
    let blend = |from: f32, to: f32| crate::motion::lerp(from, to, p);
    Rgba {
        r: blend(a.r, b.r),
        g: blend(a.g, b.g),
        b: blend(a.b, b.b),
        a: blend(a.a, b.a),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_palette_has_exact_endpoints_and_a_neutral_rgb_blend() {
        let from: Hsla = gpui_kit::rgb(0xff0000).into();
        let to: Hsla = gpui_kit::rgb(0x0000ff).into();
        assert_eq!(switch_fill(from, to, 0.), from);
        assert_eq!(switch_fill(from, to, 1.), to);
        let half: Rgba = switch_fill(from, to, 0.5).into();
        assert!((half.r - 0.5).abs() < 0.01);
        assert!(half.g < 0.01);
        assert!((half.b - 0.5).abs() < 0.01);
    }
}
