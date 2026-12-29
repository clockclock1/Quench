//! Cancellable updater handoff. The UI alone owns each consent token. Native setup may
//! prepare in the background, but only a still-current attempt may grant Commit.
use super::*;
#[cfg(windows)]
use crate::update_handoff::attempt::{Attempt, Phase};
#[cfg(windows)]
use std::{
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

impl QuenchApp {
    pub(super) fn update_handoff_status(&self) -> Option<String> {
        #[cfg(windows)]
        if let Some(status) = self.update_handoff_status_at(Instant::now()) {
            return Some(status);
        }
        self.update_handoff_notice.clone()
    }

    #[cfg(windows)]
    fn update_handoff_status_at(&self, now: Instant) -> Option<String> {
        if let Some(attempt) = &self.update_attempt {
            if attempt.phase == Phase::Idle && attempt.is_forced() {
                let label = if !self.last_update_blockers.is_empty() {
                    match self.workbench.locale {
                        Locale::ZhCn => "强制更新等待关闭外部程序…",
                        Locale::ZhTw => "強制更新等待關閉外部程式…",
                        _ => "Force update waiting for external process…",
                    }
                } else {
                    match self.workbench.locale {
                        Locale::ZhCn => "正在强制关闭任务与终端并准备更新…",
                        Locale::ZhTw => "正在強制關閉工作與終端機並準備更新…",
                        _ => "Force-closing active tasks and terminals to update…",
                    }
                };
                let mut text = format!(
                    "{label} · {} / {} s",
                    attempt.elapsed(now).as_secs(),
                    attempt.phase.budget().as_secs()
                );
                if !self.last_update_blockers.is_empty() {
                    let sep = match self.workbench.locale {
                        Locale::ZhCn => {
                            format!("（阻塞项：{}）", self.last_update_blockers.join("、"))
                        }
                        Locale::ZhTw => {
                            format!("（阻擋項：{}）", self.last_update_blockers.join("、"))
                        }
                        _ => format!(" (blocking: {})", self.last_update_blockers.join(", ")),
                    };
                    text.push_str(&sep);
                }
                return Some(text);
            }
            let key = match attempt.phase {
                Phase::Verify => TextKey::UpdateStageVerify,
                Phase::Idle => TextKey::UpdateStageIdle,
                Phase::Setup => TextKey::UpdateStageSetup,
                Phase::Save => TextKey::UpdateStageSave,
            };
            let mut text = format!(
                "{} · {} / {} s",
                t(self.workbench.locale, key),
                attempt.elapsed(now).as_secs(),
                attempt.phase.budget().as_secs()
            );
            if attempt.phase == Phase::Idle && !self.last_update_blockers.is_empty() {
                let sep = match self.workbench.locale {
                    Locale::ZhCn => format!("（阻塞项：{}）", self.last_update_blockers.join("、")),
                    Locale::ZhTw => format!("（阻擋項：{}）", self.last_update_blockers.join("、")),
                    _ => format!(" (blocking: {})", self.last_update_blockers.join(", ")),
                };
                text.push_str(&sep);
            }
            return Some(text);
        }
        None
    }

    #[cfg(windows)]
    pub(super) fn handoff_is_forced(&self, flag: &Arc<AtomicBool>) -> bool {
        self.update_attempt
            .as_ref()
            .is_some_and(|a| Arc::ptr_eq(&a.flag(), flag) && a.is_forced())
    }

    pub(super) fn force_update_now(
        &mut self,
        asset: Option<quench_core::ReleaseAsset>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        if self.update_exit_lease.is_some() {
            return;
        }
        // Clear transient UI blockers so the update handoff can proceed immediately.
        self.workbench.voice_recording = false;
        self.workbench.voice_transcribing = false;
        self.workbench.provider_editor_open = false;
        self.catalog_editor = None;
        #[cfg(windows)]
        if let Some(attempt) = &self.update_attempt {
            tracing::info!(phase=?attempt.phase, "User clicked force update; closing all active work");
            attempt.force();
            cx.notify();
            return;
        }
        if let Some(asset) = asset
            && self.workbench.is_current_update(&asset)
            && self.workbench.can_install_silently(&asset)
            && let Some((staged, package)) = self.workbench.staged_update.clone()
            && staged == asset
        {
            self.update_handoff_notice = None;
            #[cfg(windows)]
            {
                self.defer_confirmed_install(asset, package, window, cx);
                if let Some(attempt) = &self.update_attempt {
                    attempt.force();
                }
            }
            #[cfg(not(windows))]
            let _ = (package, window);
            cx.notify();
        }
    }

    pub(super) fn cancel_update_before_commit(&mut self, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.update_exit_lease.is_some() {
            return;
        }
        // Drop the token first: a slow worker can never commit, even if GPUI later
        // delivers the old completion after the user has started another attempt.
        #[cfg(windows)]
        if let Some(attempt) = self.update_attempt.take() {
            tracing::info!(phase=?attempt.phase,seconds=attempt.elapsed(Instant::now()).as_secs(),"Update handoff cancelled before commit");
            drop(attempt);
        }
        self.requested_update = None;
        self.deferred_update = None;
        self.update_launching = false;
        self.last_update_blockers.clear();
        self.update_handoff_notice =
            Some(t(self.workbench.locale, TextKey::UpdateHandoffCancelled).into());
        cx.notify();
    }

    pub(super) fn cancel_update_and_return(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        if self.update_exit_lease.is_some() {
            return;
        }
        self.cancel_update_before_commit(cx);
        self.open_settings_at(SettingsTab::Info, window, cx);
    }

    pub(super) fn render_update_handoff(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let locale = self.workbench.locale;
        let tokens = ThemeTokens::for_mode(self.workbench.theme_mode);
        #[cfg(windows)]
        if self.update_exit_lease.is_some() {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(tokens.canvas)
                .child(
                    Label::new(t(locale, TextKey::UpdateStageExit)).text_color(tokens.text_primary),
                )
                .into_any_element();
        }
        let weak = cx.weak_entity();
        let weak_force = cx.weak_entity();
        #[cfg(windows)]
        let can_force = self
            .update_attempt
            .as_ref()
            .is_some_and(|a| a.phase == Phase::Idle && !a.is_forced());
        #[cfg(not(windows))]
        let can_force = false;
        update_handoff_panel(
            locale,
            &tokens,
            self.update_handoff_status().unwrap_or_default(),
            Rc::new(move |window, cx| {
                let _ = weak.update(cx, |app, cx| app.cancel_update_and_return(window, cx));
            }),
            can_force.then(|| {
                Rc::new(move |window: &mut Window, cx: &mut App| {
                    let _ = weak_force.update(cx, |app, cx| app.force_update_now(None, window, cx));
                }) as CancelHandoff
            }),
        )
        .into_any_element()
    }

    #[cfg(windows)]
    fn handoff_accepts(&self, flag: &Arc<AtomicBool>, phase: Phase) -> bool {
        self.update_attempt
            .as_ref()
            .is_some_and(|a| a.accepts(flag, phase, Instant::now()))
    }

    #[cfg(windows)]
    fn advance_handoff(
        &mut self,
        flag: &Arc<AtomicBool>,
        from: Phase,
        to: Phase,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(a) = &mut self.update_attempt {
            let now = Instant::now();
            let seconds = a.elapsed(now).as_secs();
            if a.advance(flag, from, to, now) {
                tracing::info!(?from, ?to, seconds, "Update handoff advanced");
                cx.notify();
                return true;
            }
        }
        false
    }

    #[cfg(windows)]
    fn update_launch_failure(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(a) = self.update_attempt.take() {
            tracing::warn!(phase=?a.phase,seconds=a.elapsed(Instant::now()).as_secs(),"Update handoff stopped before authorization");
        }
        self.update_launching = false;
        self.deferred_update = None;
        self.requested_update = None;
        self.workbench.update_install_failed = true;
        self.workbench.update_download_feedback = Some((false, message.clone()));
        self.notify_error_text(message, cx);
        cx.notify();
    }

    #[cfg(windows)]
    fn tick_update_handoff(
        &mut self,
        watched: &Arc<AtomicBool>,
        now: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(a) = &self.update_attempt else {
            return false;
        };
        if !Arc::ptr_eq(&a.flag(), watched) {
            return false;
        }
        if a.expired(now) {
            let stage = self.update_handoff_status_at(now).unwrap_or_default();
            tracing::warn!(phase=?a.phase,"Update handoff watchdog expired");
            let msg = format!(
                "{}: {}",
                stage,
                t(self.workbench.locale, TextKey::UpdateHandoffTimedOut)
            );
            let was_launching = self.update_launching;
            self.update_handoff_notice = Some(msg.clone());
            self.update_launch_failure(msg, cx);
            // Don't steal focus from ongoing tasks or an unsent draft during the idle wait.
            if was_launching {
                self.open_settings_at(SettingsTab::Info, window, cx);
            }
            return false;
        }
        if self.update_launching || self.workbench.settings_open {
            cx.notify();
        }
        true
    }

    #[cfg(windows)]
    pub(super) fn defer_confirmed_install(
        &mut self,
        asset: quench_core::ReleaseAsset,
        package: quench_core::DownloadedUpdate,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.update_attempt.is_some() || self.deferred_update.is_some() {
            return;
        }
        self.update_handoff_notice = None;
        let attempt = Attempt::new(Instant::now());
        let flag = attempt.flag();
        self.update_attempt = Some(attempt);
        tracing::info!("Update handoff started: rechecking verified installer");
        // An independent timer covers hung filesystem/OS calls AND unanswered bridge
        // probes. Dropping the observer task isn't enough to stop a blocking worker.
        let watched = flag.clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let active = this
                    .update_in(cx, |app, window, cx| {
                        app.tick_update_handoff(&watched, Instant::now(), window, cx)
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
            }
        })
        .detach();

        self.deferred_update = Some(cx.spawn_in(window, async move |this, cx| {
            let source = package.clone();
            let prepared = cx
                .background_executor()
                .spawn(async move { quench_core::updates::prepare_downloaded_update(&source) })
                .await;
            let prepared = match prepared {
                Ok(p) => p,
                Err(error) => {
                    let _ = this.update(cx, |app, cx| {
                        if !app.handoff_accepts(&flag, Phase::Verify) {
                            return;
                        }
                        app.update_launch_failure(error.to_string(), cx);
                        if let Some(cmd) = app.workbench.inspect_update_cache() {
                            app.dispatch(cmd, cx);
                        }
                    });
                    return;
                }
            };
            if !this
                .update(cx, |app, cx| {
                    app.advance_handoff(&flag, Phase::Verify, Phase::Idle, cx)
                })
                .unwrap_or(false)
            {
                return;
            }
            let lease = loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let Ok(Some(probe)) = this.update(cx, |app, cx| {
                    if !app.handoff_accepts(&flag, Phase::Idle) {
                        return None;
                    }
                    if !app.matches_update(&asset, &package) || app.bridge.is_none() {
                        app.cancel_update_before_commit(cx);
                        return None;
                    }
                    let forced = app.handoff_is_forced(&flag);
                    if forced {
                        // Never exit into an Inno Setup sharing violation or silently kill
                        // an external user terminal session running `quench.exe`.
                        if quench_core::updates::sibling_cli_in_use() {
                            app.last_update_blockers = vec![match app.workbench.locale {
                                Locale::ZhCn => "运行中的命令行/TUI (quench.exe)",
                                Locale::ZhTw => "執行中的命令列/TUI (quench.exe)",
                                _ => "running CLI/TUI (quench.exe)",
                            }];
                            return Some(None);
                        }
                        app.last_update_blockers.clear();
                        return Some(app.bridge.as_ref()?.request_force_update_exit_guard());
                    }
                    let blockers = app.deferred_exit_blockers(cx);
                    if !blockers.is_empty() {
                        app.last_update_blockers = blockers;
                        return Some(None);
                    }
                    app.last_update_blockers = vec![match app.workbench.locale {
                        Locale::ZhCn => "后台运行时",
                        Locale::ZhTw => "背景執行階段",
                        _ => "background runtime",
                    }];
                    Some(app.bridge.as_ref()?.request_update_exit_guard())
                }) else {
                    return;
                };
                let Some(probe) = probe else {
                    continue;
                };
                let Some(lease) = probe.wait().await else {
                    continue;
                };
                let ready = this
                    .update(cx, |app, cx| {
                        let forced = app.handoff_is_forced(&flag);
                        if app.matches_update(&asset, &package)
                            && (forced || !app.deferred_exit_busy(cx))
                            && app.advance_handoff(&flag, Phase::Idle, Phase::Setup, cx)
                        {
                            app.last_update_blockers.clear();
                            app.update_launching = true;
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if ready {
                    break lease;
                }
            };
            let worker_flag = flag.clone();
            let ready = cx
                .background_executor()
                .spawn(async move {
                    prepared
                        .start_cancellable(&worker_flag)?
                        .prepare_commit(&worker_flag)
                })
                .await;
            let Ok(Some((ready, flush))) = this.update_in(cx, |app, window, cx| {
                if !app.handoff_accepts(&flag, Phase::Setup) {
                    return None;
                }
                let ready = match ready {
                    Ok(a) => a,
                    Err(error) => {
                        app.update_launch_failure(error.to_string(), cx);
                        app.open_settings_at(SettingsTab::Info, window, cx);
                        return None;
                    }
                };
                if !app.advance_handoff(&flag, Phase::Setup, Phase::Save, cx) {
                    return None;
                }
                app.snapshot_window_placement(window, cx);
                let flush = app
                    .window_placement
                    .as_ref()
                    .map(|tracker| tracker.flush_for_update());
                tracing::info!("Windows Setup ready; checkpointing window and browser state");
                Some((ready, flush))
            }) else {
                return;
            };
            let saved = match flush {
                Some(ack) => ack.await.unwrap_or(false),
                None => true,
            };
            let _ = this.update_in(cx, |app, window, cx| {
                // Even a successful, delayed disk flush after cancellation must never commit.
                if !app.handoff_accepts(&flag, Phase::Save) {
                    return;
                }
                if !saved
                    || app
                        .window_placement
                        .as_ref()
                        .is_some_and(|tracker| !tracker.checkpoint_is_current())
                {
                    let msg = t(app.workbench.locale, TextKey::UpdateSaveFailed).to_owned();
                    app.update_handoff_notice = Some(msg.clone());
                    app.update_launch_failure(msg, cx);
                    app.open_settings_at(SettingsTab::Info, window, cx);
                    return;
                }
                if quench_core::updates::sibling_cli_in_use() {
                    let msg = match app.workbench.locale {
                        Locale::ZhCn => "检测到 Quench 命令行/TUI（quench.exe）仍在运行，请先退出后再安装更新。",
                        Locale::ZhTw => "偵測到 Quench 命令列/TUI（quench.exe）仍在執行，請先結束後再安裝更新。",
                        _ => "Quench CLI/TUI (quench.exe) is still running from this install folder. Close it before installing the update.",
                    };
                    app.update_launch_failure(msg.into(), cx);
                    app.open_settings_at(SettingsTab::Info, window, cx);
                    return;
                }
                if !app.matches_update(&asset, &package)
                    || (!app.handoff_is_forced(&flag) && app.deferred_exit_busy(cx))
                {
                    app.update_launch_failure(
                        t(app.workbench.locale, TextKey::UpdateInstallBusy).into(),
                        cx,
                    );
                    app.open_settings_at(SettingsTab::Info, window, cx);
                    return;
                }
                // This final synchronous step only signals the prepared handshake; disk
                // verification, scope lookup and durable receipt I/O ran off the UI thread.
                if let Err(error) = ready.commit() {
                    app.update_launch_failure(error.to_string(), cx);
                    app.open_settings_at(SettingsTab::Info, window, cx);
                    return;
                }
                tracing::info!("Update handoff committed; exiting Quench for verified Setup");
                app.update_attempt = None;
                app.update_exit_lease = Some(lease);
                if let Some(tracker) = app.window_placement.take() {
                    tracker.detach_after_update_checkpoint();
                }
                tracing::info!("Update checkpoint flushed; requesting window and runtime shutdown");
                window.remove_window();
                cx.quit();
            });
        }));
    }
}

type CancelHandoff = Rc<dyn Fn(&mut Window, &mut App)>;

fn update_handoff_panel(
    locale: Locale,
    tokens: &ThemeTokens,
    status: String,
    cancel: CancelHandoff,
    force: Option<CancelHandoff>,
) -> impl IntoElement {
    let force_label = match locale {
        Locale::ZhCn => "强制更新",
        Locale::ZhTw => "強制更新",
        _ => "Force update",
    };
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(tokens.canvas)
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.))
                .p(px(24.))
                .child(
                    Label::new(t(locale, TextKey::UpdateLaunching)).text_color(tokens.text_primary),
                )
                .child(
                    Label::new(status)
                        .id("update-handoff-status")
                        .text_color(tokens.text_primary),
                )
                .child(
                    Label::new(t(locale, TextKey::UpdateLaunchHint)).text_color(tokens.text_muted),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .children(force.map(|force| {
                            Button::new("force-update-handoff")
                                .debug_selector(|| "force-update-handoff".into())
                                .danger()
                                .label(force_label)
                                .accessibility_label(force_label)
                                .tab_stop(true)
                                .on_click(move |_, window, cx| force(window, cx))
                        }))
                        .child(
                            Button::new("cancel-update-handoff")
                                .debug_selector(|| "cancel-update-handoff".into())
                                .label(t(locale, TextKey::UpdateCancelReturn))
                                .accessibility_label(t(locale, TextKey::UpdateCancelReturn))
                                .tab_stop(true)
                                .on_click(move |_, window, cx| cancel(window, cx)),
                        ),
                ),
        )
}

