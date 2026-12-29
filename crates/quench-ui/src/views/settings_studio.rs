//! Modular Settings Studio subviews aligned with PI-Desktop's full-window settings architecture.
//!
//! Keeps [`super::settings`] focused on the studio shell and legacy tabs while hosting the
//! card-based AI Services list, the dedicated
//! AI & Capabilities page (`WebSearchBackend`, `ToolBudgetPolicy`, `ImageGenConfig`, `VoiceConfig`),
//! Safety Ceiling & External Path Grants, and Desktop Tray/Keep-Awake controls.

use std::rc::Rc;

use super::settings_controls::AnimatedSwitch;

use gpui_kit::AnimationExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{
    AgentMode, AppSettings, PermissionMode, ProviderProfile, ThinkingLevel, TurnPermissionCeiling,
    WebSearchBackend,
};

use crate::i18n::{Locale, TextKey, t};
use crate::icons::Icons;
use crate::theme::{
    CARD_RADIUS, ITEM_RADIUS, PILL_RADIUS, TEXT_MICRO_PX, TEXT_SMALL_PX, TEXT_UI_PX, ThemeTokens,
};
use crate::views::settings::{
    SettingsActions, SettingsInputs, field, settings_card, tool_choice_chip,
};

type Handler = Rc<dyn Fn(&mut Window, &mut App)>;

use super::settings::settings_section;
use super::settings_controls::{field_chrome, segment_button, segment_track};

fn call(action: &Option<Handler>, window: &mut Window, cx: &mut App) {
    if let Some(action) = action {
        action(window, cx);
    }
}

fn provider_monogram(name: &str) -> String {
    name.trim()
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().collect::<String>())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "A".to_string())
}

/// Renders the saved services overview, plus Quench's working default-model control.
#[allow(clippy::too_many_arguments)]
pub fn render_providers_studio_header_and_cards(
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    provider_editor_open: bool,
    initial_setup: bool,
    show_presets: bool,
    show_default_models: bool,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let active_id = settings.active_profile_id.clone();
    let active_profile = settings.active_profile();

    // Keep Quench's existing chat default distinct from image generation.
    let default_label = match active_profile {
        Some(p) => format!("{} · {}", p.name, p.model),
        None => "—".to_string(),
    };
    let default_card = settings_card(tokens)
        .border_color(tokens.border_subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w(px(0.0))
                        .flex_1()
                        .child(
                            Label::new(t(locale, TextKey::DefaultModelTitle))
                                .id("studio-default-model-title")
                                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                                .text_color(tokens.text_muted),
                        )
                        .child(
                            Label::new(SharedString::from(default_label))
                                .id("studio-default-model-value")
                                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(tokens.ui_text(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        ),
                )
                .child({
                    let actions_ref = actions.clone();
                    Button::new("studio-toggle-default-models")
                        .icon(Icons::chevron_down(12.0, tokens.text_secondary))
                        .label(super::settings::model_copy(
                            locale,
                            "Choose model",
                            "选择模型",
                            "選擇模型",
                        ))
                        .tab_stop(true)
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&actions_ref.toggle_default_provider_model, window, cx)
                        })
                }),
        )
        .children(show_default_models.then(|| {
            let mut choices = div()
                .id("settings-default-provider-model-options")
                .max_h(px(250.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(4.));
            for provider in &settings.profiles {
                choices = choices.child(
                    div()
                        .px(px(6.))
                        .py(px(3.))
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted)
                        .child(SharedString::from(provider.name.clone())),
                );
                let mut ids = provider.available_models.iter().collect::<Vec<_>>();
                if !ids.contains(&&provider.model) {
                    ids.insert(0, &provider.model);
                }
                for (index, model) in ids.into_iter().enumerate() {
                    let id = provider.id.clone();
                    let model = model.clone();
                    let label = SharedString::from(model.clone());
                    let actions = actions.clone();
                    let selected = active_id.as_ref() == Some(&id) && provider.model == model;
                    if !model.is_empty() {
                        choices = choices.child(
                            Button::new(SharedString::from(format!(
                                "default-provider-model-{id}-{index}"
                            )))
                            .ghost()
                            .small()
                            .w_full()
                            .tab_stop(true)
                            .selected(selected)
                            .accessibility_label(label.clone())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(label),
                            )
                            .on_click(move |_, window, cx| {
                                if let Some(select) = &actions.set_default_provider_model {
                                    select(id.clone(), model.clone(), window, cx);
                                }
                            }),
                        );
                    }
                }
            }
            choices
        }));

    let total = settings.profiles.len();
    let service_rows = settings.profiles.iter().enumerate().fold(
        div().flex().flex_col().gap(px(6.)).w_full(),
        |rows, (index, profile)| {
            rows.child(service_overview_row(
                locale,
                profile,
                active_id.as_ref() == Some(&profile.id),
                provider_editor_open && editing_profile_id == Some(profile.id.as_str()),
                index,
                total,
                actions,
                tokens,
            ))
        },
    );

    let mut presets = div().flex().flex_row().flex_wrap().gap(px(6.0)).w_full();
    let mut templates = AppSettings::preset_templates();
    templates.extend([
        ProviderProfile {
            kind: quench_core::ProviderKind::Anthropic,
            id: "anthropic".into(),
            name: "Anthropic".into(),
            api_base: "https://api.anthropic.com".into(),
            model: "claude-sonnet-4-20250514".into(),
            api_key: String::new(),
            available_models: Vec::new(),
        },
        ProviderProfile {
            kind: quench_core::ProviderKind::GoogleGemini,
            id: "gemini".into(),
            name: "Google Gemini".into(),
            api_base: "https://generativelanguage.googleapis.com/v1beta".into(),
            model: "gemini-2.5-pro".into(),
            api_key: String::new(),
            available_models: Vec::new(),
        },
        ProviderProfile {
            kind: quench_core::ProviderKind::OpenAiResponses,
            id: "openai-responses".into(),
            name: "OpenAI Responses".into(),
            api_base: "https://api.openai.com/v1".into(),
            model: "gpt-5.2".into(),
            api_key: String::new(),
            available_models: Vec::new(),
        },
        ProviderProfile {
            kind: quench_core::ProviderKind::OpenAi,
            id: "lm-studio".into(),
            name: "LM Studio (local)".into(),
            api_base: "http://127.0.0.1:1234/v1".into(),
            model: "local-model".into(),
            api_key: "lm-studio".into(),
            available_models: Vec::new(),
        },
    ]);
    if let Some(mut custom) = templates.first().cloned() {
        custom.id = "custom".into();
        custom.name =
            super::settings::model_copy(locale, "Custom endpoint", "自定义端点", "自訂端點").into();
        custom.api_base.clear();
        custom.model.clear();
        templates.push(custom);
    }
    for template in templates {
        let actions_ref = actions.clone();
        let tpl = template.clone();
        presets = presets.child(
            Button::new(SharedString::from(format!("preset-{}", template.id)))
                .label(SharedString::from(template.name.clone()))
                .small()
                .tab_stop(true)
                .outline()
                .rounded(px(10.))
                .on_click(move |_, window, cx| {
                    if let Some(action) = &actions_ref.add_template {
                        action(tpl.clone(), window, cx);
                    }
                }),
        );
    }

    let add_service = super::settings::catalog_form_button(
        "studio-add-service",
        TextKey::AddService,
        show_presets,
        locale,
        actions,
        tokens,
    )
    .tab_stop(true);
    let services = div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary)
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(t(locale, TextKey::AiServicesTitle))
                        .children((total > 0).then(|| {
                            div()
                                .rounded(px(PILL_RADIUS))
                                .px(px(6.))
                                .bg(tokens.tile_deep)
                                .text_color(tokens.text_muted)
                                .text_size(tokens.ui_text(10.5))
                                .child(SharedString::from(total.to_string()))
                        })),
                )
                .children((total > 0).then_some(add_service)),
        )
        .children(show_presets.then_some(presets))
        .children((total == 0 && !initial_setup).then(|| {
            super::settings::catalog_empty_described(
                Icons::layers(20., tokens.accent),
                match locale {
                    Locale::ZhCn => "还没有 AI 服务",
                    Locale::ZhTw => "還沒有 AI 服務",
                    _ => "No AI services yet",
                },
                Some(super::settings::model_copy(
                    locale,
                    "Connect a provider to choose a default model for new conversations.",
                    "添加服务商后，即可为新对话选择默认模型。",
                    "新增服務商後，即可為新對話選擇預設模型。",
                )),
                (!show_presets).then(|| {
                    super::settings::catalog_form_button(
                        "studio-add-service-empty",
                        TextKey::AddService,
                        false,
                        locale,
                        actions,
                        tokens,
                    )
                    .into_any_element()
                }),
                tokens,
            )
        }))
        .children((total != 0).then_some(service_rows));
    div()
        .flex()
        .flex_col()
        .gap(px(20.))
        .w_full()
        .child(services)
        .children(active_profile.is_some().then_some(default_card))
}

