// SPDX-License-Identifier: GPL-3.0-only
//! A simulated wake-up against local servers: which connections are checked,
//! what a silent one turns into, and that it reconnects.
use super::{ChatWindow, Worker, wake::WakeSource};
use cayenchat_app::ConnectionStatus;
use cayenchat_irc_core::{Connection, ConnectionConfig, Event};
use cayenchat_model::NetworkId;
use gpui::TestAppContext;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

fn config(port: u16) -> ConnectionConfig {
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    config
}

/// Makes the saved profile of `network` the one `config(port)` was made
/// from, as a reconnect requires.
fn match_profile(chat: &mut ChatWindow, network: NetworkId, port: u16) {
    let id = chat.sessions[&network].profile_id.clone();
    let profile = chat.saved.profile_mut(&id).unwrap();
    profile.host = "127.0.0.1".into();
    profile.port = port;
    profile.use_tls = false;
}

/// Accepts one client and registers it; returns the lines it sends next.
fn accept_registered(
    listener: &TcpListener,
) -> (BufReader<std::net::TcpStream>, std::net::TcpStream) {
    let (mut socket, _) = listener.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut reader = BufReader::new(socket.try_clone().unwrap());
    loop {
        let mut line = String::new();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0, "closed");
        if line.starts_with("USER ") {
            break;
        }
    }
    socket
        .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
        .unwrap();
    (reader, socket)
}

fn next_line(reader: &mut BufReader<std::net::TcpStream>, prefix: &str) -> Option<String> {
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return None,
            Ok(_) if line.starts_with(prefix) => return Some(line),
            Ok(_) => {}
        }
    }
}

