//! Exercise the mounted composer Ctrl+V path with GPUI's isolated clipboard.
//! No real clipboard, runtime, network, or user files are accessed.
use super::*;
use crate::state::AppState;
use gpui_kit::{Image, ImageFormat, TestAppContext};
use quench_core::SessionMeta;
use std::cell::RefCell;

#[gpui_kit::test]
fn screenshot_paste_is_inline_even_without_a_workspace_file(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        super::init(cx);
        cx.set_reduce_motion(true);
    });
    let capture = Rc::new(RefCell::new(None));
    let out = capture.clone();
    let (_, v) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| {
            let mut app = QuenchApp::build::<false>(
                AgentConfig::new("nonexistent-clipboard-fixture-workspace"),
                false,
                Default::default(),
                window,
                cx,
            );
            let session = SessionId::new("clipboard-test").unwrap();
            app.workbench.sessions.push(SessionMeta::new(
                session.clone(),
                "clipboard",
                "nonexistent-clipboard-fixture-workspace",
                "fixture",
            ));
            app.workbench.states.insert(
                session.clone(),
                AppState::new("nonexistent-clipboard-fixture-workspace", "fixture"),
            );
            app.workbench.active_session_id = Some(session);
            app.initial_sessions_loaded = true;
            app.sync_draft_owner(cx);
            app
        });
        out.replace(Some(view.clone()));
        gpui_kit::base::Root::new(view, window, cx)
    });
    let app = capture.borrow().clone().unwrap();
    v.update(|window, cx| {
        window.draw(cx).clear(cx);
        app.update(cx, |app, cx| {
            app.textarea.update(cx, |editor, cx| {
                editor.set_value("keep draft", window, cx);
                editor.focus(window, cx);
            });
            cx.notify();
        });
    });

    // A typical 1920x1080 desktop screenshot from Windows is an uncompressed
    // bitmap, larger than the final provider payload limit before encoding.
    let mut bitmap = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1920, 1080)
        .write_to(&mut bitmap, image::ImageFormat::Bmp)
        .unwrap();
    let bytes = bitmap.into_inner();
    assert!(bytes.len() > crate::attachments::MAX_IMAGE_BYTES);
    v.update(|_, cx| {
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(
            ImageFormat::Bmp,
            bytes,
        )));
    });
    v.simulate_keystrokes("ctrl-v");
    v.run_until_parked();
    v.update(|w, cx| w.draw(cx).clear(cx));
    app.read_with(v, |app, cx| {
        assert_eq!(app.pending_images.len(), 1, "screenshot was not staged");
        assert!(app.pending_images[0].starts_with("data:image/png;base64,"));
        assert!(app.workbench.active_attachments().is_empty());
        assert_eq!(app.textarea.read(cx).value().as_ref(), "keep draft");
        assert!(!app.attachments_loading());
    });

    // Plain clipboard text remains a normal editor paste; it is never read
    // from the filesystem and does not consume or duplicate the image.
    v.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(" text".into())));
    v.simulate_keystrokes("ctrl-v");
    v.run_until_parked();
    app.read_with(v, |app, cx| {
        assert_eq!(app.pending_images.len(), 1);
        assert!(app.textarea.read(cx).value().contains(" text"));
    });
}