/// A provider uses a single borderless tile: an accessible edit target and a separate menu.
#[allow(clippy::too_many_arguments)]
fn service_overview_row(
    locale: Locale,
    profile: &ProviderProfile,
    active: bool,
    editing: bool,
    index: usize,
    total: usize,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let name = SharedString::from(profile.name.clone());
    let id = profile.id.clone();
    let count = profile.available_models.len()
        + usize::from(
            !profile.model.is_empty() && !profile.available_models.contains(&profile.model),
        );
    let mut metadata = format!("{count} {}", t(locale, TextKey::ModelsConfiguredSuffix));
    if let Some(host) = service_endpoint_host(&profile.api_base) {
        metadata = format!("{host} · {metadata}");
    }
    let row_edit = actions.select_profile.clone();
    let row_edit_id = id.clone();
    let fill = if editing {
        tokens.accent_tint
    } else {
        tokens.surface
    };
    let more = SharedString::from(format!("{}: {}", t(locale, TextKey::MoreActionsTip), name));
    let menu_actions = actions.clone();
    let options = Button::new(SharedString::from(format!("studio-service-options-{id}")))
        .icon(Icons::ellipsis(16., tokens.text_secondary))
        .accessibility_label(more)
        .ghost()
        .tab_stop(true)
        .w(px(tokens.form_control_height()))
        .h(px(tokens.form_control_height()))
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
            let edit = menu_actions.select_profile.clone();
            let edit_id = id.clone();
            menu = menu.item(
                PopupMenuItem::new(t(locale, TextKey::EditServiceTitle)).on_click(
                    move |_, window, cx| {
                        if let Some(edit) = &edit {
                            edit(edit_id.clone(), window, cx);
                        }
                    },
                ),
            );
            if !active {
                let activate = menu_actions.activate_profile_id.clone();
                let activate_id = id.clone();
                menu = menu.item(
                    PopupMenuItem::new(t(locale, TextKey::SetAsDefault)).on_click(
                        move |_, window, cx| {
                            if let Some(activate) = &activate {
                                activate(activate_id.clone(), window, cx);
                            }
                        },
                    ),
                );
            }
            for (can_move, distance, title) in [
                (index > 0, -1, TextKey::MoveUp),
                (index + 1 < total, 1, TextKey::MoveDown),
            ] {
                if can_move {
                    let reorder = menu_actions.move_profile.clone();
                    let reorder_id = id.clone();
                    menu = menu.item(PopupMenuItem::new(t(locale, title)).on_click(
                        move |_, window, cx| {
                            if let Some(reorder) = &reorder {
                                reorder(reorder_id.clone(), distance, window, cx);
                            }
                        },
                    ));
                }
            }
            if total > 1 {
                let delete = menu_actions.delete_profile_by_id.clone();
                let delete_id = id.clone();
                menu =
                    menu.separator()
                        .item(PopupMenuItem::new(t(locale, TextKey::Delete)).on_click(
                            move |_, window, cx| {
                                if let Some(delete) = &delete {
                                    delete(delete_id.clone(), window, cx);
                                }
                            },
                        ));
            }
            menu
        });

    div()
        .id(SharedString::from(format!(
            "studio-service-row-{}",
            profile.id
        )))
        .flex()
        .items_center()
        .gap(px(12.))
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .rounded(px(9.))
        .border_1()
        .border_color(if editing {
            tokens.accent.opacity(0.35)
        } else {
            tokens.border_subtle
        })
        .bg(fill)
        .hover(|this| this.bg(tokens.tile_hover))
        .child(
            Button::new(SharedString::from(format!(
                "studio-service-edit-{}",
                profile.id
            )))
            .ghost()
            .tab_stop(true)
            .accessibility_label(name.clone())
            .h_auto()
            .min_w(px(0.))
            .flex_1()
            .p(px(0.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_w(px(0.))
                    .w_full()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .size(px(30.))
                            .items_center()
                            .justify_center()
                            .rounded(px(7.))
                            .bg(if active {
                                if tokens.is_steel() {
                                    tokens.active
                                } else {
                                    tokens.accent_tint
                                }
                            } else {
                                tokens.tile_deep
                            })
                            .when(tokens.is_steel() && active, |el| {
                                el.border_1().border_color(tokens.border)
                            })
                            .text_color(if active {
                                if tokens.is_steel() {
                                    tokens.text_primary
                                } else {
                                    tokens.accent
                                }
                            } else {
                                tokens.text_secondary
                            })
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_size(tokens.ui_text(TEXT_SMALL_PX))
                            .child(SharedString::from(provider_monogram(&profile.name))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .gap(px(3.))
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .min_w(px(0.))
                                    .child(
                                        div()
                                            .min_w(px(0.))
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .overflow_hidden()
                                            .text_color(tokens.text_primary)
                                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                                            .text_size(tokens.ui_text(TEXT_UI_PX))
                                            .child(name),
                                    )
                                    .children(active.then(|| {
                                        div()
                                            .flex_none()
                                            .rounded(px(if tokens.is_steel() {
                                                6.
                                            } else {
                                                PILL_RADIUS
                                            }))
                                            .px(px(6.))
                                            .py(px(if tokens.is_steel() { 1. } else { 0. }))
                                            .bg(if tokens.is_steel() {
                                                tokens.accent
                                            } else {
                                                tokens.tile_deep
                                            })
                                            .text_color(if tokens.is_steel() {
                                                tokens.accent_fg
                                            } else {
                                                tokens.text_secondary
                                            })
                                            .when(tokens.is_steel(), |el| {
                                                el.font_weight(gpui_kit::FontWeight::BOLD)
                                            })
                                            .text_size(tokens.ui_text(10.5))
                                            .child(t(locale, TextKey::DefaultBadge))
                                    })),
                            )
                            .child(
                                div()
                                    .min_w(px(0.))
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .overflow_hidden()
                                    .text_color(tokens.text_muted)
                                    .text_size(tokens.ui_text(10.5))
                                    .child(SharedString::from(metadata)),
                            ),
                    ),
            )
            .on_click(move |_, window, cx| {
                if let Some(edit) = &row_edit {
                    edit(row_edit_id.clone(), window, cx);
                }
            }),
        )
        .child(options)
}

/// Show only the authority; never echo a provider URL's path, query, or user information.
fn service_endpoint_host(base: &str) -> Option<&str> {
    let (scheme, suffix) = base.trim().split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let authority = suffix.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    (!host.is_empty() && !host.chars().any(char::is_whitespace)).then_some(host)
}

type BehaviorAction<T> = Rc<dyn Fn(T, &mut Window, &mut App)>;

fn behavior_menu<T: Copy + Eq + 'static>(
    id: &'static str,
    caption: &'static str,
    current: T,
    options: Vec<(T, SharedString)>,
    action: Option<BehaviorAction<T>>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let value = options
        .iter()
        .find(|(value, _)| *value == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_else(|| SharedString::from(caption));
    field_chrome(Button::new(id).small().ghost(), tokens)
        .tab_stop(true)
        .debug_selector(move || id.to_string())
        .accessibility_label(SharedString::from(format!("{caption}: {value}")))
        .child(
            div()
                .flex()
                .items_center()
                .min_w(px(0.))
                .gap(px(7.))
                .child(
                    div()
                        .debug_selector({
                            let value = value.clone();
                            move || format!("{id}-value-{value}")
                        })
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(value),
                )
                .child(Icons::chevron_down(11., tokens.text_muted)),
        )
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
            for (value, label) in &options {
                let value = *value;
                let action = action.clone();
                menu = menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(value == current)
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &action {
                                cb(value, window, cx);
                            }
                        }),
                );
            }
            menu
        })
}