#[gpui::test]
fn a_wake_checks_only_live_connections_and_reconnects_the_silent_one(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.add_server("irc.example.org");
    settings.add_server("irc.example.net");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let listeners: Vec<_> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let ports: Vec<u16> = listeners
        .iter()
        .map(|listener| listener.local_addr().unwrap().port())
        .collect();
    let mut listeners = listeners.into_iter();
    let (silent, answering, manual) = (
        listeners.next().unwrap(),
        listeners.next().unwrap(),
        listeners.next().unwrap(),
    );
    // Network 1 never answers the check, then accepts the reconnection.
    let (reconnected, wait_reconnected) = mpsc::channel();
    let server_silent = thread::spawn(move || {
        let (mut reader, _socket) = accept_registered(&silent);
        let ping = next_line(&mut reader, "PING ").expect("a check");
        assert!(ping.starts_with("PING cayenchat-wake-"), "{ping:?}");
        let (_second, _socket) = accept_registered(&silent);
        reconnected.send(()).unwrap();
    });
    // Network 2 answers it.
    let server_answering = thread::spawn(move || {
        let (mut reader, mut socket) = accept_registered(&answering);
        // Closing ends the test's wait for this server.
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        // Every check is answered: if the first PONG arrives before the
        // duplicate wake notice is handled, that one starts a second check.
        while let Some(ping) = next_line(&mut reader, "PING ") {
            assert!(ping.starts_with("PING cayenchat-wake-"), "{ping:?}");
            let token = ping
                .trim_end()
                .trim_start_matches("PING ")
                .trim_start_matches(':');
            socket
                .write_all(format!(":server PONG server :{token}\r\n").as_bytes())
                .unwrap();
        }
    });
    // Network 3 was disconnected by the user: nothing is sent to it.
    let (pinged, wait_pinged) = mpsc::channel();
    let server_manual = thread::spawn(move || {
        let (mut reader, _socket) = accept_registered(&manual);
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        pinged.send(next_line(&mut reader, "PING ")).unwrap();
    });

    let networks = [NetworkId(1), NetworkId(2), NetworkId(3)];
    chat.update(cx, |chat, _| {
        for (network, port) in networks.into_iter().zip(&ports) {
            match_profile(chat, network, *port);
            let session = chat.sessions.get_mut(&network).unwrap();
            session.irc = Some(Connection::connect(config(*port)).unwrap());
            session.active_config = Some(config(*port));
        }
    });

    // Feeds the workers' events in as the event pump does.
    let pump = |chat: &mut ChatWindow, cx: &mut gpui::Context<ChatWindow>| {
        let mut seen = Vec::new();
        for network in networks {
            let mut batch = Vec::new();
            while let Some(event) = chat
                .sessions
                .get_mut(&network)
                .and_then(|session| session.irc.as_mut())
                .and_then(Connection::try_recv)
            {
                match event {
                    Event::Connection(cayenchat_irc_core::ConnectionEvent::Disconnected(_)) => {
                        seen.push((network, false))
                    }
                    Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                        ..
                    }) => seen.push((network, true)),
                    _ => {}
                }
                batch.push(event);
            }
            if !batch.is_empty() {
                chat.handle_events(network, batch, Worker::Running, cx);
            }
        }
        seen
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut registered = 0;
    while registered < networks.len() {
        assert!(Instant::now() < deadline, "not registered");
        registered += chat
            .update(cx, |chat, cx| pump(chat, cx))
            .iter()
            .filter(|(_, registered)| *registered)
            .count();
        thread::sleep(Duration::from_millis(20));
    }
    chat.update(cx, |chat, cx| {
        chat.sessions
            .get_mut(&NetworkId(3))
            .unwrap()
            .lifecycle
            .closed_by_us();
        // A duplicate notice reaches the same checks, not more of them.
        chat.check_connections_after_wake(WakeSource::Os, cx);
        chat.check_connections_after_wake(WakeSource::Os, cx);
    });
    let mut disconnected = Vec::new();
    while disconnected.is_empty() {
        assert!(Instant::now() < deadline, "no disconnect");
        disconnected = chat
            .update(cx, |chat, cx| pump(chat, cx))
            .into_iter()
            .filter(|(_, registered)| !registered)
            .map(|(network, _)| network)
            .collect();
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(disconnected, [NetworkId(1)]);
    let generation = chat.update(cx, |chat, cx| {
        assert!(matches!(
            chat.state.read(cx).status(NetworkId(1)),
            Some(ConnectionStatus::Disconnected(_))
        ));
        assert!(chat.sessions[&NetworkId(1)].lifecycle.retry_pending());
        assert_eq!(
            chat.state.read(cx).status(NetworkId(2)),
            Some(&ConnectionStatus::Online)
        );
        assert!(!chat.sessions[&NetworkId(2)].lifecycle.retry_pending());
        assert!(!chat.sessions[&NetworkId(3)].lifecycle.retry_pending());
        // The retry timer fires: the lost network connects again.
        let generation = chat.sessions[&NetworkId(1)].lifecycle.generation();
        chat.start_reconnect(NetworkId(1), false, cx);
        generation
    });
    // The reconnect reads its passwords first.
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(
            chat.sessions[&NetworkId(1)].lifecycle.generation(),
            generation + 1
        );
    });
    wait_reconnected
        .recv_timeout(Duration::from_secs(10))
        .expect("the silent network reconnected");
    chat.update(cx, |chat, _| {
        for network in networks {
            if let Some(connection) = chat.sessions.get_mut(&network).and_then(|s| s.irc.take()) {
                let _ = connection.disconnect();
                connection.wait_closed(std::time::Duration::from_secs(5));
            }
        }
    });
    assert_eq!(
        wait_pinged.recv_timeout(Duration::from_secs(25)).unwrap(),
        None,
        "a manually disconnected network is not checked"
    );
    server_silent.join().unwrap();
    server_answering.join().unwrap();
    server_manual.join().unwrap();
}

