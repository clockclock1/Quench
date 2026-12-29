//! System and About settings backed by Quench desktop actions.

use std::rc::Rc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, Window, div, px,
};
use quench_core::{AppSettings, StorageStats};

use super::settings::{SettingsActions, settings_row, settings_section};
use super::settings_controls::AnimatedSwitch;
use crate::i18n::{Locale, TextKey, t};
use crate::theme::{TEXT_SMALL_PX, ThemeTokens};

pub(super) fn zh(locale: Locale) -> bool {
    matches!(locale, Locale::ZhCn | Locale::ZhTw)
}

pub(super) fn heading(label: &'static str, tokens: &ThemeTokens) -> gpui_kit::Div {
    // These static headings share a parent on the System page; avoid the
    // component Label's default element ID (and duplicate accessibility IDs).
    div()
        .px(px(4.))
        .pt(px(3.))
        .pb(px(7.))
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_size(tokens.ui_text(15.))
        .text_color(tokens.text_primary)
        .child(label)
}

type ToggleAction = Rc<dyn Fn(bool, &mut Window, &mut App)>;

fn toggle(
    id: &'static str,
    title: &'static str,
    detail: &'static str,
    value: bool,
    action: Option<ToggleAction>,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    settings_row(
        title,
        Some(detail.into()),
        AnimatedSwitch::new(id)
            .accessibility_label(title)
            .checked(value)
            .on_change(move |next, window, cx| {
                if let Some(cb) = &action {
                    cb(*next, window, cx);
                }
            }),
        tokens,
    )
}

pub(super) fn power_and_close(
    locale: Locale,
    settings: &AppSettings,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = zh(locale);
    let section = |value| heading(value, tokens);
    let mut root = div().w_full();
    if cfg!(windows) {
        let groups = settings_section(tokens)
            .child(section(if zh { "电源" } else { "Power" }))
            .child(toggle(
                "studio-app-awake",
                if zh {
                    "运行期间防止电脑休眠"
                } else {
                    "Keep computer awake"
                },
                if zh {
                    "Quench 运行期间阻止系统空闲休眠，不限制手动休眠。"
                } else {
                    "Prevent idle system sleep while Quench is running. Manual sleep is unaffected."
                },
                settings.keep_awake_while_app_running,
                actions.set_app_keep_awake.clone(),
                tokens,
            ))
            .child(toggle(
                "studio-screen-awake",
                if zh {
                    "防止屏幕休眠"
                } else {
                    "Prevent screen sleep"
                },
                if zh {
                    "独立阻止显示器因空闲而关闭。"
                } else {
                    "Independently keep the display on while Quench is running."
                },
                settings.prevent_screen_sleep,
                actions.set_prevent_screen_sleep.clone(),
                tokens,
            ))
            .child(toggle(
                "studio-toggle-awake",
                t(locale, TextKey::KeepAwakeLabel),
                t(locale, TextKey::KeepAwakeDesc),
                settings.keep_awake,
                actions.set_keep_awake.clone(),
                tokens,
            ))
            .child(div().h(px(7.)))
            .child(section(if zh {
                "窗口关闭行为"
            } else {
                "Window close behavior"
            }))
            .child(toggle(
                "studio-toggle-tray",
                t(locale, TextKey::CloseToTrayLabel),
                t(locale, TextKey::CloseToTrayDesc),
                settings.close_to_tray,
                actions.set_close_to_tray.clone(),
                tokens,
            ));
        root = root.child(groups);
    }
    root
}

pub(super) fn storage_header(
    locale: Locale,
    stats: Option<&StorageStats>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = zh(locale);
    settings_section(tokens)
        .child(heading(if zh { "存储" } else { "Storage" }, tokens))
        .children(stats.map(|stats| {
            settings_row(
                if zh {
                    "会话存储位置"
                } else {
                    "Session storage location"
                },
                Some(stats.data_dir.to_string_lossy().into_owned().into()),
                div(),
                tokens,
            )
        }))
}

pub(super) fn about_hero(locale: Locale, tokens: &ThemeTokens) -> impl IntoElement {
    let zh = zh(locale);
    let platform = match std::env::consts::OS {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        os => os,
    };
    div()
        .w_full()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(12.))
        .p(px(14.))
        .rounded(px(crate::theme::CARD_RADIUS))
        .border_1()
        .border_color(tokens.border_subtle)
        .bg(tokens.surface)
        .child(crate::icons::Icons::brand_mark(44.))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(0.))
                .gap(px(3.))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Label::new("Quench")
                                .id("about-product-name")
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .text_size(px(23.))
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            Label::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                .id("about-build-version")
                                .px(px(6.))
                                .rounded(px(5.))
                                .bg(if tokens.is_steel() {
                                    tokens.surface_deep
                                } else {
                                    tokens.accent_tint
                                })
                                .when(tokens.is_steel(), |el| {
                                    el.border_1().border_color(tokens.border)
                                })
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary),
                        ),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .id("about-platform")
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_muted)
                        .child(format!(
                            "{} · {} · {}",
                            if zh {
                                "本地桌面编程助手"
                            } else {
                                "Local desktop coding agent"
                            },
                            platform,
                            std::env::consts::ARCH
                        )),
                ),
        )
}

pub(super) fn about_links(
    locale: Locale,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let zh = zh(locale);
    let link = |id: &'static str, label: &'static str, url: &'static str| {
        let open = actions.open_release_url.clone();
        super::controls::form_action(Button::new(id), tokens)
            .label(label)
            .icon(crate::icons::Icons::external_link(
                12.,
                tokens.text_secondary,
            ))
            .small()
            .outline()
            .on_click(move |_, window, cx| {
                if let Some(cb) = &open {
                    cb(url.into(), window, cx);
                }
            })
    };
    settings_section(tokens)
        .child(settings_row(
            if zh { "发布记录" } else { "Release notes" },
            Some(SharedString::from(if zh {
                "查看公开版本及其发布说明。"
            } else {
                "See published versions and release notes."
            })),
            link(
                "settings-all-release-notes",
                if zh { "查看" } else { "View" },
                "https://github.com/clockclock1/Quench/releases",
            ),
            tokens,
        ))
        .child(settings_row(
            if zh { "反馈" } else { "Feedback" },
            Some(SharedString::from(if zh {
                "在 GitHub 查看或报告问题。"
            } else {
                "Read or report a problem on GitHub."
            })),
            link(
                "settings-quench-feedback",
                if zh { "打开" } else { "Open" },
                "https://github.com/clockclock1/Quench/issues",
            ),
            tokens,
        ))
}