fn behavior_mode_control(
    current: AgentMode,
    options: Vec<(AgentMode, SharedString)>,
    action: Option<BehaviorAction<AgentMode>>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut track = segment_track(tokens)
        .h_auto()
        .min_h(px(tokens.form_control_height()))
        .flex_wrap();
    for (mode, label) in options {
        let select = action.clone();
        track = track.child(
            segment_button(
                Button::new(SharedString::from(format!(
                    "studio-ai-default-mode-{mode:?}"
                )))
                .small(),
                mode == current,
                tokens,
            )
            .tab_stop(true)
            .selected(mode == current)
            .label(label)
            .on_click(move |_, window, cx| {
                if let Some(cb) = &select {
                    cb(mode, window, cx);
                }
            }),
        );
    }
    track
}

fn behavior_heading(
    id: &'static str,
    title: &'static str,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    Label::new(title)
        .id(id)
        .px(px(4.))
        .pb(px(6.))
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .text_size(tokens.ui_text(15.))
        .text_color(tokens.text_primary)
}

fn behavior_section_labels(locale: Locale) -> (&'static str, &'static str, &'static str) {
    match locale {
        Locale::En => ("Session defaults", "Sessions", "Quench defaults"),
        Locale::ZhCn => ("会话默认值", "会话", "Quench 默认项"),
        Locale::ZhTw => ("工作階段預設值", "工作階段", "Quench 預設項目"),
        Locale::Ja => ("セッションの既定値", "セッション", "Quench の既定値"),
        Locale::Ko => ("세션 기본값", "세션", "Quench 기본값"),
        Locale::De => ("Sitzungsstandards", "Sitzungen", "Quench-Standards"),
        Locale::Es => ("Valores de sesión", "Sesiones", "Valores de Quench"),
        Locale::Fr => ("Paramètres de session", "Sessions", "Paramètres de Quench"),
        Locale::PtBr => ("Padrões de sessão", "Sessões", "Padrões do Quench"),
    }
}

/// Labels for the model-stream inactivity preference in every shipped language.
pub(crate) fn model_timeout_labels(
    locale: Locale,
) -> (&'static str, &'static str, &'static str, &'static str) {
    match locale {
        Locale::En => (
            "Model inactivity timeout (seconds)",
            "Default: 300 s. Each response chunk resets the timer.",
            "No timeout",
            "Enter a whole number of seconds (0 means no timeout).",
        ),
        Locale::ZhCn => (
            "模型无响应超时（秒）",
            "默认 300 秒。每次收到响应数据都会重新计时。",
            "不限时",
            "请输入整秒数（0 表示不限时）。",
        ),
        Locale::ZhTw => (
            "模型無回應逾時（秒）",
            "預設 300 秒。每次收到回應資料都會重新計時。",
            "不限時",
            "請輸入整秒數（0 表示不限時）。",
        ),
        Locale::Ja => (
            "モデル無応答タイムアウト（秒）",
            "初期値は300秒です。応答データの受信で計時を再開します。",
            "無期限",
            "秒数を整数で入力してください（0 は無期限）。",
        ),
        Locale::Ko => (
            "모델 응답 대기 시간(초)",
            "기본값은 300초입니다. 응답 데이터를 받을 때마다 시간이 초기화됩니다.",
            "제한 없음",
            "초 단위 정수를 입력하세요(0은 제한 없음).",
        ),
        Locale::De => (
            "Modell-Inaktivitätslimit (Sekunden)",
            "Standard: 300 s. Empfangene Daten setzen den Timer zurück.",
            "Kein Zeitlimit",
            "Ganze Sekunden eingeben (0 = kein Zeitlimit).",
        ),
        Locale::Es => (
            "Espera sin datos del modelo (segundos)",
            "Por defecto: 300 s. Cada fragmento de respuesta reinicia el contador.",
            "Sin límite",
            "Escribe un número entero de segundos (0 = sin límite).",
        ),
        Locale::Fr => (
            "Délai d’inactivité du modèle (secondes)",
            "Par défaut : 300 s. Chaque fragment reçu relance le délai.",
            "Sans limite",
            "Indiquez un nombre entier de secondes (0 = sans limite).",
        ),
        Locale::PtBr => (
            "Tempo de inatividade do modelo (segundos)",
            "Padrão: 300 s. Cada trecho recebido reinicia o contador.",
            "Sem limite",
            "Informe um número inteiro de segundos (0 = sem limite).",
        ),
    }
}

/// The settings row and the composer intentionally share the same names and policy explanations.
fn default_permission_row(
    locale: Locale,
    current: PermissionMode,
    action: Option<BehaviorAction<PermissionMode>>,
    tokens: &ThemeTokens,
) -> gpui_kit::Div {
    use super::composer::{permission_description, permission_mode_label};
    let scope = t(locale, TextKey::NewSessionPermissionScope);
    let caption = t(locale, TextKey::PermissionLabel);
    let policies = [
        PermissionMode::Ask,
        PermissionMode::AcceptEdits,
        PermissionMode::Auto,
    ];
    let choices = policies
        .map(|p| (p, SharedString::from(permission_mode_label(locale, p))))
        .to_vec();
    let row = super::settings::settings_row(
        caption,
        Some(SharedString::from(scope)),
        behavior_menu(
            "studio-ai-default-permission",
            caption,
            current,
            choices,
            action,
            tokens,
        ),
        tokens,
    );
    let mut section = div()
        .w_full()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(row);
    if current != PermissionMode::Ask {
        section = section.child(
            div()
                .debug_selector(move || format!("new-session-permission-caution-{current:?}"))
                .flex()
                .items_start()
                .gap(px(8.))
                .px(px(12.))
                .py(px(9.))
                .rounded(px(ITEM_RADIUS))
                .bg(tokens.status_approval.opacity(0.08))
                .border_1()
                .border_color(tokens.status_approval.opacity(0.22))
                .child(
                    div()
                        .flex_none()
                        .pt(px(2.))
                        .child(Icons::alert(13., tokens.status_approval)),
                )
                .child(
                    div()
                        .min_w(px(0.))
                        .flex_1()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .line_height(tokens.ui_text(18.))
                        .text_color(tokens.text_secondary)
                        .child(t(locale, permission_description(current))),
                ),
        );
    }
    section
}