#[gpui::test]
fn sleep_quits_the_live_servers_and_the_wake_reconnects_only_those(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let mut settings = crate::settings_with_channels("#a");
    settings.add_server("irc.example.org");
    settings.add_server("irc.example.net");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let listeners: Vec<_> = (0..3)
        .map(|_| TcpListener::bind("127.0.0.1:0").unwrap())
        .collect();
    let ports: Vec<u16> = listeners
        .iter()
        .map(|listener| listener.local_addr().unwrap().port())
        .collect();
    let mut listeners = listeners.into_iter();
    let (quitting, silent, manual) = (
        listeners.next().unwrap(),
        listeners.next().unwrap(),
        listeners.next().unwrap(),
    );
    // Network 1 takes the QUIT, closes, and is connected to again.
    let (quit_seen, wait_quit) = mpsc::channel();
    let (reconnected, wait_reconnected) = mpsc::channel();
    let server_quitting = thread::spawn(move || {
        let (mut reader, socket) = accept_registered(&quitting);
        quit_seen.send(next_line(&mut reader, "QUIT")).unwrap();
        drop(socket);
        let (_second, _socket) = accept_registered(&quitting);
        reconnected.send(()).unwrap();
    });
    // Network 2 reads the QUIT and never closes: the wait for it is bounded.
    let (silent_quit, wait_silent) = mpsc::channel();
    let server_silent = thread::spawn(move || {
        let (mut reader, socket) = accept_registered(&silent);
        silent_quit.send(next_line(&mut reader, "QUIT")).unwrap();
        let (_second, _socket) = accept_registered(&silent);
        drop(socket);
    });
    // Network 3 was disconnected by the user: nothing happens to it.
    let (heard, wait_heard) = mpsc::channel();
    let server_manual = thread::spawn(move || {
        let (mut reader, _socket) = accept_registered(&manual);
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        heard.send(next_line(&mut reader, "QUIT")).unwrap();
    });

    let networks = [NetworkId(1), NetworkId(2), NetworkId(3)];
    chat.update(cx, |chat, _| {
        for (network, port) in networks.into_iter().zip(&ports) {
            match_profile(chat, network, *port);
            let mut config = config(*port);
            config.quit_message = "Normal".into();
            if network == NetworkId(1) {
                config.sleep_quit_message = "Sleeping now".into();
            }
            let session = chat.sessions.get_mut(&network).unwrap();
            session.irc = Some(Connection::connect(config.clone()).unwrap());
            session.active_config = Some(config);
        }
    });
    let pump = |chat: &mut ChatWindow, cx: &mut gpui::Context<ChatWindow>| {
        let mut registered = 0;
        let mut closed = Vec::new();
        for network in networks {
            let mut batch = Vec::new();
            while let Some(event) = chat
                .sessions
                .get_mut(&network)
                .and_then(|session| session.irc.as_mut())
                .and_then(Connection::try_recv)
            {
                match event {
                    Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                        ..
                    }) => registered += 1,
                    Event::Connection(cayenchat_irc_core::ConnectionEvent::Closed(_))
                    | Event::Connection(cayenchat_irc_core::ConnectionEvent::Disconnected(_)) => {
                        closed.push(network)
                    }
                    _ => {}
                }
                batch.push(event);
            }
            if !batch.is_empty() {
                chat.handle_events(network, batch, Worker::Running, cx);
            }
        }
        (registered, closed)
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut registered = 0;
    while registered < networks.len() {
        assert!(Instant::now() < deadline, "not registered");
        registered += chat.update(cx, |chat, cx| pump(chat, cx)).0;
        thread::sleep(Duration::from_millis(20));
    }
    chat.update(cx, |chat, _| {
        chat.sessions
            .get_mut(&NetworkId(3))
            .unwrap()
            .lifecycle
            .closed_by_us();
    });

    // The sleep notice: both live servers are quit at once, within the limit.
    let started = Instant::now();
    chat.update(cx, |chat, cx| chat.prepare_for_sleep(cx));
    assert!(started.elapsed() < Duration::from_millis(2000));
    assert_eq!(
        wait_quit
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .as_deref(),
        Some("QUIT :Sleeping now\r\n")
    );
    // Without a sleep message of its own, the normal one is sent.
    assert_eq!(
        wait_silent
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .as_deref(),
        Some("QUIT Normal\r\n")
    );
    let mut closed = Vec::new();
    while !closed.contains(&NetworkId(1)) {
        assert!(Instant::now() < deadline, "no close");
        closed.extend(chat.update(cx, |chat, cx| pump(chat, cx)).1);
        thread::sleep(Duration::from_millis(20));
    }
    chat.update(cx, |chat, cx| {
        // Asleep is neither the user's doing nor a reason to retry.
        for network in [NetworkId(1), NetworkId(2)] {
            let session = &chat.sessions[&network];
            assert!(session.lifecycle.asleep(), "{network:?}");
            assert!(!session.lifecycle.manual_disconnect(), "{network:?}");
            assert!(!session.lifecycle.retry_pending(), "{network:?}");
        }
        assert!(!chat.sessions[&NetworkId(3)].lifecycle.asleep());
        assert!(chat.sessions[&NetworkId(3)].lifecycle.manual_disconnect());
        assert!(!chat.sessions[&NetworkId(1)].lifecycle.retry_pending());
        // The overview records the notice and the result of the wait, with
        // the connection generation, for the next sleep that goes wrong.
        let notes = |network| -> Vec<String> {
            chat.state
                .read(cx)
                .server_messages(network)
                .iter()
                .map(|line| line.text.clone())
                .filter(|text| text.contains("Sleep"))
                .collect()
        };
        let first = notes(NetworkId(1));
        assert!(first[0].contains("sending QUIT"), "{first:?}");
        // Whether the worker ended in time depends on the order of the shared
        // wait, which the silent server uses up.
        assert!(first[1].contains("Sleep QUIT"), "{first:?}");
        assert!(notes(NetworkId(3))[0].contains("disconnected by the user"));
    });

    // The wake: the networks ended for sleep connect again, the other not.
    let generations = chat.update(cx, |chat, cx| {
        let generations =
            [NetworkId(1), NetworkId(2)].map(|n| chat.sessions[&n].lifecycle.generation());
        chat.check_connections_after_wake(WakeSource::Os, cx);
        // A duplicate notice reconnects nothing more.
        chat.check_connections_after_wake(WakeSource::Os, cx);
        generations
    });
    // The reconnects read their passwords first.
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(
            chat.sessions[&NetworkId(1)].lifecycle.generation(),
            generations[0] + 1
        );
        assert_eq!(
            chat.sessions[&NetworkId(2)].lifecycle.generation(),
            generations[1] + 1
        );
        assert_eq!(chat.sessions[&NetworkId(3)].lifecycle.generation(), 0);
        assert!(!chat.sessions[&NetworkId(1)].lifecycle.asleep());
    });
    wait_reconnected
        .recv_timeout(Duration::from_secs(10))
        .expect("the quit network connected again");
    // Its server sees nothing from us until its own read gives up.
    assert_eq!(
        wait_heard.recv_timeout(Duration::from_secs(15)).unwrap(),
        None,
        "a manually disconnected network is not touched"
    );
    chat.update(cx, |chat, _| {
        for network in networks {
            if let Some(connection) = chat.sessions.get_mut(&network).and_then(|s| s.irc.take()) {
                let _ = connection.disconnect();
                connection.wait_closed(std::time::Duration::from_secs(5));
            }
        }
    });
    server_quitting.join().unwrap();
    server_silent.join().unwrap();
    server_manual.join().unwrap();
}

