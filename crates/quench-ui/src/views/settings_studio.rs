//! Modular Settings Studio subviews aligned with PI-Desktop's full-window settings architecture.
//!
//! Keeps [`super::settings`] focused on the studio shell and legacy tabs while hosting the
//! card-based AI Services list, Model Tuning / TLS / Vendor Accounts sections, the dedicated
//! AI & Capabilities page (`WebSearchBackend`, `ToolBudgetPolicy`, `ImageGenConfig`, `VoiceConfig`),
//! Safety Ceiling & External Path Grants, and Desktop Tray/Keep-Awake controls.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use quench_core::{
    AgentMode, AppSettings, ProviderProfile, ThinkingLevel, TurnPermissionCeiling,
    WebSearchBackend, mask_api_key,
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

/// Renders the PI-Desktop style Default Model card + AI Services stacked cards + `+ Add Service` presets.
pub fn render_providers_studio_header_and_cards(
    locale: Locale,
    settings: &AppSettings,
    editing_profile_id: Option<&str>,
    provider_editor_open: bool,
    show_presets: bool,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let active_id = settings.active_profile_id.clone();
    let active_profile = settings.active_profile();

    // 1. Default Model top summary card (matches PI-Desktop `model_zh.webp`).
    let default_label = match active_profile {
        Some(p) => format!("{} · {}", p.name, p.model),
        None => "—".to_string(),
    };
    let default_card = settings_card(tokens).child(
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
                            .text_size(px(TEXT_SMALL_PX))
                            .text_color(tokens.text_muted),
                    )
                    .child(
                        Label::new(SharedString::from(default_label))
                            .id("studio-default-model-value")
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(px(TEXT_UI_PX))
                            .text_color(tokens.text_primary),
                    ),
            )
            .child({
                let actions_ref = actions.clone();
                Button::new("studio-toggle-editor")
                    .icon(Icons::pencil(12.0, tokens.text_secondary))
                    .label(t(locale, TextKey::EditServiceTitle))
                    .small()
                    .outline()
                    .on_click(move |_, window, cx| {
                        call(&actions_ref.toggle_provider_editor, window, cx)
                    })
            }),
    );

    // 2. AI Services list card with monogram avatars, model counts, reorder, default, edit, test, delete.
    let mut service_rows = div().flex().flex_col().gap(px(8.0)).w_full();
    let total = settings.profiles.len();
    for (idx, profile) in settings.profiles.iter().enumerate() {
        let is_active = active_id.as_ref() == Some(&profile.id);
        let is_selected = editing_profile_id == Some(profile.id.as_str());
        let model_count = profile.available_models.len().max(1);
        let meta_line = format!(
            "{} · {model_count} {}",
            profile.kind.as_str(),
            t(locale, TextKey::ModelsConfiguredSuffix)
        );
        let row_bg = if is_selected && provider_editor_open {
            tokens.active
        } else {
            tokens.surface_deep
        };
        let row_border = if is_selected && provider_editor_open {
            tokens.accent
        } else {
            tokens.border_subtle
        };

        let pid_select = profile.id.clone();
        let pid_default = profile.id.clone();
        let pid_up = profile.id.clone();
        let pid_down = profile.id.clone();
        let pid_edit = profile.id.clone();
        let pid_del = profile.id.clone();
        let a_select = actions.clone();
        let a_default = actions.clone();
        let a_up = actions.clone();
        let a_down = actions.clone();
        let a_edit = actions.clone();
        let a_del = actions.clone();

        service_rows = service_rows.child(
            div()
                .id(SharedString::from(format!(
                    "studio-service-row-{}",
                    profile.id
                )))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(ITEM_RADIUS))
                .bg(row_bg)
                .border_1()
                .border_color(row_border)
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    if let Some(cb) = &a_select.select_profile {
                        cb(pid_select.clone(), window, cx);
                    }
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .min_w(px(0.0))
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .w(px(32.0))
                                .h(px(32.0))
                                .rounded(px(ITEM_RADIUS))
                                .bg(tokens.tile_deep)
                                .border_1()
                                .border_color(tokens.border_subtle)
                                .child(
                                    Label::new(SharedString::from(provider_monogram(
                                        &profile.name,
                                    )))
                                    .id(SharedString::from(format!(
                                        "studio-monogram-{}",
                                        profile.id
                                    )))
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .min_w(px(0.0))
                                .flex_1()
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            Label::new(SharedString::from(profile.name.clone()))
                                                .id(SharedString::from(format!(
                                                    "studio-svc-name-{}",
                                                    profile.id
                                                )))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis()
                                                .text_size(px(TEXT_UI_PX))
                                                .text_color(tokens.text_primary),
                                        )
                                        .children(is_active.then(|| {
                                            div()
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded(px(PILL_RADIUS))
                                                .bg(tokens.diff_add_bg)
                                                .child(
                                                    Label::new(t(locale, TextKey::DefaultBadge))
                                                        .id(SharedString::from(format!(
                                                            "studio-svc-def-{}",
                                                            profile.id
                                                        )))
                                                        .text_size(px(TEXT_MICRO_PX))
                                                        .text_color(tokens.diff_add_fg),
                                                )
                                        })),
                                )
                                .child(
                                    Label::new(SharedString::from(format!(
                                        "{} · {meta_line}",
                                        profile.model
                                    )))
                                    .id(SharedString::from(format!(
                                        "studio-svc-meta-{}",
                                        profile.id
                                    )))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .flex_row()
                        .items_center()
                        .gap(px(4.0))
                        .children((!is_active).then(|| {
                            Button::new(SharedString::from(format!("studio-set-def-{idx}")))
                                .label(t(locale, TextKey::SetAsDefault))
                                .xsmall()
                                .ghost()
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(cb) = &a_default.activate_profile_id {
                                        cb(pid_default.clone(), window, cx);
                                    }
                                })
                        }))
                        .children((idx > 0).then(|| {
                            Button::new(SharedString::from(format!("studio-up-{idx}")))
                                .icon(Icons::arrow_up(12.0, tokens.text_secondary))
                                .xsmall()
                                .ghost()
                                .tooltip(t(locale, TextKey::MoveUp))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(cb) = &a_up.move_profile {
                                        cb(pid_up.clone(), -1, window, cx);
                                    }
                                })
                        }))
                        .children((idx + 1 < total).then(|| {
                            Button::new(SharedString::from(format!("studio-down-{idx}")))
                                .icon(Icons::arrow_down(12.0, tokens.text_secondary))
                                .xsmall()
                                .ghost()
                                .tooltip(t(locale, TextKey::MoveDown))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(cb) = &a_down.move_profile {
                                        cb(pid_down.clone(), 1, window, cx);
                                    }
                                })
                        }))
                        .child(
                            Button::new(SharedString::from(format!("studio-edit-{idx}")))
                                .icon(Icons::pencil(12.0, tokens.text_secondary))
                                .xsmall()
                                .ghost()
                                .tooltip(t(locale, TextKey::EditServiceTitle))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(cb) = &a_edit.select_profile {
                                        cb(pid_edit.clone(), window, cx);
                                    }
                                }),
                        )
                        .children((total > 1).then(|| {
                            Button::new(SharedString::from(format!("studio-del-{idx}")))
                                .icon(Icons::trash(12.0, tokens.status_error))
                                .xsmall()
                                .ghost()
                                .tooltip(t(locale, TextKey::Delete))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(cb) = &a_del.delete_profile_by_id {
                                        cb(pid_del.clone(), window, cx);
                                    }
                                })
                        })),
                ),
        );
    }

    let mut presets = div().flex().flex_row().flex_wrap().gap(px(6.0)).w_full();
    for template in AppSettings::preset_templates() {
        let actions_ref = actions.clone();
        let tpl = template.clone();
        presets = presets.child(
            Button::new(SharedString::from(format!("preset-{}", template.id)))
                .label(SharedString::from(format!("+ {}", template.name)))
                .xsmall()
                .outline()
                .rounded(px(PILL_RADIUS))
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
    );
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
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary)
                        .child(t(locale, TextKey::AiServicesTitle)),
                )
                .child(add_service),
        )
        .children(show_presets.then_some(presets))
        .children((total == 0).then(|| {
            super::settings::catalog_empty(
                Icons::layers(16., tokens.text_muted),
                match locale {
                    Locale::ZhCn => "还没有 AI 服务",
                    Locale::ZhTw => "還沒有 AI 服務",
                    _ => "No AI services yet",
                },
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
        .gap(px(14.))
        .w_full()
        .child(services)
        .children(active_profile.is_some().then_some(default_card))
}

/// Renders profile capabilities, ModelTuningConfig, ProviderTlsConfig, and VendorAccounts cards.
pub fn render_provider_advanced_and_accounts(
    locale: Locale,
    settings: &AppSettings,
    editing: Option<&ProviderProfile>,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    let vision = editing.is_none_or(|p| p.supports_vision);
    let tools = editing.is_none_or(|p| p.supports_tools);
    let reasoning = editing.is_some_and(|p| p.supports_reasoning);

    let a_v = actions.clone();
    let a_t = actions.clone();
    let a_r = actions.clone();
    let capabilities_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::CapabilitiesTitle))
                .id("studio-cap-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .child(tool_choice_chip(
                    SharedString::from("studio-cap-vision"),
                    SharedString::from(t(locale, TextKey::CapabilityVision)),
                    vision,
                    tokens,
                    move |window, cx| {
                        if let Some(cb) = &a_v.toggle_profile_capability {
                            cb("vision".to_string(), !vision, window, cx);
                        }
                    },
                ))
                .child(tool_choice_chip(
                    SharedString::from("studio-cap-tools"),
                    SharedString::from(t(locale, TextKey::CapabilityTools)),
                    tools,
                    tokens,
                    move |window, cx| {
                        if let Some(cb) = &a_t.toggle_profile_capability {
                            cb("tools".to_string(), !tools, window, cx);
                        }
                    },
                ))
                .child(tool_choice_chip(
                    SharedString::from("studio-cap-reasoning"),
                    SharedString::from(t(locale, TextKey::CapabilityReasoning)),
                    reasoning,
                    tokens,
                    move |window, cx| {
                        if let Some(cb) = &a_r.toggle_profile_capability {
                            cb("reasoning".to_string(), !reasoning, window, cx);
                        }
                    },
                )),
        );

    let tuning_tls_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::ModelTuningTitle))
                .id("studio-tuning-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "tuning_max_output",
                    t(locale, TextKey::MaxOutputTokensLabel),
                    &inputs.tuning_max_output,
                    tokens,
                ))
                .child(field(
                    "tuning_temperature",
                    t(locale, TextKey::TemperatureLabel),
                    &inputs.tuning_temperature,
                    tokens,
                )),
        )
        .child(
            Label::new(t(locale, TextKey::TlsTitle))
                .id("studio-tls-heading")
                .pt(px(6.0))
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(div().flex().flex_row().w_full().child(field(
            "tls_ca_cert",
            t(locale, TextKey::CaCertPathLabel),
            &inputs.tls_ca_cert,
            tokens,
        )))
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "tls_client_pem",
                    t(locale, TextKey::ClientIdentityPemLabel),
                    &inputs.tls_client_pem,
                    tokens,
                ))
                .child(field(
                    "tls_client_pfx",
                    t(locale, TextKey::ClientPfxLabel),
                    &inputs.tls_client_pfx,
                    tokens,
                )),
        );

    // Vendor Accounts card (`AppSettings::vendor_accounts`)
    let mut vendor_card = settings_card(tokens).child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(
                Label::new(t(locale, TextKey::VendorAccountsTitle))
                    .id("studio-vendor-heading")
                    .text_size(px(TEXT_UI_PX))
                    .text_color(tokens.text_primary),
            )
            .child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded(px(PILL_RADIUS))
                    .bg(tokens.surface_deep)
                    .child(
                        Label::new(SharedString::from(
                            settings.vendor_accounts.len().to_string(),
                        ))
                        .id("studio-vendor-count")
                        .text_size(px(TEXT_MICRO_PX))
                        .text_color(tokens.text_muted),
                    ),
            ),
    );
    if settings.vendor_accounts.is_empty() {
        vendor_card = vendor_card.child(
            Label::new(t(locale, TextKey::VendorEmptyState))
                .id("studio-vendor-empty")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        );
    } else {
        for (idx, account) in settings.vendor_accounts.iter().enumerate() {
            let del_id = account.id.clone();
            let del_actions = actions.clone();
            vendor_card = vendor_card.child(
                div()
                    .id(SharedString::from(format!("studio-vendor-row-{idx}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(ITEM_RADIUS))
                    .bg(tokens.surface_deep)
                    .border_1()
                    .border_color(tokens.border_subtle)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                Label::new(SharedString::from(format!(
                                    "{} · {}",
                                    account.vendor, account.label
                                )))
                                .id(SharedString::from(format!("studio-vendor-lbl-{idx}")))
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(SharedString::from(mask_api_key(&account.access_token)))
                                    .id(SharedString::from(format!("studio-vendor-tok-{idx}")))
                                    .text_size(px(TEXT_MICRO_PX))
                                    .text_color(tokens.text_muted),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("studio-vendor-del-{idx}")))
                            .icon(Icons::trash(12.0, tokens.status_error))
                            .xsmall()
                            .ghost()
                            .on_click(move |_, window, cx| {
                                if let Some(cb) = &del_actions.remove_vendor_account {
                                    cb(del_id.clone(), window, cx);
                                }
                            }),
                    ),
            );
        }
    }
    let add_vendor_actions = actions.clone();
    vendor_card = vendor_card
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "vendor_name",
                    t(locale, TextKey::VendorLabel),
                    &inputs.vendor_name,
                    tokens,
                ))
                .child(field(
                    "vendor_label",
                    t(locale, TextKey::VendorTagLabel),
                    &inputs.vendor_label,
                    tokens,
                )),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            Label::new(t(locale, TextKey::AccessTokenLabel))
                                .id("studio-vendor-token-lbl")
                                .text_size(px(TEXT_SMALL_PX))
                                .text_color(tokens.text_secondary),
                        )
                        .child(Input::new(&inputs.vendor_token).mask_toggle()),
                )
                .child(
                    Button::new("studio-vendor-add-btn")
                        .label(t(locale, TextKey::AddVendorAccount))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&add_vendor_actions.add_vendor_account, window, cx)
                        }),
                ),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(14.0))
        .w_full()
        .child(capabilities_card)
        .child(tuning_tls_card)
        .child(vendor_card)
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
    Button::new(id)
        .small()
        .ghost()
        .tab_stop(true)
        .accessibility_label(SharedString::from(format!("{caption}: {value}")))
        .h(px(32.))
        .px(px(11.))
        .rounded(px(PILL_RADIUS))
        .bg(tokens.tile_deep)
        .child(
            div()
                .flex()
                .items_center()
                .min_w(px(0.))
                .gap(px(7.))
                .child(div().overflow_hidden().text_ellipsis().child(value))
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
    let mut track = div()
        .flex()
        .flex_wrap()
        .items_center()
        .rounded(px(PILL_RADIUS))
        .bg(tokens.tile_deep)
        .p(px(1.));
    for (mode, label) in options {
        let select = action.clone();
        track = track.child(
            Button::new(SharedString::from(format!(
                "studio-ai-default-mode-{mode:?}"
            )))
            .small()
            .ghost()
            .tab_stop(true)
            .selected(mode == current)
            .label(label)
            .h(px(30.))
            .px(px(12.))
            .rounded(px(PILL_RADIUS))
            .bg(if mode == current {
                tokens.hover
            } else {
                tokens.tile_deep
            })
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
        .text_size(px(TEXT_UI_PX))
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

/// Renders the Behavior destination without changing agent execution semantics.
pub fn render_ai_tab(
    locale: Locale,
    settings: &AppSettings,
    inputs: &SettingsInputs,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement {
    use super::settings::settings_row;
    use quench_core::PermissionMode;

    let (session_defaults, sessions, quench_defaults) = behavior_section_labels(locale);
    let mode_label = t(locale, TextKey::DefaultAgentModeLabel);
    let permission_label = t(locale, TextKey::PermissionLabel);
    let archive_label = t(locale, TextKey::SessionAutoArchiveLabel);
    let default_thinking_label = t(locale, TextKey::DefaultThinkingLabel);

    let modes = [
        (AgentMode::Agent, TextKey::ModeAgent),
        (AgentMode::Plan, TextKey::ModePlan),
        (AgentMode::Goal, TextKey::ModeGoal),
    ]
    .map(|(mode, key)| (mode, SharedString::from(t(locale, key))))
    .to_vec();
    let permissions = [
        (PermissionMode::Ask, TextKey::PermAsk),
        (PermissionMode::AcceptEdits, TextKey::PermAcceptEdits),
        (PermissionMode::Auto, TextKey::PermAuto),
    ]
    .map(|(mode, key)| (mode, SharedString::from(t(locale, key))))
    .to_vec();
    let thinking = [
        (ThinkingLevel::Off, TextKey::ThinkingOff),
        (ThinkingLevel::Low, TextKey::ThinkingLow),
        (ThinkingLevel::Medium, TextKey::ThinkingMedium),
        (ThinkingLevel::High, TextKey::ThinkingHigh),
    ]
    .map(|(level, key)| (level, SharedString::from(t(locale, key))))
    .to_vec();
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

    let defaults_card = div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(behavior_heading(
            "studio-ai-defaults-heading",
            session_defaults,
            tokens,
        ))
        .child(
            div()
                .text_size(px(TEXT_SMALL_PX))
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
                    settings.agent_mode,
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
            settings_row(
                permission_label,
                Some(SharedString::from(t(
                    locale,
                    TextKey::AgentDefaultPermissionHelp,
                ))),
                behavior_menu(
                    "studio-ai-default-permission",
                    permission_label,
                    settings.permission_mode,
                    permissions,
                    actions.set_default_permission_mode.clone(),
                    tokens,
                ),
                tokens,
            ),
            &[TextKey::PermissionLabel],
            tokens,
        ));

    let sessions_card = div()
        .flex()
        .flex_col()
        .gap(px(6.))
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

    let quench_settings_card = div()
        .flex()
        .flex_col()
        .gap(px(6.))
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
        ("duckduckgo", "DuckDuckGo"),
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
                .text_size(px(TEXT_UI_PX))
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
                        .text_size(px(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                )
                .child(backend_chips),
        )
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
                    Button::new("studio-ws-save")
                        .label(t(locale, TextKey::SaveAndApply))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| call(&save_ws.save_ai_settings, window, cx)),
                )
        }));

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
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Button::new("studio-tb-toggle")
                        .label(if budget_on {
                            t(locale, TextKey::EnabledLabel)
                        } else {
                            t(locale, TextKey::DisabledLabel)
                        })
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &a_budget.toggle_tool_budget {
                                cb(!budget_on, window, cx);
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
                    Button::new("studio-tb-save")
                        .label(t(locale, TextKey::SaveAndApply))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            call(&save_budget.save_ai_settings, window, cx)
                        }),
                ),
        );

    // 4. Image Generation (`ImageGenConfig`)
    let save_img = actions.clone();
    let image_gen_card = settings_card(tokens)
        .child(
            Label::new(t(locale, TextKey::ImageGenTitle))
                .id("studio-img-heading")
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .child(field(
                    "image_gen_model",
                    t(locale, TextKey::ImageGenModelLabel),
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
                Button::new("studio-img-save")
                    .label(t(locale, TextKey::SaveAndApply))
                    .small()
                    .outline()
                    .on_click(move |_, window, cx| call(&save_img.save_ai_settings, window, cx)),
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
        .child(tool_budget_card)
        .child(image_gen_card)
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
                        .text_size(px(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Button::new("studio-voice-local-toggle")
                        .label(SharedString::from(format!(
                            "{}: {}",
                            t(locale, TextKey::VoiceUseLocalLabel),
                            if use_local {
                                t(locale, TextKey::EnabledLabel)
                            } else {
                                t(locale, TextKey::DisabledLabel)
                            }
                        )))
                        .small()
                        .outline()
                        .on_click(move |_, window, cx| {
                            if let Some(cb) = &a_whisper.toggle_local_whisper {
                                cb(!use_local, window, cx);
                            }
                        }),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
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
            div()
                .flex()
                .flex_row()
                .gap(px(10.0))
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
        .child(
            div().flex().justify_end().child(
                Button::new("studio-voice-save")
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
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(t(locale, TextKey::CloseToTrayDesc))
                                    .id("studio-tray-desc")
                                    .text_size(px(TEXT_MICRO_PX))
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
                                    .text_size(px(TEXT_UI_PX))
                                    .text_color(tokens.text_primary),
                            )
                            .child(
                                Label::new(t(locale, TextKey::KeepAwakeDesc))
                                    .id("studio-awake-desc")
                                    .text_size(px(TEXT_MICRO_PX))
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
                .text_size(px(TEXT_SMALL_PX))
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
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_primary),
        );
    if grants.is_empty() {
        grants_card = grants_card.child(
            Label::new(t(locale, TextKey::ExternalGrantsEmpty))
                .id("studio-grants-empty")
                .text_size(px(TEXT_MICRO_PX))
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
                            .text_size(px(TEXT_MICRO_PX))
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
                Button::new("studio-grant-add-btn")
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
                .text_size(px(TEXT_UI_PX))
                .text_color(tokens.text_primary),
        )
        .child(
            Label::new("Claude Code · Codex · Cursor · OpenCode · PI-Desktop · Quench JSONL")
                .id("studio-import-sources")
                .text_size(px(TEXT_SMALL_PX))
                .text_color(tokens.text_muted),
        )
        .child(
            div().flex().flex_row().gap(px(8.0)).pt(px(4.0)).child(
                Button::new("studio-import-open")
                    .icon(Icons::download(13.0, tokens.accent_fg))
                    .label(t(locale, TextKey::ImportSession))
                    .small()
                    .primary()
                    .on_click(move |_, window, cx| call(&a_import.open_import_dialog, window, cx)),
            ),
        )
}
