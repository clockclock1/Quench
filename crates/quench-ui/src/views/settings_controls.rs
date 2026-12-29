//! Settings controls use GPUI semantics and local, interruption-safe visual motion.

use std::{rc::Rc, time::Duration};

use crate::theme::{ACTION_TARGET_PX, ITEM_RADIUS, TEXT_MICRO_PX, TEXT_UI_PX, ThemeTokens};
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::base::slider::{SliderIndicator, SliderState, SliderThumb, SliderTrack};
use gpui_kit::base::{LogicalStyledExt as _, Switch, SwitchTrack};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, ThemeStyled as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Div, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, RenderOnce, Rgba, SharedString, Styled, Window, div, px,
};

// Geometry comes from one family: fields are framed, exclusive choices sit on
// a continuous inset rail, and selected values lift off the rail by one hairline.
// Never change a control's dimensions in response to pointer or focus state.
// 1px border + 2px inset on each edge of the segmented rail.
const SEGMENT_INSET: f32 = 2.;
fn segment_height(tokens: &ThemeTokens) -> f32 {
    tokens.form_control_height() - 2. * (1. + SEGMENT_INSET)
}

pub(super) fn field_chrome<T: Styled>(control: T, tokens: &ThemeTokens) -> T {
    control
        .h(px(tokens.form_control_height()))
        .min_h(px(tokens.form_control_height()))
        .text_size(tokens.ui_text(TEXT_UI_PX))
        .min_w(px(0.))
        .px(px(11.))
        .rounded(px(ITEM_RADIUS))
        .border_1()
        .border_color(tokens.border)
        .bg(tokens.inset_control_surface())
        .text_color(tokens.text_primary)
}

/// Native input chrome (rather than a manually bordered shell + borderless
/// nested editor): one focus ring, a fixed leading inset and a real hit area.
/// The prefix and all empty chrome click through to the editor state.
pub(super) fn search_field(
    id: &'static str,
    input: &Entity<InputState>,
    tokens: &ThemeTokens,
) -> Div {
    let focus = input.clone();
    div()
        .debug_selector(move || id.into())
        .h(px(tokens.form_control_height()))
        .min_h(px(tokens.form_control_height()))
        .min_w_0()
        .flex()
        .items_center()
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            focus.update(cx, |state, cx| state.focus(w, cx));
        })
        .child(
            field_chrome(
                Input::new(input).cleanable(true).prefix(
                    div()
                        .debug_selector(move || format!("{id}-icon"))
                        .flex_none()
                        .size(px(16. * tokens.ui_font_scale.max(1.)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::icons::Icons::search(
                            15. * tokens.ui_font_scale.max(1.),
                            tokens.text_muted,
                        )),
                ),
                tokens,
            )
            .w_full()
            .gap(px(8.)),
        )
}

pub(super) fn segment_track(tokens: &ThemeTokens) -> Div {
    div()
        .min_w(px(0.))
        .h(px(tokens.form_control_height()))
        .min_h(px(tokens.form_control_height()))
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(SEGMENT_INSET))
        .rounded(px(ITEM_RADIUS))
        .bg(tokens.inset_control_surface())
        .border_1()
        .border_color(tokens.border_subtle)
}

pub(super) fn segment_button(button: Button, selected: bool, tokens: &ThemeTokens) -> Button {
    // Use the same reserved stroke on both states, including when a long
    // translated label forces the segments to share a narrow row.
    let button = button
        .ghost()
        .relative()
        .min_w(px(0.))
        .h(px(segment_height(tokens)))
        .min_h(px(segment_height(tokens)))
        .text_size(tokens.ui_text(TEXT_UI_PX))
        .px(px(10.))
        .rounded(px(6.))
        .overflow_hidden()
        .border_1()
        .border_color(if selected {
            tokens.border
        } else {
            tokens.border.opacity(0.)
        })
        .bg(if selected {
            if tokens.is_steel() {
                tokens.active
            } else {
                tokens.surface
            }
        } else {
            tokens.surface.opacity(0.)
        })
        .when(selected && tokens.is_steel(), |b| {
            b.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.))
                    .bg(tokens.accent),
            )
        })
        .text_color(if selected {
            tokens.text_primary
        } else {
            tokens.text_secondary
        });
    if selected {
        button.font_weight(FontWeight::SEMIBOLD)
    } else {
        button
    }
}