#[gpui::test]
fn sleep_holds_back_a_pending_retry_until_the_wake(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let network = NetworkId(1);
    let generation = chat.update(cx, |chat, cx| {
        match_profile(chat, network, 1);
        let session = chat.sessions.get_mut(&network).unwrap();
        session.active_config = Some(config(1));
        session.lifecycle.schedule_retry(true);
        chat.prepare_for_sleep(cx);
        let session = &chat.sessions[&network];
        // The retry timer's condition no longer holds.
        assert!(session.lifecycle.asleep());
        assert!(!session.lifecycle.retry_pending());
        assert!(session.irc.is_none());
        // The wake reconnects it, as it does the connections quit for sleep.
        let generation = session.lifecycle.generation();
        chat.check_connections_after_wake(WakeSource::Os, cx);
        generation
    });
    cx.run_until_parked();
    chat.update(cx, |chat, _| {
        assert_eq!(
            chat.sessions[&network].lifecycle.generation(),
            generation + 1
        );
        assert!(!chat.sessions[&network].lifecycle.asleep());
        if let Some(connection) = chat.sessions.get_mut(&network).and_then(|s| s.irc.take()) {
            let _ = connection.disconnect();
            connection.wait_closed(std::time::Duration::from_secs(5));
        }
    });
}