/// Renders the Behavior destination without changing agent execution semantics.
pub fn render_ai_tab(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    use super::settings::settings_row;

    let (session_defaults, sessions, quench_defaults) = behavior_section_labels(locale);
    let mode_label = t(locale, TextKey::DefaultAgentModeLabel);
    let max_steps_label = match locale {
        Locale::ZhCn => "单轮最大工具步数",
        Locale::ZhTw => "單輪最大工具步數",
        _ => "Max tool steps per turn",
    };
    let max_steps_help = match locale {
        Locale::ZhCn => {
            "单轮对话允许模型连续调用工具的最大往返步数；默认「不限制」，也可按需设定上限防止死循环。"
        }
        Locale::ZhTw => {
            "單輪對話允許模型連續呼叫工具的最大往返步數；預設「不限制」，也可按需設定上限防止死循環。"
        }
        _ => {
            "Maximum tool-calling round-trips allowed in a single turn; Unlimited by default, or set a safety cap."
        }
    };
    let current_max_steps = settings.behavior_max_steps;
    let mut finite_choices: Vec<usize> = vec![20, 40, 60, 100, 200];
    if current_max_steps != quench_core::UNLIMITED_MAX_STEPS
        && !finite_choices.contains(&current_max_steps)
    {
        finite_choices.push(current_max_steps);
        finite_choices.sort_unstable();
    }
    let mut step_choices: Vec<usize> = Vec::with_capacity(finite_choices.len() + 1);
    step_choices.push(quench_core::UNLIMITED_MAX_STEPS);
    step_choices.extend(finite_choices);
    let step_options: Vec<(usize, SharedString)> = step_choices
        .into_iter()
        .map(|steps| {
            let label = if steps == quench_core::UNLIMITED_MAX_STEPS {
                match locale {
                    Locale::ZhCn => "不限制（默认）".to_string(),
                    Locale::ZhTw => "不限制（預設）".to_string(),
                    _ => "Unlimited (default)".to_string(),
                }
            } else {
                match locale {
                    Locale::ZhCn | Locale::ZhTw => format!("{steps} 步"),
                    _ => format!("{steps} steps"),
                }
            };
            (steps, SharedString::from(label))
        })
        .collect();
    let archive_label = t(locale, TextKey::SessionAutoArchiveLabel);
    let default_thinking_label = t(locale, TextKey::DefaultThinkingLabel);

    let modes = [
        (AgentMode::Agent, TextKey::ModeAgent),
        (AgentMode::Plan, TextKey::ModePlan),
    ]
    .map(|(mode, key)| (mode, SharedString::from(t(locale, key))))
    .to_vec();
    let thinking = ThinkingLevel::ALL
        .into_iter()
        .map(|level| {
            (
                level,
                SharedString::from(t(locale, crate::i18n::thinking_level_key(level))),
            )
        })
        .collect::<Vec<_>>();
    // A saved 90-day value stays readable until explicitly changed.
    let archive = [None, Some(7), Some(14), Some(30)]
        .into_iter()
        .chain((settings.session_auto_archive_days == Some(90)).then_some(Some(90)))
        .map(|days| {
            let label = days.map_or_else(
                || t(locale, TextKey::ThinkingOff).to_owned(),
                |days| match locale {
                    Locale::ZhCn | Locale::ZhTw => format!("{days} 天"),
                    _ => format!("{days}d"),
                },
            );
            (days, SharedString::from(label))
        })
        .collect();

    let (timeout_label, timeout_help, unlimited, _) = model_timeout_labels(locale);
    let draft = inputs.model_idle_timeout.clone();
    let save = actions.set_model_idle_timeout.clone();
    let disable = save.clone();
    let timeout_row = settings_row(
        timeout_label,
        Some(SharedString::from(timeout_help)),
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .child(div().w(px(96.)).child(field_chrome(
                gpui_kit::component::input::Input::new(&draft).small(),
                tokens,
            )))
            .child(
                super::controls::form_action(Button::new("model-idle-timeout-save"), tokens)
                    .small()
                    .primary()
                    .label(t(locale, TextKey::SaveAndApply))
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &save {
                            cb(draft.read(cx).value().to_string(), window, cx);
                        }
                    }),
            )
            .child(
                super::controls::form_action(Button::new("model-idle-timeout-unlimited"), tokens)
                    .small()
                    .outline()
                    .label(unlimited)
                    .on_click(move |_, window, cx| {
                        if let Some(cb) = &disable {
                            cb("0".to_string(), window, cx);
                        }
                    }),
            ),
        tokens,
    );
    let defaults_card = settings_section(tokens)
        .child(behavior_heading(
            "studio-ai-defaults-heading",
            session_defaults,
            tokens,
        ))
        .child(
            div()
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_secondary)
                .pb(px(6.))
                .child(match locale {
                    Locale::ZhCn => "每个新对话的起始设置。",
                    Locale::ZhTw => "每個新對話的起始設定。",
                    _ => "Starting settings for each new conversation.",
                }),
        )
        .child(actions.focus.mark(
            settings_row(
                mode_label,
                None,
                behavior_mode_control(
                    if settings.agent_mode == AgentMode::Plan {
                        AgentMode::Plan
                    } else {
                        AgentMode::Agent
                    },
                    modes,
                    actions.set_default_agent_mode.clone(),
                    tokens,
                ),
                tokens,
            ),
            &[TextKey::DefaultAgentModeLabel],
            tokens,
        ))
        .child(actions.focus.mark(
            default_permission_row(
                locale,
                settings.new_session_permission_mode,
                actions.set_default_permission_mode.clone(),
                tokens,
            ),
            &[TextKey::PermissionLabel],
            tokens,
        ))
        .child(actions.focus.mark(
            settings_row(
                max_steps_label,
                Some(SharedString::from(max_steps_help)),
                behavior_menu(
                    "studio-ai-max-steps",
                    max_steps_label,
                    current_max_steps,
                    step_options,
                    actions.set_max_steps.clone(),
                    tokens,
                ),
                tokens,
            ),
            &[TextKey::MaxStepsLabel],
            tokens,
        ))
        .child(timeout_row);

    let sessions_card = settings_section(tokens)
        .child(behavior_heading(
            "studio-ai-sessions-heading",
            sessions,
            tokens,
        ))
        .child(actions.focus.mark(
            settings_row(
                archive_label,
                Some(SharedString::from(t(
                    locale,
                    TextKey::SessionAutoArchiveHelp,
                ))),
                behavior_menu(
                    "studio-ai-auto-archive",
                    archive_label,
                    settings.session_auto_archive_days,
                    archive,
                    actions.set_session_archive_days.clone(),
                    tokens,
                ),
                tokens,
            ),
            &[TextKey::SessionAutoArchiveLabel],
            tokens,
        ));

    let quench_settings_card = settings_section(tokens)
        .child(behavior_heading(
            "studio-ai-quench-heading",
            quench_defaults,
            tokens,
        ))
        .child(actions.focus.mark(
            settings_row(
                default_thinking_label,
                None,
                behavior_menu(
                    "studio-ai-default-reasoning",
                    default_thinking_label,
                    settings.thinking_level,
                    thinking,
                    actions.set_default_thinking_level.clone(),
                    tokens,
                ),
                tokens,
            ),
            &[TextKey::DefaultThinkingLabel],
            tokens,
        ));

    // 2. Web Search Backend (`WebSearchBackend`)
    let current_backend = match &settings.web_search_backend {
        WebSearchBackend::DuckDuckGo => "duckduckgo",
        WebSearchBackend::Searxng { .. } => "searxng",
        WebSearchBackend::Tavily { .. } => "tavily",
        WebSearchBackend::Brave { .. } => "brave",
    };
    let mut backend_chips = div().flex().flex_row().flex_wrap().gap(px(6.0));
    for (id, label) in [
        (
            "duckduckgo",
            match locale {
                Locale::ZhCn => "内置免密钥搜索",
                Locale::ZhTw => "內建免金鑰搜尋",
                _ => "Built-in keyless search",
            },
        ),
        ("searxng", "SearXNG"),
        ("tavily", "Tavily"),
        ("brave", "Brave"),
    ] {
        let a = actions.clone();
        let chosen = id.to_string();
        backend_chips = backend_chips.child(tool_choice_chip(
            SharedString::from(format!("studio-ws-backend-{id}")),
            SharedString::from(label),
            current_backend == id,
            tokens,
            move |window, cx| {
                if let Some(cb) = &a.select_web_search_backend {
                    cb(chosen.clone(), window, cx);
                }
            },
        ));
    }
    let save_ws = actions.clone();
    let web_search_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::WebSearchTitle))
                .id("studio-ws-heading")
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    Label::new(t(locale, TextKey::WebSearchBackendLabel))
                        .id("studio-ws-backend-lbl")
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(backend_chips),
        )
        .children((current_backend=="duckduckgo").then(|| Label::new(match locale {
            Locale::ZhCn => "自动模式可能查询多个公开来源，审批时显示本次范围。指定单一来源可限制发送对象。",
            Locale::ZhTw => "自動模式可能查詢多個公開來源，審批時顯示此次範圍。指定單一來源可限制傳送對象。",
            _ => "Auto may query several public sources. The approval shows the destinations; select one source to narrow the request.",
        }).text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary)))
        .child(div().w_full().min_w_0().whitespace_normal().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary).child(match locale {
            Locale::ZhCn => "查找结果按每条查询显示来源、覆盖范围及部分失败；搜索摘要只是线索，重要信息需要读取原始页面验证。指定外部服务仅使用该服务，不自动发送查询到其他服务。",
            Locale::ZhTw => "搜尋結果按每條查詢顯示來源、覆蓋範圍與部分失敗；摘要只是線索，重要資訊需要讀取原始頁面驗證。指定外部服務僅使用該服務，不自動向其他服務送出查詢。",
            _ => "Results show each query's source, coverage and partial failures. Snippets are leads; verify important facts on source pages. An explicitly selected external backend remains exclusive, without sending queries to other providers automatically.",
        }))
        .children((current_backend != "duckduckgo").then(|| {
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(10.0))
                .child(field(
                    "web_search_arg",
                    t(locale, TextKey::WebSearchEndpointLabel),
                    &inputs.web_search_arg,
                    tokens,
                ))
                .child(
                    super::controls::form_action(Button::new("studio-ws-save"), tokens)
                        .label(t(locale, TextKey::SaveAndApply))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| call(&save_ws.save_ai_settings, window, cx)),
                )
        }));

    // 2.5 Billion-Context (`acp-kernel`) Hierarchical Context Compression
    let acp_on = settings.is_acp_enabled();
    let acp_ccr_on = settings.acp_ccr_enabled;
    let a_acp_en = actions.clone();
    let a_acp_ccr = actions.clone();
    let acp_title = match locale {
        Locale::ZhCn => "Billion-Context 分层上下文压缩 (ACP)",
        Locale::ZhTw => "Billion-Context 分層上下文壓縮 (ACP)",
        _ => "Billion-Context Hierarchical Compression (ACP)",
    };
    let acp_desc = match locale {
        Locale::ZhCn => {
            "纯 Rust 内置 3 层 LSM 模型驱动压缩（compress / decompress / search_context / acp_status），按需折叠已消费区间并保持前缀缓存命中；输入 /acp 可随时查看状态。"
        }
        Locale::ZhTw => {
            "純 Rust 內建 3 層 LSM 模型驅動壓縮（compress / decompress / search_context / acp_status），按需摺疊已消費區間並保持前綴快取命中；輸入 /acp 可隨時檢視狀態。"
        }
        _ => {
            "Pure-Rust 3-tier LSM model-driven compression (compress / decompress / search_context / acp_status) with prefix-cache-friendly folding; run /acp anytime to inspect status."
        }
    };
    let ccr_title = match locale {
        Locale::ZhCn => "无损大工具输出卸载 (CCR / acp_retrieve)",
        Locale::ZhTw => "無損大工具輸出卸載 (CCR / acp_retrieve)",
        _ => "Lossless Large Tool-Output Offload (CCR / acp_retrieve)",
    };
    let ccr_desc = match locale {
        Locale::ZhCn => {
            "将 ≥4K token 的工具输出内容寻址去重存储并替换为确定性占位符，模型按需通过 acp_retrieve 无损取回。"
        }
        Locale::ZhTw => {
            "將 ≥4K token 的工具輸出內容定址去重儲存並替換為確定性佔位符，模型按需透過 acp_retrieve 無損取回。"
        }
        _ => {
            "Content-addressed dedup offload for tool outputs >=4K tokens with deterministic placeholders; model retrieves verbatim via acp_retrieve."
        }
    };
    let acp_card = settings_card(tokens)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .flex_1()
                        .min_w_0()
                        .child(
                            Label::new(acp_title)
                                .id("studio-acp-heading")
                                .text_size(tokens.ui_text(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(tokens.text_muted)
                                .child(acp_desc),
                        ),
                )
                .child(
                    AnimatedSwitch::new("studio-acp-toggle")
                        .accessibility_label(acp_title)
                        .checked(acp_on)
                        .on_change(move |next, window, cx| {
                            if let Some(cb) = &a_acp_en.toggle_acp_enabled {
                                cb(*next, window, cx);
                            }
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .pt(px(8.0))
                .border_t_1()
                .border_color(tokens.border_subtle)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .flex_1()
                        .min_w_0()
                        .child(
                            Label::new(ccr_title)
                                .id("studio-acp-ccr-heading")
                                .text_size(px(TEXT_UI_PX - 0.5))
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(tokens.text_muted)
                                .child(ccr_desc),
                        ),
                )
                .child(
                    AnimatedSwitch::new("studio-acp-ccr-toggle")
                        .accessibility_label(ccr_title)
                        .checked(acp_ccr_on)
                        .on_change(move |next, window, cx| {
                            if let Some(cb) = &a_acp_ccr.toggle_acp_ccr {
                                cb(*next, window, cx);
                            }
                        }),
                ),
        );

    // 3. Dynamic Tool Budget (`ToolBudgetPolicy`)
    let budget_on = settings.tool_budget.enabled;
    let a_budget = actions.clone();
    let save_budget = actions.clone();
    let tool_budget_card = settings_card(tokens)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    Label::new(t(locale, TextKey::ToolBudgetTitle))
                        .id("studio-tb-heading")
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    AnimatedSwitch::new("studio-tb-toggle")
                        .accessibility_label(t(locale, TextKey::ToolBudgetTitle))
                        .checked(budget_on)
                        .on_change(move |next, window, cx| {
                            if let Some(cb) = &a_budget.toggle_tool_budget {
                                cb(*next, window, cx);
                            }
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(10.0))
                .child(field(
                    "tool_budget_max",
                    t(locale, TextKey::ToolBudgetMaxLabel),
                    &inputs.tool_budget_max,
                    tokens,
                ))
                .child(
                    super::controls::form_action(Button::new("studio-tb-save"), tokens)
                        .label(t(locale, TextKey::SaveAndApply))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&save_budget.save_ai_settings, window, cx)
                        }),
                ),
        );

    // 4. Image Generation (`ImageGenConfig`) — auto-detection + explicit picker
    let detected_images = quench_core::detect_image_gen_models(settings);
    let resolved_image = quench_core::resolve_image_gen_target(settings);
    let img_auto =
        settings.image_gen.profile_id.is_none() && settings.image_gen.model.trim().is_empty();
    let img_status = match (&resolved_image, img_auto) {
        (Some((prof, cfg)), true) => match locale {
            Locale::ZhCn => format!("自动识别并启用：{} · {}", prof.name, cfg.model),
            Locale::ZhTw => format!("自動辨識並啟用：{} · {}", prof.name, cfg.model),
            _ => format!("Auto-detected & active: {} · {}", prof.name, cfg.model),
        },
        (Some((prof, cfg)), false) => match locale {
            Locale::ZhCn => format!("已手动指定：{} · {}", prof.name, cfg.model),
            Locale::ZhTw => format!("已手動指定：{} · {}", prof.name, cfg.model),
            _ => format!("Manually selected: {} · {}", prof.name, cfg.model),
        },
        (None, _) => match locale {
            Locale::ZhCn => "未在已添加服务中检测到生图模型（可先添加或手动填写）".to_string(),
            Locale::ZhTw => "未在已新增服務中偵測到生圖模型（可先新增或手動填寫）".to_string(),
            _ => "No image model detected yet (add a provider or enter a model ID manually)"
                .to_string(),
        },
    };
    let img_picker_label = if img_auto {
        match locale {
            Locale::ZhCn => "自动识别（推荐）".to_string(),
            Locale::ZhTw => "自動辨識（推薦）".to_string(),
            _ => "Auto-detect (recommended)".to_string(),
        }
    } else if let Some((prof, cfg)) = &resolved_image {
        format!("{} · {}", prof.name, cfg.model)
    } else {
        settings.image_gen.model.clone()
    };
    let mut img_candidates: Vec<(Option<String>, String, String, bool)> = Vec::new();
    for d in &detected_images {
        img_candidates.push((
            Some(d.profile_id.clone()),
            d.profile_name.clone(),
            d.model.clone(),
            true,
        ));
    }
    for p in &settings.profiles {
        for m in p.available_models.iter().chain(std::iter::once(&p.model)) {
            let trimmed = m.trim();
            if trimmed.is_empty()
                || img_candidates
                    .iter()
                    .any(|(pid, _, mm, _)| pid.as_deref() == Some(p.id.as_str()) && mm == trimmed)
            {
                continue;
            }
            img_candidates.push((
                Some(p.id.clone()),
                p.name.clone(),
                trimmed.to_string(),
                false,
            ));
        }
    }
    let img_cb_menu = actions.set_image_gen_target.clone();
    let img_picker_btn = Button::new("studio-img-model-picker")
        .small()
        .outline()
        .tab_stop(true)
        .h(px(tokens.form_control_height()))
        .px(px(10.))
        .rounded(px(ITEM_RADIUS))
        .bg(tokens.surface_deep)
        .border_color(tokens.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .max_w(px(280.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary)
                        .child(img_picker_label),
                )
                .child(Icons::chevron_down(12., tokens.text_muted)),
        )
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
            let cb_auto = img_cb_menu.clone();
            let auto_lbl = match locale {
                Locale::ZhCn => "自动识别（推荐）",
                Locale::ZhTw => "自動辨識（推薦）",
                _ => "Auto-detect (recommended)",
            };
            menu = menu.item(PopupMenuItem::new(auto_lbl).checked(img_auto).on_click(
                move |_, w, cx| {
                    if let Some(cb) = &cb_auto {
                        cb(None, String::new(), w, cx);
                    }
                },
            ));
            for (pid, pname, model, detected) in &img_candidates {
                let tag = if *detected {
                    match locale {
                        Locale::ZhCn => "[生图] ",
                        Locale::ZhTw => "[生圖] ",
                        _ => "[Image] ",
                    }
                } else {
                    ""
                };
                let cb = img_cb_menu.clone();
                let pid_c = pid.clone();
                let model_c = model.clone();
                let item_label = format!("{tag}{pname} · {model}");
                menu = menu.item(PopupMenuItem::new(item_label).on_click(move |_, w, cx| {
                    if let Some(cb) = &cb {
                        cb(pid_c.clone(), model_c.clone(), w, cx);
                    }
                }));
            }
            menu
        });

    let save_img = actions.clone();
    let image_gen_card = settings_card(tokens)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            Label::new(t(locale, TextKey::ImageGenTitle))
                                .id("studio-img-heading")
                                .text_size(tokens.ui_text(TEXT_UI_PX))
                                .text_color(tokens.text_primary),
                        )
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(if resolved_image.is_some() {
                                    tokens.status_ok
                                } else {
                                    tokens.text_muted
                                })
                                .child(img_status),
                        ),
                )
                .child(img_picker_btn),
        )
        .child(
            super::settings::settings_form_pair(tokens)
                .child(field(
                    "image_gen_model",
                    match locale {
                        Locale::ZhCn => "模型 ID（留空=自动识别）",
                        Locale::ZhTw => "模型 ID（留空=自動辨識）",
                        _ => "Model ID (blank = auto)",
                    },
                    &inputs.image_gen_model,
                    tokens,
                ))
                .child(field(
                    "image_gen_size",
                    t(locale, TextKey::ImageGenSizeLabel),
                    &inputs.image_gen_size,
                    tokens,
                ))
                .child(field(
                    "image_gen_quality",
                    t(locale, TextKey::ImageGenQualityLabel),
                    &inputs.image_gen_quality,
                    tokens,
                )),
        )
        .child(
            div().flex().justify_end().child(
                super::controls::form_action(Button::new("studio-img-save"), tokens)
                    .label(t(locale, TextKey::SaveAndApply))
                    .small()
                    .outline()
                    .on_click(move |_, window, cx| call(&save_img.save_ai_settings, window, cx)),
            ),
        );

    // 5. Video Generation (`VideoGenConfig`) — auto-detection + explicit picker
    let detected_videos = quench_core::detect_video_gen_models(settings);
    let resolved_video = quench_core::resolve_video_gen_target(settings);
    let vid_auto =
        settings.video_gen.profile_id.is_none() && settings.video_gen.model.trim().is_empty();
    let vid_status = match (&resolved_video, vid_auto) {
        (Some((prof, cfg)), true) => match locale {
            Locale::ZhCn => format!("自动识别并启用：{} · {}", prof.name, cfg.model),
            Locale::ZhTw => format!("自動辨識並啟用：{} · {}", prof.name, cfg.model),
            _ => format!("Auto-detected & active: {} · {}", prof.name, cfg.model),
        },
        (Some((prof, cfg)), false) => match locale {
            Locale::ZhCn => format!("已手动指定：{} · {}", prof.name, cfg.model),
            Locale::ZhTw => format!("已手動指定：{} · {}", prof.name, cfg.model),
            _ => format!("Manually selected: {} · {}", prof.name, cfg.model),
        },
        (None, _) => match locale {
            Locale::ZhCn => "未在已添加服务中检测到视频生成模型（可先添加或手动填写）".to_string(),
            Locale::ZhTw => "未在已新增服務中偵測到影片生成模型（可先新增或手動填寫）".to_string(),
            _ => "No video model detected yet (add a provider or enter a model ID manually)"
                .to_string(),
        },
    };
    let vid_picker_label = if vid_auto {
        match locale {
            Locale::ZhCn => "自动识别（推荐）".to_string(),
            Locale::ZhTw => "自動辨識（推薦）".to_string(),
            _ => "Auto-detect (recommended)".to_string(),
        }
    } else if let Some((prof, cfg)) = &resolved_video {
        format!("{} · {}", prof.name, cfg.model)
    } else {
        settings.video_gen.model.clone()
    };
    let mut vid_candidates: Vec<(Option<String>, String, String, bool)> = Vec::new();
    for d in &detected_videos {
        vid_candidates.push((
            Some(d.profile_id.clone()),
            d.profile_name.clone(),
            d.model.clone(),
            true,
        ));
    }
    for p in &settings.profiles {
        for m in p.available_models.iter().chain(std::iter::once(&p.model)) {
            let trimmed = m.trim();
            if trimmed.is_empty()
                || vid_candidates
                    .iter()
                    .any(|(pid, _, mm, _)| pid.as_deref() == Some(p.id.as_str()) && mm == trimmed)
            {
                continue;
            }
            vid_candidates.push((
                Some(p.id.clone()),
                p.name.clone(),
                trimmed.to_string(),
                false,
            ));
        }
    }
    let vid_cb_menu = actions.set_video_gen_target.clone();
    let vid_picker_btn = Button::new("studio-vid-model-picker")
        .small()
        .outline()
        .tab_stop(true)
        .h(px(tokens.form_control_height()))
        .px(px(10.))
        .rounded(px(ITEM_RADIUS))
        .bg(tokens.surface_deep)
        .border_color(tokens.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .max_w(px(280.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_primary)
                        .child(vid_picker_label),
                )
                .child(Icons::chevron_down(12., tokens.text_muted)),
        )
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
            let cb_auto = vid_cb_menu.clone();
            let auto_lbl = match locale {
                Locale::ZhCn => "自动识别（推荐）",
                Locale::ZhTw => "自動辨識（推薦）",
                _ => "Auto-detect (recommended)",
            };
            menu = menu.item(PopupMenuItem::new(auto_lbl).checked(vid_auto).on_click(
                move |_, w, cx| {
                    if let Some(cb) = &cb_auto {
                        cb(None, String::new(), w, cx);
                    }
                },
            ));
            for (pid, pname, model, detected) in &vid_candidates {
                let tag = if *detected {
                    match locale {
                        Locale::ZhCn => "[视频] ",
                        Locale::ZhTw => "[影片] ",
                        _ => "[Video] ",
                    }
                } else {
                    ""
                };
                let cb = vid_cb_menu.clone();
                let pid_c = pid.clone();
                let model_c = model.clone();
                let item_label = format!("{tag}{pname} · {model}");
                menu = menu.item(PopupMenuItem::new(item_label).on_click(move |_, w, cx| {
                    if let Some(cb) = &cb {
                        cb(pid_c.clone(), model_c.clone(), w, cx);
                    }
                }));
            }
            menu
        });
    let save_vid = actions.clone();
    let video_gen_card = settings_card(tokens)
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            Label::new(match locale {
                                Locale::ZhCn => "视频生成",
                                Locale::ZhTw => "影片生成",
                                _ => "Video generation",
                            })
                            .id("studio-vid-heading")
                            .text_size(tokens.ui_text(TEXT_UI_PX))
                            .text_color(tokens.text_primary),
                        )
                        .child(
                            div()
                                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                .text_color(if resolved_video.is_some() {
                                    tokens.status_ok
                                } else {
                                    tokens.text_muted
                                })
                                .child(vid_status),
                        ),
                )
                .child(vid_picker_btn),
        )
        .child(
            super::settings::settings_form_pair(tokens)
                .child(field(
                    "video_gen_model",
                    match locale {
                        Locale::ZhCn => "模型 ID（留空=自动识别）",
                        Locale::ZhTw => "模型 ID（留空=自動辨識）",
                        _ => "Model ID (blank = auto)",
                    },
                    &inputs.video_gen_model,
                    tokens,
                ))
                .child(field(
                    "video_gen_size",
                    match locale {
                        Locale::ZhCn => "分辨率",
                        Locale::ZhTw => "解析度",
                        _ => "Resolution",
                    },
                    &inputs.video_gen_size,
                    tokens,
                ))
                .child(field(
                    "video_gen_duration",
                    match locale {
                        Locale::ZhCn => "时长（秒，可选）",
                        Locale::ZhTw => "時長（秒，可選）",
                        _ => "Duration (secs, optional)",
                    },
                    &inputs.video_gen_duration,
                    tokens,
                )),
        )
        .child(
            div().flex().justify_end().child(
                super::controls::form_action(Button::new("studio-vid-save"), tokens)
                    .label(t(locale, TextKey::SaveAndApply))
                    .small()
                    .outline()
                    .on_click(move |_, window, cx| call(&save_vid.save_ai_settings, window, cx)),
            ),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(defaults_card)
        .child(sessions_card)
        .child(quench_settings_card)
        .child(web_search_card)
        .child(acp_card)
        .child(tool_budget_card)
        .child(image_gen_card)
        .child(video_gen_card)
}

