//! Per-server management card. Connection data is displayed only as non-secret metadata.
use super::*;

fn problem(locale: Locale, raw: &str) -> &'static str {
    let hint = raw.to_ascii_lowercase();
    if ["401", "403", "oauth", "auth", "token"]
        .iter()
        .any(|x| hint.contains(x))
    {
        model_copy(
            locale,
            "Authorization failed. Check the saved credentials or sign in again.",
            "授权失败，请检查凭证或重新登录。",
            "授權失敗，請檢查憑證或重新登入。",
        )
    } else if hint.contains("time") {
        model_copy(
            locale,
            "Connection timed out. Check availability and retry.",
            "连接超时，请检查服务是否可用后重试。",
            "連線逾時，請檢查服務是否可用後重試。",
        )
    } else {
        model_copy(
            locale,
            "Could not connect. Check the command or endpoint, then test again.",
            "连接失败，请检查启动命令或服务地址后重新测试。",
            "連線失敗，請檢查啟動命令或服務位址後重新測試。",
        )
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn server_card(
    locale: Locale,
    idx: usize,
    server: &quench_core::McpServerConfig,
    failure: Option<&str>,
    oauth: Option<&crate::bridge::McpOAuthStatus>,
    probe: Option<&Option<Result<usize, String>>>,
    actions: &Rc<SettingsActions>,
    tokens: &ThemeTokens,
) -> impl IntoElement + use<> {
    use crate::bridge::McpOAuthStatus;
    let name = server.name.clone();
    let http = server.is_http();
    let disabled = server.disabled;
    let expanded = actions.mcp_details.as_deref() == Some(name.as_str());
    let confirm = actions.mcp_confirm_delete.as_deref() == Some(name.as_str());
    let busy = actions.mcp_admin_busy;
    let testing = matches!(probe, Some(None));
    let pending = matches!(oauth, Some(McpOAuthStatus::Pending));
    let signed = matches!(oauth, Some(McpOAuthStatus::SignedIn));
    let fail = if disabled {
        None
    } else {
        match probe {
            Some(Some(Err(e))) => Some(e.as_str()),
            Some(_) => None,
            None => failure,
        }
    };
    let state = if disabled {
        model_copy(locale, "Disabled", "已停用", "已停用")
    } else if testing {
        t(locale, TextKey::TestingConnection)
    } else if fail.is_some() {
        model_copy(locale, "Needs attention", "需要检查", "需要檢查")
    } else {
        model_copy(locale, "Enabled", "已启用", "已啟用")
    };
    let ink = if disabled {
        tokens.text_muted
    } else if fail.is_some() {
        tokens.status_error
    } else if testing {
        tokens.status_approval
    } else {
        tokens.status_ok
    };
    let btn = |id: &'static str, label: &'static str, cb: Option<ProfileHandler>| {
        let name = name.clone();
        let id = format!("mcp-{id}-{idx}");
        super::super::controls::form_action(Button::new(SharedString::from(id.clone())), tokens)
            .debug_selector(move || id.clone())
            .small()
            .outline()
            .label(label)
            .tab_stop(true)
            .disabled(cb.is_none() || busy)
            .on_click(move |_, w, c| {
                if let Some(f) = &cb {
                    f(name.clone(), w, c)
                }
            })
    };
    let details = if expanded {
        model_copy(locale, "Hide details", "收起详情", "收合詳細資料")
    } else {
        model_copy(locale, "Details", "查看详情", "詳細資料")
    };
    let controls = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .child(btn(
            "edit",
            t(locale, TextKey::EditLabel),
            actions.edit_mcp_server.clone(),
        ))
        .child(btn(
            "toggle",
            if disabled {
                model_copy(locale, "Enable", "启用", "啟用")
            } else {
                model_copy(locale, "Disable", "停用", "停用")
            },
            actions.toggle_mcp_enabled.clone(),
        ))
        .child(btn("details", details, actions.show_mcp_details.clone()));
    let mark = div()
        .flex_none()
        .size(px(38.))
        .rounded(px(8.))
        .bg(if disabled {
            tokens.tile
        } else {
            tokens.accent_tint
        })
        .flex()
        .items_center()
        .justify_center()
        .child(if http {
            Icons::globe(
                18.,
                if disabled {
                    tokens.text_muted
                } else {
                    tokens.accent
                },
            )
        } else {
            Icons::square_terminal(18., tokens.accent)
        });
    let head = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(mark)
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    Label::new(SharedString::from(name.clone()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(tokens.ui_text(TEXT_UI_PX))
                        .text_color(tokens.text_primary),
                )
                .child(
                    Label::new(SharedString::from(server.management_target()))
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_size(tokens.ui_text(TEXT_SMALL_PX))
                        .text_color(tokens.text_secondary),
                ),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded_full()
                .bg(ink.opacity(0.10))
                .px(px(9.))
                .py(px(4.))
                .child({
                    let dot = div().size(px(6.)).rounded_full().bg(ink);
                    if testing {
                        dot.with_animation(
                            ElementId::Name(format!("mcp-testing-pulse-{idx}").into()),
                            crate::motion::pulse(),
                            |el, p| el.opacity(p),
                        )
                        .into_any_element()
                    } else {
                        dot.into_any_element()
                    }
                })
                .child(
                    Label::new(state)
                        .text_size(tokens.ui_text(TEXT_MICRO_PX))
                        .text_color(ink),
                ),
        );
    let mut card = div()
        .id(SharedString::from(format!("mcp-server-card-{idx}")))
        .debug_selector(move || format!("local-mcp-{idx}"))
        .w_full()
        .flex_none()
        .min_w(px(0.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .p(px(16.))
        .rounded(px(8.))
        .bg(tokens.surface)
        .border_1()
        .border_color(tokens.border_subtle)
        .child(head)
        .child(controls);
    if let Some(msg) = fail {
        card = card.child(
            div()
                .w_full()
                .min_w(px(0.))
                .child(problem(locale, msg))
                .whitespace_normal()
                .text_color(tokens.status_error)
                .text_size(tokens.ui_text(TEXT_SMALL_PX))
                .relative()
                .with_animation(
                    ElementId::Name(format!("mcp-fail-in-{idx}").into()),
                    crate::motion::pop_in(),
                    |el, p| {
                        el.top(px(crate::motion::slide_up(p, 3.0)))
                            .opacity(crate::motion::settle_opacity(p))
                    },
                ),
        );
    }
    if !disabled && let Some(Some(Ok(count))) = probe {
        card = card.child(
            Label::new(SharedString::from(match locale {
                Locale::ZhCn | Locale::ZhTw => format!("已连接 · {count} 个工具"),
                _ => format!("Connection verified · {count} tools"),
            }))
            .text_color(tokens.status_ok)
            .text_size(tokens.ui_text(TEXT_SMALL_PX))
            .relative()
            .with_animation(
                ElementId::Name(format!("mcp-ok-in-{idx}").into()),
                crate::motion::pop_in(),
                |el, p| {
                    el.top(px(crate::motion::slide_up(p, 3.0)))
                        .opacity(crate::motion::settle_opacity(p))
                },
            ),
        );
    }
    if expanded {
        let count = if http {
            server.headers.len()
        } else {
            server.env.len()
        };
        let kind = if http { "HTTP" } else { "stdio" };
        let keys_label = if http {
            model_copy(locale, "HTTP headers", "请求头", "請求標頭")
        } else {
            model_copy(locale, "Environment variables", "环境变量", "環境變數")
        };
        let args_label = model_copy(locale, "Arguments", "启动参数", "啟動參數");
        let disabled_label = model_copy(locale, "Blocked tools", "停用工具", "停用工具");
        let meta = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .child(value_badge(kind, false, tokens))
            .child(value_badge(
                format!("{keys_label} · {count}"),
                false,
                tokens,
            ))
            .when(!http, |el| {
                el.child(value_badge(
                    format!("{args_label} · {}", server.args.len()),
                    false,
                    tokens,
                ))
            })
            .when(!server.disabled_tools.is_empty(), |el| {
                el.child(value_badge(
                    format!("{disabled_label} · {}", server.disabled_tools.len()),
                    false,
                    tokens,
                ))
            });
        let mut commands = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .child(btn(
                "test",
                t(locale, TextKey::TestConnection),
                (!disabled && !testing)
                    .then(|| actions.test_mcp_server.clone())
                    .flatten(),
            ));
        if http && !disabled {
            let label = if pending {
                model_copy(locale, "Cancel sign-in", "取消登录", "取消登入")
            } else if signed {
                model_copy(locale, "Disconnect OAuth", "退出 OAuth", "登出 OAuth")
            } else {
                model_copy(locale, "Sign in with OAuth", "OAuth 登录", "OAuth 登入")
            };
            commands = commands.child(btn(
                "oauth",
                label,
                if pending || signed {
                    actions.disconnect_mcp_oauth.clone()
                } else {
                    actions.start_mcp_oauth.clone()
                },
            ));
        }
        commands = commands.child(
            btn(
                "del",
                t(locale, TextKey::Delete),
                actions.remove_mcp_server.clone(),
            )
            .disabled(busy || confirm),
        );
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .pt(px(12.))
            .border_t_1()
            .border_color(tokens.border_subtle)
            .child(meta)
            .child(commands);
        if pending || signed || matches!(oauth, Some(McpOAuthStatus::Failed(_))) {
            let hint = if pending {
                model_copy(
                    locale,
                    "Complete sign-in in your browser.",
                    "请在浏览器中完成登录。",
                    "請在瀏覽器中完成登入。",
                )
            } else if signed {
                model_copy(
                    locale,
                    "Signed in for this app run.",
                    "本次运行已授权。",
                    "本次執行已授權。",
                )
            } else {
                model_copy(
                    locale,
                    "Sign-in failed. Check authorization and retry.",
                    "登录失败，请检查授权后重试。",
                    "登入失敗，請檢查授權後重試。",
                )
            };
            body = body.child(
                div()
                    .w_full()
                    .min_w(px(0.))
                    .child(hint)
                    .whitespace_normal()
                    .text_size(tokens.ui_text(TEXT_SMALL_PX))
                    .text_color(tokens.text_secondary),
            );
        }
        if confirm {
            let cancel = actions.cancel_mcp_delete.clone();
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(tokens.status_error.opacity(0.07))
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.))
                            .child(model_copy(
                                locale,
                                "Remove this server and its saved connection settings?",
                                "删除该服务及其保存的连接配置？",
                                "刪除該服務及其儲存的連線設定？",
                            ))
                            .whitespace_normal()
                            .text_color(tokens.text_primary),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(btn(
                                "confirm-delete",
                                model_copy(locale, "Confirm removal", "确认删除", "確認刪除"),
                                actions.remove_mcp_server.clone(),
                            ))
                            .child(
                                super::super::controls::form_action(
                                    Button::new(SharedString::from(format!(
                                        "mcp-cancel-delete-{idx}"
                                    ))),
                                    tokens,
                                )
                                .label(t(locale, TextKey::PromptCancel))
                                .ghost()
                                .on_click(move |_, w, c| call(&cancel, w, c)),
                            ),
                    )
                    .relative()
                    .with_animation(
                        ElementId::Name(format!("mcp-confirm-in-{idx}").into()),
                        crate::motion::pop_in(),
                        |el, p| {
                            el.top(px(crate::motion::slide_down(p, 4.0)))
                                .opacity(crate::motion::disclosure_opacity(p))
                        },
                    ),
            );
        }
        card = card.child(body.relative().with_animation(
            ElementId::Name(format!("mcp-details-in-{idx}").into()),
            crate::motion::pop_in(),
            |el, p| {
                el.top(px(crate::motion::slide_down(p, 4.0)))
                    .opacity(crate::motion::disclosure_opacity(p))
            },
        ));
    }
    card
}