#[cfg(all(windows, test, feature = "ui-test-support"))]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use std::{cell::RefCell, sync::atomic::Ordering};

    // Use the real window and cancel button, but never start native Setup or a runtime.
    #[gpui_kit::test]
    fn update_handoff_window_recovers_from_cancel_and_deadline_without_losing_draft(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::app::init(cx);
            cx.set_reduce_motion(true);
        });
        let capture = Rc::new(RefCell::new(None));
        let output = capture.clone();
        let (_, v) = cx.add_window_view(move |window, cx| {
            let view = cx.new(|cx| {
                QuenchApp::build::<false>(
                    AgentConfig::new("nonexistent-updater-fixture"),
                    false,
                    Default::default(),
                    window,
                    cx,
                )
            });
            output.replace(Some(view.clone()));
            gpui_kit::base::Root::new(view, window, cx)
        });
        let app = capture.borrow().clone().unwrap();
        let t = Instant::now();
        let setup = || {
            let mut a = Attempt::new(t);
            let flag = a.flag();
            assert!(a.advance(&flag, Phase::Verify, Phase::Idle, t));
            assert!(a.advance(&flag, Phase::Idle, Phase::Setup, t));
            a
        };
        let initial = setup();
        let old = initial.flag();
        v.update(|w, cx| {
            w.draw(cx).clear(cx);
            app.update(cx, |app, cx| {
                app.textarea.update(cx, |draft, cx| {
                    draft.set_value("unsent update draft", w, cx)
                });
                app.update_attempt = Some(initial);
                app.update_launching = true;
                cx.notify();
            });
        });
        v.update(|w, cx| w.draw(cx).clear(cx));
        let action = v
            .debug_bounds("cancel-update-handoff")
            .expect("Cancel must be reachable while Setup is waiting");
        v.simulate_click(action.center(), Default::default());
        app.read_with(v, |app, cx| {
            assert!(old.load(Ordering::Acquire));
            assert!(!app.update_launching && app.update_attempt.is_none());
            assert!(app.workbench.settings_open);
            assert_eq!(app.workbench.settings_tab, SettingsTab::Info);
            assert_eq!(
                app.textarea.read(cx).value().as_ref(),
                "unsent update draft"
            );
        });
        for phase in [Phase::Setup, Phase::Save] {
            let mut retry = setup();
            let fresh = retry.flag();
            if phase == Phase::Save {
                assert!(retry.advance(&fresh, Phase::Setup, Phase::Save, t));
            }
            v.update(|w, cx| {
                app.update(cx, |app, cx| {
                    app.update_attempt = Some(retry);
                    app.update_launching = true;
                    let budget = phase.budget();
                    let deadline = t + budget;
                    assert!(!app.tick_update_handoff(&old, deadline, w, cx));
                    assert!(app.tick_update_handoff(
                        &fresh,
                        deadline - Duration::from_millis(1),
                        w,
                        cx
                    ));
                    assert!(app.update_launching);
                    assert!(!app.tick_update_handoff(&fresh, deadline, w, cx));
                    assert!(!app.update_launching && app.update_attempt.is_none());
                    assert!(fresh.load(Ordering::Acquire));
                    assert!(!app.handoff_accepts(&fresh, phase));
                    assert!(app.workbench.settings_open && app.workbench.update_install_failed);
                    assert!(
                        app.update_handoff_notice
                            .as_ref()
                            .unwrap()
                            .contains(&format!("{} / {} s", budget.as_secs(), budget.as_secs()))
                    );
                    assert_eq!(app.workbench.settings_tab, SettingsTab::Info);
                    assert_eq!(
                        app.textarea.read(cx).value().as_ref(),
                        "unsent update draft"
                    );
                });
                w.draw(cx).clear(cx);
            });
        }
        assert!(v.debug_bounds("cancel-update-handoff").is_none());
        // Once native authorization succeeds, no stale Esc, cancel button, or close veto.
        v.update(|w, cx| {
            app.update(cx, |app, cx| {
                app.update_launching = true;
                app.update_exit_lease = Some(tokio::sync::watch::channel(()).0);
                app.cancel_update_and_return(w, cx);
                assert!(app.update_launching && app.may_close(w, cx));
            });
            w.draw(cx).clear(cx);
        });
        assert!(v.debug_bounds("cancel-update-handoff").is_none());
    }
}