/// Renders speech-to-text model and optional local Whisper controls.
pub fn render_voice(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let use_local = settings.voice.use_local_whisper;
    let a_whisper = actions.clone();
    let save_voice = actions.clone();
    let managed_path = quench_core::voice::managed::existing_root()
        .ok()
        .flatten()
        .or_else(|| quench_core::voice::managed::default_root().ok());
    let present = managed_path
        .as_ref()
        .is_some_and(|p| quench_core::voice::managed::present(p));
    let location = managed_path
        .as_ref()
        .map(|p| {
            quench_core::voice::managed::location(p)
                .display()
                .to_string()
        })
        .unwrap_or_default();
    let zh = matches!(locale, Locale::ZhCn | Locale::ZhTw);
    let tr = |cn: &'static str, en: &'static str| if zh { cn } else { en };
    let deploy = actions.clone();
    let remove = actions.clone();
    let cancel = actions.clone();
    let test = actions.clone();
    let managed = actions.clone();
    let manual = actions.clone();
    let supported = quench_core::voice::managed::SUPPORTED;
    let busy = actions.voice_deploy_busy;
    let controls_disabled = busy || actions.voice_capture_busy;
    let managed_card=div().flex().flex_col().gap(px(10.0)).p(px(12.)).rounded(px(CARD_RADIUS)).border_1().border_color(tokens.border)
        .child(Label::new(tr("本地语音 · Whisper tiny（多语言）","Local voice · multilingual Whisper tiny")).text_color(tokens.text_primary))
        .child(div().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_muted)
            .child(tr("Windows x64 CPU：约 82 MB 下载。固定版本与 SHA-256 校验；部署后转录在本机完成，不上传录音。","Windows x64 CPU: approximately 82 MB download. Pinned version and SHA-256 verification; recording stays on this machine during local transcription.")))
        .child(div().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_muted).child(location))
        .child(div().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_secondary).child(
            if busy {format!("{} {:.1} / ~82 MB", tr("处理中","Working"),actions.voice_deploy_bytes as f64/1_000_000.)}
            else if present {tr("已部署 · 可直接使用","Installed · ready to select").into()}else if !supported{tr("此系统请手工配置","Manual setup on this platform").into()}else{tr("未部署","Not installed").into()}))
        .when_some(actions.voice_deploy_error.clone(), |el,e|el.child(div().relative().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.status_error).child(e).with_animation("voice-deploy-err-in", crate::motion::pop_in(), |el, p| el.top(px(crate::motion::slide_up(p, 4.0))).opacity(crate::motion::settle_opacity(p)))))
        .when(actions.voice_remove_confirm, |el|el.child(div().relative().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.status_error)
            .child(tr("确认删除 Quench 部署的运行时及模型？手工模型和目录不会被修改。","Remove only Quench-managed runtime and model? Manual files and paths are unchanged."))
            .with_animation("voice-remove-confirm-in", crate::motion::pop_in(), |el, p| el.top(px(crate::motion::slide_down(p, 4.0))).opacity(crate::motion::settle_opacity(p)))))
        .child(div().flex().flex_wrap().gap(px(8.))
            .when(!present && supported && !busy,|el|el.child(super::controls::form_action(Button::new("voice-deploy"),tokens).label(tr("一键部署","Deploy locally")).primary().disabled(controls_disabled).on_click(move|_,w,cx|call(&deploy.deploy_voice,w,cx))))
            .when(present && !busy,|el|el.child(super::controls::form_action(Button::new("voice-use-managed"),tokens).label(if settings.voice.use_managed_whisper&&use_local{tr("正在使用","Selected")}else{tr("使用本地部署","Use managed model")}).disabled(controls_disabled).on_click(move|_,w,cx|call(&managed.use_managed_voice,w,cx)))
                .child(super::controls::form_action(Button::new("voice-remove-managed"),tokens).label(if actions.voice_remove_confirm{tr("确认删除部署","Confirm removal")}else{tr("删除部署","Remove deployment")}).disabled(controls_disabled).on_click(move|_,w,cx|call(&remove.remove_voice,w,cx))))
            .when(busy||actions.voice_remove_confirm,|el|el.child(super::controls::form_action(Button::new("voice-deploy-cancel"),tokens).label(tr("取消","Cancel")).on_click(move|_,w,cx|call(&cancel.cancel_voice_deploy,w,cx))))
            .child(super::controls::form_action(Button::new("voice-use-manual"),tokens).label(tr("使用手工路径","Use manual paths")).disabled(controls_disabled).on_click(move|_,w,cx|call(&manual.use_manual_voice,w,cx))));

    settings_card(tokens)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    Label::new(t(locale, TextKey::VoiceTitle))
                        .id("studio-voice-heading")
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(t(locale, TextKey::VoiceUseLocalLabel))
                        .child(
                            AnimatedSwitch::new("studio-voice-local-toggle")
                                .accessibility_label(t(locale, TextKey::VoiceUseLocalLabel))
                                .checked(use_local)
                                .on_change(move |next, window, cx| {
                                    if let Some(cb) = &a_whisper.toggle_local_whisper {
                                        cb(*next, window, cx);
                                    }
                                }),
                        ),
                ),
        )
        .child(managed_card)
        .child(div().text_size(tokens.ui_text(TEXT_SMALL_PX)).text_color(tokens.text_muted).child(tr("远端模式：选择 OpenAI 兼容供应商（模型供应商中设置 API 地址和密钥），这里填写独立的转录模型名称。停止录音后才向已选服务发送音频，不会自动发送转录文字。","Remote mode: configure an OpenAI-compatible provider URL and key in Providers; set its separate transcription model below. Audio is sent only after stopping recording; transcribed text is not submitted automatically.")))
        .child(
            super::settings::settings_form_pair(tokens)
                .child(field(
                    "voice_stt_model",
                    t(locale, TextKey::VoiceSttModelLabel),
                    &inputs.voice_stt_model,
                    tokens,
                ))
                .child(field(
                    "voice_language",
                    t(locale, TextKey::VoiceLanguageLabel),
                    &inputs.voice_language,
                    tokens,
                )),
        )
        .child(
            super::settings::settings_form_pair(tokens)
                .child(field(
                    "voice_local_bin",
                    t(locale, TextKey::VoiceLocalBinLabel),
                    &inputs.voice_local_bin,
                    tokens,
                ))
                .child(field(
                    "voice_local_model",
                    t(locale, TextKey::VoiceLocalModelLabel),
                    &inputs.voice_local_model,
                    tokens,
                )),
        )
        .when(!use_local, |el| el.child(div().flex().flex_col().gap(px(6.)).child(super::controls::form_action(Button::new("studio-voice-test"),tokens)
            .label(if actions.voice_test_busy{tr("测试中…","Testing…")}else{tr("测试已保存的设置（发送 1 秒静音）","Test saved settings (send 1 second of silence)")}).disabled(controls_disabled).on_click(move|_,w,cx|call(&test.test_voice,w,cx)))
            .when_some(actions.voice_test_result.clone(),|el,r|el.child(div().relative().text_size(tokens.ui_text(TEXT_SMALL_PX)).child(match r{Ok(())=>tr("连接成功：转录服务已返回响应","Connection succeeded: transcription endpoint responded").to_owned(),Err(e)=>e}).with_animation("voice-test-res-in", crate::motion::pop_in(), |el, p| el.top(px(crate::motion::slide_up(p, 4.0))).opacity(crate::motion::settle_opacity(p)))))))
        .child(
            div().flex().justify_end().child(
                super::controls::form_action(Button::new("studio-voice-save"), tokens)
                    .label(t(locale, TextKey::SaveAndApply))
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| call(&save_voice.save_ai_settings, window, cx)),
            ),
        )
}

