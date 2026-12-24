use super::*;
use std::io::{BufRead, BufReader, Read, Write};

/// Real attachment-bridge worker, compose/submit command and local HTTP adapter.
#[test]
fn picked_images_and_large_external_screenshot_reach_provider_as_inline_payloads() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("work");
    fs::create_dir(&ws).unwrap();
    let db = Arc::new(FileSessionStore::open(tmp.path().join("history")).unwrap());
    let prefs = Arc::new(FileSettingsStore::open(tmp.path().join("prefs")));
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut settings = settings_with_active_profile();
    settings.profiles[0].model = "gpt-4o".into();
    settings.profiles[0].api_base = format!("http://{}/v1", server.local_addr().unwrap());
    prefs.save_settings(&settings).unwrap();
    let meta = SessionMeta::new(SessionId::generate(), "Media fixture", &ws, "gpt-4o");
    db.save_meta(&meta).unwrap();
    let (b, mut events) = TokioAgentBridge::start_with_stores(test_config(&ws), db, prefs).unwrap();
    b.send(BridgeCommand::LoadSettings).unwrap();
    let mut wb = crate::state::WorkbenchState::new(&ws, "gpt-4o");
    wb.apply_bridge_event(wait_for(&mut events, |e| {
        matches!(e, BridgeEvent::SettingsLoaded { .. })
    }));
    wb.apply_bridge_event(BridgeEvent::SessionsLoaded {
        sessions: vec![meta.clone()],
    });
    b.send(wb.select_session(&meta.id).unwrap()).unwrap();
    wb.apply_bridge_event(wait_for(
        &mut events,
        |e| matches!(e,BridgeEvent::SessionOpened{meta: m,..} if m.id == meta.id),
    ));

    let mut paths = vec![];
    let mut expected = vec![];
    for (filename, format) in [
        ("a.png", image::ImageFormat::Png),
        ("mislabeled.png", image::ImageFormat::Jpeg),
    ] {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(3, 1)
            .write_to(&mut bytes, format)
            .unwrap();
        expected.push(crate::attachments::encode_image_data_url(bytes.get_ref()).unwrap());
        let path = tmp.path().join(filename);
        fs::write(&path, bytes.into_inner()).unwrap();
        paths.push(path);
    }
    // The screenshot is an explicit image import outside the workspace;
    // its raw Windows bitmap exceeds the historical 5 MiB source cap.
    let mut screenshot = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(1920, 1080)
        .write_to(&mut screenshot, image::ImageFormat::Bmp)
        .unwrap();
    assert!(screenshot.get_ref().len() > crate::attachments::MAX_IMAGE_BYTES);
    let normalized = crate::attachments::encode_image_data_url(screenshot.get_ref()).unwrap();
    assert!(normalized.starts_with("data:image/png;base64,"));
    expected.push(normalized);
    let screenshot_path = tmp.path().join("external-screenshot.bmp");
    fs::write(&screenshot_path, screenshot.into_inner()).unwrap();
    paths.push(screenshot_path);
    let note = ws.join("note.txt");
    fs::write(&note, "workspace note").unwrap();
    paths.push(note);
    let outside = tmp.path().join("forbidden.txt");
    fs::write(&outside, "DO_NOT_INCLUDE").unwrap();
    paths.push(outside);
    b.send(BridgeCommand::PrepareAttachments {
        session_id: meta.id.clone(),
        workspace: ws,
        paths,
        images_only: false,
    })
    .unwrap();
    let BridgeEvent::AttachmentsReady {
        session_id,
        files,
        images,
        rejected,
    } = wait_for(&mut events, |e| {
        matches!(e, BridgeEvent::AttachmentsReady { .. })
    })
    else {
        unreachable!()
    };
    assert!(rejected);
    assert_eq!(images, expected);
    assert_eq!(files, ["note.txt"]);
    wb.attach_files_for(session_id, files);
    let wire = std::thread::spawn(move || {
        let (mut socket, _) = server.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut r = BufReader::new(&mut socket);
        let mut len = 0;
        loop {
            let mut line = String::new();
            assert_ne!(r.read_line(&mut line).unwrap(), 0);
            if line == "\r\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                len = v.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; len];
        r.read_exact(&mut body).unwrap();
        let result = serde_json::from_slice::<serde_json::Value>(&body).unwrap();
        let reply = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\ndata: [DONE]\n\n";
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",reply.len(),reply).unwrap();
        result
    });
    b.send(wb.submit_composer("inspect", images).unwrap())
        .unwrap();
    wait_for(&mut events, |e| {
        matches!(
            e,
            BridgeEvent::Agent {
                event: AgentEvent::TurnCompleted { .. },
                ..
            }
        )
    });
    let request = wire.join().unwrap();
    b.shutdown();
    let message = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|m| m["role"] == "user")
        .unwrap();
    let parts = message["content"].as_array().unwrap();
    let actual: Vec<_> = parts
        .iter()
        .filter_map(|p| p["image_url"]["url"].as_str())
        .collect();
    assert_eq!(actual, expected);
    assert!(parts.iter().any(|p| {
        p["text"]
            .as_str()
            .is_some_and(|t| t.contains("note.txt") && t.contains("inspect"))
    }));
    assert!(!message.to_string().contains("DO_NOT_INCLUDE"));
    assert!(!message.to_string().contains("forbidden.txt"));
}