#[cfg(all(test, feature = "ui-test-support"))]
mod visual_tests {
    use super::*;
    use gpui_kit::{Render, TestAppContext, base::Root};
    struct Manager {
        inputs: SettingsInputs,
        settings: AppSettings,
        expanded: bool,
        confirm: bool,
        events: Rc<RefCell<Vec<String>>>,
    }
    impl Render for Manager {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let handler = |what: &'static str| -> ProfileHandler {
                let weak = cx.weak_entity();
                Rc::new(move |name, _, cx| {
                    let _ = weak.update(cx, |v, cx| {
                        assert_eq!(name, "fixture");
                        v.events.borrow_mut().push(what.to_owned());
                        match what {
                            "details" => v.expanded = !v.expanded,
                            "toggle" => {
                                v.settings.mcp_servers[0].disabled =
                                    !v.settings.mcp_servers[0].disabled
                            }
                            "delete" if v.confirm => v.settings.mcp_servers.clear(),
                            "delete" => v.confirm = true,
                            _ => {}
                        }
                        cx.notify();
                    });
                })
            };
            let actions = Rc::new(SettingsActions {
                show_mcp_details: Some(handler("details")),
                toggle_mcp_enabled: Some(handler("toggle")),
                edit_mcp_server: Some(handler("edit")),
                remove_mcp_server: Some(handler("delete")),
                test_mcp_server: Some(handler("test")),
                mcp_details: self.expanded.then(|| "fixture".into()),
                mcp_confirm_delete: self.confirm.then(|| "fixture".into()),
                ..Default::default()
            });
            div().w(px(405.)).h(px(800.)).child(render_mcp_tab(
                Locale::ZhCn,
                &self.settings,
                0,
                &[],
                &Default::default(),
                &Default::default(),
                "",
                false,
                false,
                None,
                &self.inputs,
                &actions,
                &ThemeTokens::for_mode(UiThemeMode::PiDark),
            ))
        }
    }
    #[gpui_kit::test]
    fn mcp_manager_card_uses_touchable_controls_and_requires_confirm_to_remove(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let events = Rc::new(RefCell::new(vec![]));
        let output = events.clone();
        let (_, cx) = cx.add_window_view(move |w, cx| {
            let v = cx.new(|cx| {
                let mut server = quench_core::McpServerConfig::new(
                    "fixture",
                    "fake-mcp-never-start",
                    ["--secret=fixture"],
                )
                .with_env("TOKEN", "fake-value");
                server.disabled = true;
                let settings = AppSettings {
                    mcp_servers: vec![server],
                    ..Default::default()
                };
                let inputs = SettingsInputs::new(Locale::ZhCn, w, cx);
                inputs.load_mcp_servers(&settings, w, cx);
                assert!(
                    inputs.mcp_servers_text(cx).is_empty(),
                    "saved credentials leaked into paste field"
                );
                Manager {
                    inputs,
                    settings,
                    expanded: false,
                    confirm: false,
                    events: output,
                }
            });
            Root::new(v, w, cx)
        });
        let hint = cx
            .debug_bounds("mcp-scope-help")
            .expect("bounded responsive help");
        let new_session = cx
            .debug_bounds("mcp-new-session")
            .expect("new-session action");
        assert!(hint.size.width <= px(405.) && hint.size.height > px(0.));
        assert!(
            new_session.top() >= hint.bottom()
                && new_session.left() >= hint.left()
                && new_session.right() <= hint.right()
                && new_session.size.height >= px(32.),
            "new-session action must be fully inside the column below the hint: {hint:?}, {new_session:?}"
        );
        assert!(cx.debug_bounds("mcp-del-0").is_none());
        assert!(cx.debug_bounds("local-mcp-0").unwrap().size.height > px(90.));
        for name in [
            "mcp-details-0",
            "mcp-test-0",
            "mcp-toggle-0",
            "mcp-test-0",
            "mcp-edit-0",
            "mcp-del-0",
            "mcp-confirm-delete-0",
        ] {
            let b = cx.debug_bounds(name).expect(name);
            assert!(
                b.size.height >= px(32.),
                "{name}: action collapsed to a thin strip"
            );
            cx.simulate_click(b.center(), Default::default());
            cx.update(|w, c| w.draw(c).clear(c));
        }
        // The disabled server's first probe was not dispatched.
        assert_eq!(
            *events.borrow(),
            ["details", "toggle", "test", "edit", "delete", "delete"]
        );
        assert!(cx.debug_bounds("local-mcp-0").is_none());
    }
}