/// Renders `close_to_tray` and `keep_awake` desktop toggle cards for `SettingsTab::Appearance`.
pub fn render_desktop_behavior_cards(
    locale: Locale,
    close_to_tray: bool,
    keep_awake: bool,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let a_tray = actions.clone();
    let a_awake = actions.clone();
    div()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .w_full()
        .child(
            settings_card(tokens).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                Label::new(t(locale, TextKey::CloseToTrayLabel))
                                    .id("studio-tray-lbl")
                                    .text_size(tokens.ui_text(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(t(locale, TextKey::CloseToTrayDesc))
                                    .id("studio-tray-desc")
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            ),
                    )
                    .child(
                        Button::new("studio-toggle-tray")
                            .label(if close_to_tray {
                                t(locale, TextKey::EnabledLabel)
                            } else {
                                t(locale, TextKey::DisabledLabel)
                            })
                            .small()
                            .outline()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &a_tray.set_close_to_tray {
                                    cb(!close_to_tray, window, cx);
                                }
                            }),
                    ),
            ),
        )
        .child(
            settings_card(tokens).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                Label::new(t(locale, TextKey::KeepAwakeLabel))
                                    .id("studio-awake-lbl")
                                    .text_size(tokens.ui_text(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(t(locale, TextKey::KeepAwakeDesc))
                                    .id("studio-awake-desc")
                                    .text_size(tokens.ui_text(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            ),
                    )
                    .child(
                        Button::new("studio-toggle-awake")
                            .label(if keep_awake {
                                t(locale, TextKey::EnabledLabel)
                            } else {
                                t(locale, TextKey::DisabledLabel)
                            })
                            .small()
                            .outline()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &a_awake.set_keep_awake {
                                    cb(!keep_awake, window, cx);
                                }
                            }),
                    ),
            ),
        )
}

