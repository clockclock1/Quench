//! Mount the Settings updater with no OS installer, network service or user configuration.
use super::*;
use crate::{state::UiThemeMode, theme::ThemeTokens};
use gpui_kit::{AppContext as _, Context, Render, TestAppContext, Window};
use std::{cell::Cell, rc::Rc};

#[derive(Clone, Copy)]
struct Case {
    saved: bool,
    paused: bool,
    failed: bool,
    busy: bool,
    queued: bool,
    supported: bool,
    verified: bool,
}
struct Panel {
    release: ReleaseInfo,
    case: Case,
    clicks: Rc<Cell<usize>>,
    reveals: Rc<Cell<usize>>,
    forces: Rc<Cell<usize>>,
}
impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let c = self.case;
        let clicks = self.clicks.clone();
        let reveals = self.reveals.clone();
        let forces = self.forces.clone();
        let a = Rc::new(SettingsActions {
            download_install_update: Some(Rc::new(move |_, _, _| clicks.set(clicks.get() + 1))),
            force_install_update: Some(Rc::new(move |_, _, _| forces.set(forces.get() + 1))),
            reveal_cached_update: Some(Rc::new(move |_, _, _| reveals.set(reveals.get() + 1))),
            ..Default::default()
        });
        div().w(px(680.)).child(render_update_installer(
            Locale::ZhCn,
            Some(&self.release),
            None,
            None,
            c.saved.then(|| &self.release.assets[0]),
            c.failed,
            c.busy,
            c.queued,
            c.supported,
            false,
            false,
            c.paused.then_some((4, 10)),
            None,
            &a,
            &ThemeTokens::for_mode(UiThemeMode::PiDark),
        ))
    }
}
fn release(verified: bool) -> ReleaseInfo {
    let name = format!(
        "quench-v99.0.0-{}-{}.{}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(windows) {
            "exe"
        } else if cfg!(target_os = "macos") {
            "dmg"
        } else {
            "deb"
        }
    );
    serde_json::from_value(serde_json::json!({"tag_name":"v99.0.0","name":"Fixture","body":"","published_at":"","html_url":"https://github.com/clockclock1/Quench/releases/tag/v99.0.0","verified_metadata":verified,"has_update":true,"assets":[{"name":name,"size_bytes":10,"download_url":format!("https://github.com/clockclock1/Quench/releases/download/v99.0.0/{name}"),"checksum":{"Github":format!("sha256:{}","ab".repeat(32))}}]})).unwrap()
}
#[gpui_kit::test]
fn settings_shows_resume_or_cached_action_and_never_exits_while_work_is_active(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let base = Case {
        saved: false,
        paused: false,
        failed: false,
        busy: false,
        queued: false,
        supported: true,
        verified: true,
    };
    for (case, selector, allowed) in [
        (
            Case { busy: true, ..base },
            "settings-update-action-UpdateInstall",
            true,
        ),
        (
            Case {
                paused: true,
                busy: true,
                ..base
            },
            "settings-update-action-UpdateResumeInstall",
            true,
        ),
        (
            Case {
                paused: true,
                supported: false,
                ..base
            },
            "settings-update-action-UpdateResume",
            true,
        ),
        (
            Case {
                supported: false,
                ..base
            },
            "settings-update-action-UpdateGetPackage",
            true,
        ),
        (
            Case {
                saved: true,
                ..base
            },
            "settings-update-action-UpdateExitInstall",
            true,
        ),
        (
            Case {
                saved: true,
                failed: true,
                ..base
            },
            "settings-update-action-UpdateRetryInstall",
            true,
        ),
        (
            Case {
                saved: true,
                failed: true,
                busy: true,
                ..base
            },
            "settings-update-action-UpdateWhenIdle",
            true,
        ),
        (
            Case {
                saved: true,
                busy: true,
                queued: true,
                ..base
            },
            "settings-update-action-UpdateCancelQueued",
            true,
        ),
        (
            Case {
                saved: true,
                busy: true,
                supported: false,
                ..base
            },
            "settings-update-action-UpdateShowPackage",
            true,
        ),
        (
            Case {
                saved: true,
                verified: false,
                ..base
            },
            "settings-update-action-UpdateExitInstall",
            false,
        ),
    ] {
        let clicks = Rc::new(Cell::new(0));
        let tracker = clicks.clone();
        let reveals = Rc::new(Cell::new(0));
        let reveal_tracker = reveals.clone();
        let forces = Rc::new(Cell::new(0));
        let force_tracker = forces.clone();
        let (_, w) = cx.add_window_view(move |window, cx| {
            let p = cx.new(|_| Panel {
                release: release(case.verified),
                case,
                clicks: tracker,
                reveals: reveal_tracker,
                forces: force_tracker,
            });
            gpui_kit::base::Root::new(p, window, cx)
        });
        w.update(|w, cx| w.draw(cx).clear(cx));
        assert_eq!(
            w.debug_bounds("settings-update-bytes-4-10").is_some(),
            case.paused
        );
        let show = w.debug_bounds("settings-reveal-verified-update");
        assert_eq!(
            show.is_some(),
            case.verified && case.saved && !case.queued && case.supported
        );
        if let Some(bounds) = show {
            w.simulate_click(bounds.center(), Default::default());
            assert_eq!(reveals.get(), 1);
            assert_eq!(clicks.get(), 0, "opening the folder must not install");
        }
        if case.verified {
            let bounds = w
                .debug_bounds(selector)
                .expect("state-specific update action");
            w.simulate_click(bounds.center(), Default::default());
        } else {
            assert!(
                w.debug_bounds(selector).is_none(),
                "an unverified release must not offer installation"
            );
        }
        let force = w.debug_bounds("settings-force-update");
        assert_eq!(
            force.is_some(),
            case.verified && case.supported && (case.queued || (case.saved && case.busy))
        );
        if let Some(bounds) = force {
            w.simulate_click(bounds.center(), Default::default());
            assert_eq!(forces.get(), 1);
        }
        assert_eq!(
            clicks.get(),
            usize::from(allowed),
            "{selector} busy={} verified={}",
            case.busy,
            case.verified
        );
    }
}