pub(super) fn value_badge(
    label: impl Into<SharedString>,
    emphasis: bool,
    tokens: &ThemeTokens,
) -> Div {
    let ink = if emphasis {
        tokens.accent
    } else {
        tokens.text_secondary
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .min_h(tokens.ui_text(22.))
        .px(px(7.))
        .rounded(px(5.))
        .border_1()
        .border_color(if emphasis {
            ink.opacity(0.28)
        } else {
            tokens.border_subtle
        })
        .bg(if emphasis {
            tokens.accent_tint
        } else {
            tokens.inset_control_surface()
        })
        .text_color(ink)
        .text_size(tokens.ui_text(TEXT_MICRO_PX))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
}

/// Only the painted rail is thin; the native slider retains a full-height
/// pointer track, focus handling, keyboard steps and the original value.
pub(super) fn slider_track(
    slider: &Entity<SliderState>,
    fraction: f32,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    let position = gpui_kit::relative(fraction.clamp(0., 1.));
    SliderTrack::new(slider)
        .axis(gpui_kit::Axis::Horizontal)
        .relative()
        .w_full()
        .h(px(tokens.form_control_height()))
        .child(
            SliderIndicator::new(slider)
                .absolute()
                .left(px(8.))
                .right(px(8.))
                .top(px((tokens.form_control_height() - 4.) * 0.5))
                .h(px(4.))
                .rounded_full()
                .bg(tokens.border)
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(position)
                        .rounded_full()
                        .bg(tokens.accent),
                )
                .child(
                    SliderThumb::new(slider)
                        .absolute()
                        .left(position)
                        .top(px(-5.))
                        .ml(px(-7.))
                        .size(px(14.))
                        .rounded_full()
                        .bg(tokens.surface)
                        .border_2()
                        .border_color(tokens.accent),
                ),
        )
}

// The hit target stays still while the thumb stretches slightly in transit.
const TRACK_W: f32 = 38.;
const TRACK_H: f32 = 22.;
const THUMB_H: f32 = 16.;
fn thumb_geometry(progress: f32) -> (f32, f32) {
    let p = progress.clamp(0., 1.);
    let stretch = 12. * p * (1. - p);
    (
        2. + (TRACK_W - TRACK_H) * p - stretch / 2.,
        THUMB_H + stretch,
    )
}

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
        let target = if self.checked { 1.0_f32 } else { 0.0 };
        let progress = if cx.reduce_motion() {
            target
        } else {
            transition(
                (self.id.clone(), "settings-switch"),
                target,
                Transition::new(Duration::from_millis(crate::motion::FAST_MS))
                    .ease(crate::motion::ease_out()),
                window,
                cx,
            )
        };
        let focus = window
            .use_keyed_state((self.id.clone(), "focus"), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let focused =
            focus.is_focused(window) && window.last_input_was_keyboard() && !self.disabled;
        let colors = &cx.theme().tokens;
        let color = switch_fill(*colors.switch, *colors.primary, progress);
        let thumb = *colors.switch_thumb;
        let (thumb_start, thumb_width) = thumb_geometry(progress);
        let track = SwitchTrack::new((self.id.clone(), "track"))
            .checked(self.checked)
            .disabled(self.disabled)
            .relative()
            .w(px(TRACK_W))
            .h(px(TRACK_H))
            .flex_shrink_0()
            .rounded_full()
            .border_1()
            .border_color(thumb.opacity(0.25))
            .bg(color)
            .opacity(if self.disabled { 0.46 } else { 1. })
            // Non-colour cues are painted inside the track. They never receive
            // events and do not shift the thumb or focus rectangle.
            .child(
                div()
                    .absolute()
                    .inset_s(px(4.), cx)
                    .top(px(5.))
                    .opacity(progress)
                    .child(crate::icons::Icons::check(10., thumb)),
            )
            .child(
                div()
                    .absolute()
                    .inset_s(px(TRACK_W - 12.), cx)
                    .top(px(7.))
                    .size(px(6.))
                    .rounded_full()
                    .border_1()
                    .border_color(thumb.opacity(0.75))
                    .opacity(1. - progress),
            )
            .child(
                div()
                    .absolute()
                    .inset_s(px(thumb_start), cx)
                    .top(px(2.))
                    .w(px(thumb_width))
                    .h(px(THUMB_H))
                    .rounded_full()
                    .bg(thumb),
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
            .child(
                div()
                    .w(px(44.))
                    .h(px(ACTION_TARGET_PX))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(track),
            );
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
    fn segmented_control_reserves_equal_vertical_insets_at_all_font_scales() {
        let mut t = ThemeTokens::for_mode(crate::state::UiThemeMode::PureWhite);
        for scale in [0.8, 1., 1.25, 1.5, 2.] {
            t.ui_font_scale = scale;
            assert!(segment_height(&t) >= 32.);
            assert_eq!(t.form_control_height() - segment_height(&t), 6.);
        }
    }

    #[test]
    fn thumb_stays_inside_the_track_and_settles_round() {
        assert_eq!(thumb_geometry(0.), (2., THUMB_H));
        assert_eq!(thumb_geometry(1.), (2. + TRACK_W - TRACK_H, THUMB_H));
        assert!(thumb_geometry(0.5).1 > THUMB_H);
        for step in 0..=100 {
            let p = step as f32 / 100.;
            let (start, width) = thumb_geometry(p);
            assert!(start >= 2. && start + width <= TRACK_W - 4.);
            assert!((width - thumb_geometry(1. - p).1).abs() < 0.0001);
        }
    }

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
