// SPDX-License-Identifier: MPL-2.0
//! The daemon against a local IRC server: it connects, serves the WebUI,
//! keeps logging with no browser there and quits when stopped.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use cayenchat_storage::{CredentialStore, ServerProfile, Settings, credentials::MemoryBackend};

const WAIT: Duration = Duration::from_secs(20);

/// Welcomes one client into `#headless`, says `lines` there as they are
/// given, and reports what the client says until it quits.
fn irc_server() -> (u16, mpsc::Sender<String>, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (say, to_say) = mpsc::channel::<String>();
    let (heard, hear) = mpsc::channel();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut out = stream.try_clone().unwrap();
        let mut lines = BufReader::new(stream).lines();
        let mut send = move |line: &str| {
            let _ = out.write_all(format!("{line}\r\n").as_bytes());
        };
        while let Some(Ok(line)) = lines.next() {
            if line.starts_with("CAP LS") {
                send(":irc CAP * LS :");
            } else if line.starts_with("USER ") {
                send(":irc 001 me :Welcome");
                send(":irc 376 me :End of MOTD");
                send(":me!me@host JOIN #headless");
                break;
            }
        }
        thread::spawn(move || {
            for text in to_say {
                send(&format!(":alice!a@host PRIVMSG #headless :{text}"));
            }
        });
        while let Some(Ok(line)) = lines.next() {
            let _ = heard.send(line);
        }
    });
    (port, say, hear)
}

fn get(port: u16, path: &str) -> String {
    get_as(port, &format!("127.0.0.1:{port}"), path)
}

fn get_as(port: u16, host: &str, path: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(WAIT)).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

fn logged(directory: &Path, text: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            logged(&path, text)
        } else {
            std::fs::read_to_string(path).is_ok_and(|content| content.contains(text))
        }
    })
}

#[test]
fn connects_serves_logs_without_a_browser_and_quits() {
    let directory = tempfile::tempdir().unwrap();
    let assets = directory.path().join("webui");
    std::fs::create_dir_all(assets.join("pkg")).unwrap();
    std::fs::write(assets.join("index.html"), "<p>screen</p>").unwrap();
    std::fs::write(assets.join("pkg/cayenchat_webui.js"), "// entry").unwrap();
    std::fs::write(assets.join("pkg/cayenchat_webui_bg.wasm"), "wasm").unwrap();

    let (irc_port, say, hear) = irc_server();
    let web_port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut settings = Settings::default();
    settings.servers.push(ServerProfile {
        id: "test".into(),
        display_name: "Test".into(),
        host: "127.0.0.1".into(),
        port: irc_port,
        use_tls: false,
        nickname: "me".into(),
        username: "me".into(),
        connect_on_startup: true,
        ..ServerProfile::default()
    });
    settings.experimental.webui_enabled = true;
    settings.experimental.webui_port = web_port;
    let logs = directory.path().join("logs");
    settings.conversation_log.channels = true;
    settings.conversation_log.directory = Some(logs.clone());

    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let assets_directory = assets.clone();
    let daemon = thread::spawn(move || {
        let store = CredentialStore::with_backend(std::sync::Arc::new(MemoryBackend::new(
            cayenchat_storage::CredentialBackendKind::System,
        )));
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(crate::host::run(
                settings,
                // Nothing is saved for the server, so the file is not asked.
                || Ok(None),
                &store,
                Some(&assets_directory),
                async {
                    let _ = stopped.await;
                },
            ))
    });

    until(|| TcpStream::connect(("127.0.0.1", web_port)).is_ok());
    say.send("first line".into()).unwrap();
    until(|| get(web_port, "/api/snapshot").contains("first line"));
    let screen = get(web_port, "/");
    assert!(screen.starts_with("HTTP/1.1 200") && screen.ends_with("<p>screen</p>"));
    assert!(get(web_port, "/pkg/cayenchat_webui_bg.wasm").contains("application/wasm"));
    assert!(get(web_port, "/pkg/other").starts_with("HTTP/1.1 404"));
    // The files are behind the same Host check as the API.
    assert!(get_as(web_port, "evil.example", "/").starts_with("HTTP/1.1 403"));

    // Every browser connection above is closed again; lines are still logged.
    say.send("after the browser left".into()).unwrap();
    until(|| logged(&logs, "after the browser left"));

    stop.send(()).unwrap();
    daemon.join().unwrap().unwrap();
    until(|| hear.try_iter().any(|line| line.starts_with("QUIT")));
    assert!(TcpStream::connect(("127.0.0.1", web_port)).is_err());
}