#[gpui::test]
fn saved_leaving_messages_reach_the_open_connection(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.sessions.get_mut(&NetworkId(1)).unwrap().active_config = Some(config(1));
        let mut next = chat.saved.clone();
        next.servers[0].quit_message = "Bye all".into();
        next.servers[0].sleep_quit_message = "Zzz".into();
        chat.apply_servers(next.clone(), cx);
        let config = chat.sessions[&NetworkId(1)].active_config.as_ref().unwrap();
        assert_eq!(config.checked_sleep_quit_message(), "Zzz");
        // Values that settings saving lets through are not taken over: the
        // previous one stays, so the QUIT is valid and so is the reconnect.
        for bad in ["a\nb", "a\0b", &"x".repeat(600)] {
            next.servers[0].sleep_quit_message = bad.into();
            next.servers[0].quit_message = bad.into();
            chat.apply_servers(next.clone(), cx);
            let config = chat.sessions[&NetworkId(1)].active_config.as_ref().unwrap();
            assert_eq!(config.checked_sleep_quit_message(), "Zzz");
            assert_eq!(config.quit_message, "Bye all");
            assert!(config.validate().is_ok());
        }
        next.servers[0].quit_message = "Bye all".into();
        next.servers[0].sleep_quit_message = "  ".into();
        chat.apply_servers(next, cx);
        let config = chat.sessions[&NetworkId(1)].active_config.as_ref().unwrap();
        assert_eq!(config.checked_sleep_quit_message(), "Bye all");
    });
}

/// A store whose reads wait until the test lets each one go.
struct HeldReads {
    inner: cayenchat_storage::credentials::MemoryBackend,
    gate: std::sync::Mutex<mpsc::Receiver<()>>,
    holding: std::sync::atomic::AtomicBool,
}

impl cayenchat_storage::credentials::CredentialBackend for HeldReads {
    fn kind(&self) -> cayenchat_storage::CredentialBackendKind {
        self.inner.kind()
    }

    fn is_memory(&self) -> bool {
        true
    }

    fn get(
        &self,
        key: &cayenchat_storage::SecretKey,
    ) -> Result<Option<cayenchat_storage::Secret>, cayenchat_storage::CredentialError> {
        use std::sync::atomic::Ordering::SeqCst;
        self.holding.store(true, SeqCst);
        let released = self
            .gate
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(20));
        self.holding.store(false, SeqCst);
        released.expect("the test lets the read go");
        self.inner.get(key)
    }

    fn set(
        &self,
        key: &cayenchat_storage::SecretKey,
        value: &cayenchat_storage::Secret,
    ) -> Result<(), cayenchat_storage::CredentialError> {
        self.inner.set(key, value)
    }

    fn delete(
        &self,
        key: &cayenchat_storage::SecretKey,
    ) -> Result<(), cayenchat_storage::CredentialError> {
        self.inner.delete(key)
    }
}