/// Renders `TurnPermissionCeiling` + `external_path_grants` cards for `SettingsTab::Tools`.
pub fn render_safety_ceiling_and_grants(
    locale: Locale,
    ceiling: TurnPermissionCeiling,
    grants: &[std::path::PathBuf],
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let mut ceiling_chips = div().flex().flex_row().flex_wrap().gap(px(6.0));
    for (variant, key) in [
        (
            TurnPermissionCeiling::ReadOnly,
            TextKey::TurnCeilingReadOnly,
        ),
        (
            TurnPermissionCeiling::AllowEdits,
            TextKey::TurnCeilingAllowEdits,
        ),
        (TurnPermissionCeiling::Full, TextKey::TurnCeilingFull),
    ] {
        let a = actions.clone();
        ceiling_chips = ceiling_chips.child(tool_choice_chip(
            SharedString::from(format!("studio-ceiling-{}", variant.as_str())),
            SharedString::from(t(locale, key)),
            ceiling == variant,
            tokens,
            move |window, cx| {
                if let Some(cb) = &a.set_turn_ceiling {
                    cb(variant, window, cx);
                }
            },
        ));
    }

    let ceiling_card = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .p(px(12.0))
        .rounded(px(CARD_RADIUS))
        .bg(tokens.surface_deep)
        .child(
            Label::new(t(locale, TextKey::TurnCeilingTitle))
                .id("studio-ceiling-title")
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
        )
        .child(ceiling_chips);

    let mut grants_card = div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .p(px(12.0))
        .rounded(px(CARD_RADIUS))
        .bg(tokens.surface_deep)
        .child(
            Label::new(t(locale, TextKey::ExternalGrantsTitle))
                .id("studio-grants-title")
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
        );
    if grants.is_empty() {
        grants_card = grants_card.child(
            Label::new(t(locale, TextKey::ExternalGrantsEmpty))
                .id("studio-grants-empty")
                .text_size(tokens.ui_text(TEXT_MICRO_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, path) in grants.iter().enumerate() {
            let rm_path = path.to_string_lossy().into_owned();
            let a_rm = actions.clone();
            grants_card = grants_card.child(
                div()
                    .id(SharedString::from(format!("studio-grant-row-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.canvas)
                    .child(
                        Label::new(SharedString::from(rm_path.clone()))
                            .id(SharedString::from(format!("studio-grant-path-{idx}")))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(tokens.ui_text(TEXT_MICRO_PX))
                            .text_color(tokens.text_secondary),
                    )
                    .child(
                        Button::new(SharedString::from(format!("studio-grant-del-{idx}")))
                            .icon(Icons::trash(11.0, tokens.status_error))
                            .xsmall()
                            .ghost()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &a_rm.remove_external_grant {
                                    cb(rm_path.clone(), window, cx);
                                }
                            }),
                    ),
            );
        }
    }
    let a_add = actions.clone();
    grants_card = grants_card.child(
        div()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(8.0))
            .child(field(
                "external_grant_path",
                t(locale, TextKey::AddPathGrantLabel),
                &inputs.external_grant_path,
                tokens,
            ))
            .child(
                super::controls::form_action(Button::new("studio-grant-add-btn"), tokens)
                    .icon(Icons::plus(12.0, tokens.text_primary))
                    .label(t(locale, TextKey::AddPathGrantLabel))
                    .small()
                    .outline()
                    .on_click(move |_, window, cx| call(&a_add.add_external_grant, window, cx)),
            ),
    );

    div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .w_full()
        .child(ceiling_card)
        .child(grants_card)
}

/// Renders the Workspace → Import tab (`SettingsTab::Import`).
pub fn render_import_tab(
    locale: Locale,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let a_import = actions.clone();
    settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::ImportSession))
                .id("studio-import-title")
                .text_size(tokens.ui_text(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            Label::new("Claude Code · Codex · Cursor · OpenCode · PI-Desktop · Quench JSONL")
                .id("studio-import-sources")
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        )
        .child(
            div().flex().flex_row().gap(px(8.0)).pt(px(4.0)).child(
                super::controls::form_action(Button::new("studio-import-open"), tokens)
                    .icon(Icons::download(13.0, tokens.accent_fg))
                    .label(t(locale, TextKey::ImportSession))
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| call(&a_import.open_import_dialog, window, cx)),
            ),
        )
}

#[cfg(test)]
mod overview_tests {
    use super::service_endpoint_host;

    #[test]
    fn endpoint_preview_does_not_show_url_credentials_or_request_path() {
        assert_eq!(
            service_endpoint_host(
                "https://test-user:fake-value@models.example:9443/v1?private=test"
            ),
            Some("models.example:9443"),
        );
        assert_eq!(
            service_endpoint_host("http://[::1]:8080/v1"),
            Some("[::1]:8080")
        );
        assert_eq!(service_endpoint_host("incomplete.example"), None);
    }
}