#[gpui::test]
fn sleep_holds_back_a_retry_that_is_reading_passwords(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering::SeqCst;
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let network = NetworkId(1);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (release, gate) = mpsc::channel();
    let backend = std::sync::Arc::new(HeldReads {
        inner: cayenchat_storage::credentials::MemoryBackend::new(
            cayenchat_storage::CredentialBackendKind::System,
        ),
        gate: std::sync::Mutex::new(gate),
        holding: Default::default(),
    });
    let (key, destination) = chat.update(cx, |chat, _| {
        match_profile(chat, network, port);
        let id = chat.sessions[&network].profile_id.clone();
        let profile = chat.saved.profile_mut(&id).unwrap();
        profile.allow_plaintext_pass = true;
        profile.set_server_password_saved(true);
        (profile.server_password_key(), profile.destination())
    });
    cayenchat_storage::CredentialStore::with_backend(backend.clone())
        .set_for(&key, &cayenchat_storage::Secret::new("pass"), &destination)
        .unwrap();
    cx.update(|_, cx| {
        cx.set_global(crate::secrets::Worker::start(
            cayenchat_storage::CredentialStore::with_backend(backend.clone()),
        ));
    });
    cx.executor().allow_parking();

    // Registered, then the server drops the link: a retry is scheduled.
    let (drop_link, wait_drop) = mpsc::channel();
    let server = thread::spawn(move || {
        let link = accept_registered(&listener);
        wait_drop.recv().unwrap();
        drop(link);
        listener
    });
    chat.update(cx, |chat, _| {
        let mut config = config(port);
        config.allow_plaintext_pass = true;
        let session = chat.sessions.get_mut(&network).unwrap();
        session.irc = Some(Connection::connect(config.clone()).unwrap());
        session.active_config = Some(config);
    });
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut dropped = false;
    while !chat.update(cx, |chat, cx| {
        let mut batch = Vec::new();
        while let Some(event) = chat
            .sessions
            .get_mut(&network)
            .and_then(|session| session.irc.as_mut())
            .and_then(Connection::try_recv)
        {
            if matches!(
                event,
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered { .. })
            ) && !dropped
            {
                drop_link.send(()).unwrap();
                dropped = true;
            }
            batch.push(event);
        }
        if !batch.is_empty() {
            chat.handle_events(network, batch, Worker::Running, cx);
        }
        chat.sessions[&network].lifecycle.retry_pending()
    }) {
        assert!(Instant::now() < deadline, "no retry");
        thread::sleep(Duration::from_millis(20));
    }
    let listener = server.join().unwrap();
    listener.set_nonblocking(true).unwrap();

    // The retry is due and its read is held: the machine sleeps now.
    cx.executor().advance_clock(Duration::from_secs(3));
    cx.run_until_parked();
    while !backend.holding.load(SeqCst) {
        assert!(Instant::now() < deadline, "no read");
        thread::sleep(Duration::from_millis(5));
    }
    chat.update(cx, |chat, cx| chat.prepare_for_sleep(cx));
    let finish = |cx: &mut gpui::VisualTestContext| {
        // The read looks at the entry twice: for the connection, and for
        // one left by an earlier version.
        release.send(()).unwrap();
        release.send(()).unwrap();
        cx.update(|_, cx| crate::secrets::flush(cx, Duration::from_secs(10)));
        cx.run_until_parked();
    };
    finish(cx);
    chat.update(cx, |chat, _| {
        let session = &chat.sessions[&network];
        assert!(session.lifecycle.asleep());
        assert!(session.irc.is_none(), "connected while asleep");
    });
    assert!(listener.accept().is_err());

    chat.update(cx, |chat, cx| {
        chat.check_connections_after_wake(WakeSource::Os, cx)
    });
    finish(cx);
    let deadline = Instant::now() + Duration::from_secs(10);
    let (mut socket, _) = loop {
        match listener.accept() {
            Ok(accepted) => break accepted,
            Err(error) => assert!(Instant::now() < deadline, "no connection: {error}"),
        }
        thread::sleep(Duration::from_millis(5));
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut reader = BufReader::new(socket.try_clone().unwrap());
    assert!(next_line(&mut reader, "PASS ").is_some());
    socket.flush().unwrap();
    chat.update(cx, |chat, _| {
        assert!(!chat.sessions[&network].lifecycle.asleep());
        if let Some(connection) = chat.sessions.get_mut(&network).and_then(|s| s.irc.take()) {
            let _ = connection.disconnect();
            connection.wait_closed(Duration::from_secs(5));
        }
    });
}
