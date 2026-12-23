// SPDX-License-Identifier: MPL-2.0
//! A toolkit thread using only the public, event-driven client API.
use cayenchat_app::ConnectionStatus;
use cayenchat_headless::host::{Client, Failure};
use cayenchat_storage::{
    CredentialBackendKind, CredentialStore, Destination, Secret, SecretKey, ServerProfile,
    Settings,
    credentials::{CredentialBackend, CredentialError, MemoryBackend},
};
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    sync::{Arc, mpsc},
    task::{Wake, Waker},
    time::{Duration, Instant},
};

const WAIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn paging_during_live_chat() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut profile = ServerProfile {
        id: "test".into(),
        host: "127.0.0.1".into(),
        port: server.local_addr().unwrap().port(),
        use_tls: false,
        nickname: "me".into(),
        username: "me".into(),
        channels: "#room".into(),
        connect_on_startup: true,
        ..Default::default()
    };
    profile.ircv3.chathistory = true;
    let peer = std::thread::spawn(move || {
        let (mut out, _) = server.accept().unwrap();
        out.set_read_timeout(Some(WAIT)).unwrap();
        for line in BufReader::new(out.try_clone().unwrap()).lines() {
            let line = line.unwrap();
            if line.starts_with("CAP LS") {
                out.write_all(
                    b":irc CAP * LS :batch server-time message-tags draft/chathistory\r\n",
                )
                .unwrap();
            } else if let Some(caps) = line.strip_prefix("CAP REQ ") {
                write!(out, ":irc CAP * ACK :{caps}\r\n").unwrap();
            } else if line == "CAP END" {
                out.write_all(b":irc 001 me :Welcome\r\n:irc 005 me CHATHISTORY=20 MSGREFTYPES=msgid,timestamp :supported\r\n:irc 376 me :End\r\n").unwrap();
            } else if line.starts_with("CHATHISTORY TARGETS") {
                out.write_all(b":irc BATCH +t draft/chathistory-targets\r\n:irc BATCH -t\r\n")
                    .unwrap();
            } else if line == "JOIN #room" {
                out.write_all(b":me!m@h JOIN #room\r\n").unwrap();
            } else if line.starts_with("CHATHISTORY LATEST") {
                out.write_all(b":irc BATCH +r chathistory #room\r\n@batch=r;time=2026-09-27T23:50:00.000Z;msgid=m5 :bob!b@h PRIVMSG #room :recent\r\n:irc BATCH -r\r\n").unwrap();
                for i in 0..110 {
                    write!(out, ":bob!b@h PRIVMSG #room :burst{i}\r\n").unwrap();
                }
            } else if line.starts_with("CHATHISTORY BEFORE") {
                assert_eq!(line, "CHATHISTORY BEFORE #room msgid=m5 20");
                out.write_all(b":bob!b@h PRIVMSG #room :live\r\n@draft/chathistory-end :irc BATCH +o chathistory #room\r\n@batch=o;time=2026-09-27T23:40:00.000Z;msgid=m3 :bob!b@h PRIVMSG #room :earlier\r\n:irc BATCH -o\r\n").unwrap();
                // The last history line can be visible while the request is still pending.
                out.write_all(b":bob!b@h PRIVMSG #room :after-page\r\n")
                    .unwrap();
            } else if line.starts_with("QUIT") {
                return;
            }
        }
        panic!("no quit");
    });
    let mut settings = Settings::default();
    settings.servers.push(profile);
    let store =
        CredentialStore::with_backend(Arc::new(MemoryBackend::new(settings.credential_backend)));
    let mut client = Client::open(settings, &store).unwrap();
    tokio::time::timeout(WAIT, async {
        let mut asked = false;
        loop {
            client.poll(WAIT).await.unwrap();
            let Some(row) = client
                .chat()
                .conversations()
                .iter()
                .find(|r| r.name == "#room")
            else {
                continue;
            };
            let id = row.id;
            let lines = client
                .chat()
                .lines(id)
                .unwrap()
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>();
            if !asked && lines.contains(&"burst109") {
                assert!(client.request_older_history(id).unwrap());
                assert!(!client.request_older_history(id).unwrap());
                asked = true;
            } else if lines.contains(&"after-page") {
                assert!(asked);
                let seen = lines
                    .into_iter()
                    .filter(|s| matches!(*s, "earlier" | "recent" | "live"))
                    .collect::<Vec<_>>();
                assert_eq!(seen, ["earlier", "recent", "live"]);
                assert!(!client.request_older_history(id).unwrap());
                break;
            }
        }
    })
    .await
    .unwrap();
    drop(client);
    peer.join().unwrap();
}

struct Window(mpsc::SyncSender<()>);
impl Wake for Window {
    fn wake(self: Arc<Self>) {
        let _ = self.0.try_send(());
    }
}

fn server(listener: TcpListener) {
    for attempt in 0..3 {
        let (mut out, _) = listener.accept().unwrap();
        out.set_read_timeout(Some(WAIT)).unwrap();
        let mut password = false;
        let mut said = false;
        for line in BufReader::new(out.try_clone().unwrap()).lines() {
            let line = line.unwrap();
            if line.starts_with("CAP LS") {
                out.write_all(b":irc CAP * LS :\r\n").unwrap();
            } else if line.starts_with("PASS ") {
                assert!(attempt == 2 && line.contains("test-answer"));
                password = true;
            } else if line.starts_with("USER ") {
                if attempt < 2 {
                    out.write_all(b":irc 464 me :Password required\r\nERROR :Closing link\r\n")
                        .unwrap();
                    // Finish sending the refusal, then read through EOF. Dropping
                    // a socket with CAP END pending can reset it before 464 arrives.
                    out.shutdown(std::net::Shutdown::Write).unwrap();
                    continue;
                }
                assert!(password);
                out.write_all(b":irc 433 * me :Nickname in use\r\n")
                    .unwrap();
            } else if line == "NICK next" {
                out.write_all(b":irc 001 next :Welcome\r\n:irc 376 next :End of MOTD\r\n")
                    .unwrap();
            } else if line.starts_with("JOIN #room") {
                out.write_all(b":next!me@host JOIN #room\r\n").unwrap();
            } else if line == "JOIN #side" {
                out.write_all(b":next!me@host JOIN #side\r\n").unwrap();
            } else if line == "JOIN #locked" {
                out.write_all(
                    b":irc 475 next #other :bad key\r\n:irc 475 next #LOCKED :bad key\r\n",
                )
                .unwrap();
            } else if line == "JOIN #locked test-key" {
                out.write_all(b":next!me@host JOIN #locked\r\n").unwrap();
            } else if line == "JOIN #later" || line == "JOIN #later wrong" {
                out.write_all(b":irc 475 next #later :bad key\r\n").unwrap();
            } else if line == "PRIVMSG #room :hello room" {
                said = true;
                out.write_all(b":alice!user@host PRIVMSG #room :received\r\n")
                    .unwrap();
            } else if line.starts_with("QUIT") {
                assert!(said);
                return;
            }
        }
    }
    panic!("no QUIT");
}

#[tokio::test]
async fn a_manual_connection_can_answer_a_refusal_join_chat_and_quit() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let peer = std::thread::spawn(move || server(listener));
    tokio::task::spawn_blocking(move || {
        let mut settings = Settings::default();
        settings.servers.push(ServerProfile {
            id: "test".into(),
            host: "127.0.0.1".into(),
            port,
            use_tls: false,
            allow_plaintext_pass: true,
            nickname: "me".into(),
            nick_collision: cayenchat_storage::NickCollision::Dialog,
            username: "me".into(),
            connect_on_startup: false,
            ..Default::default()
        });
        let store = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            settings.credential_backend,
        )));
        let key = settings.servers[0].server_password_key();
        let mut client = Client::open(settings, &store).unwrap();
        let net = client.chat().networks()[0].id;
        let (send, events) = mpsc::sync_channel(1);
        let wake = Waker::from(Arc::new(Window(send)));
        let until = |client: &mut Client, done: &dyn Fn(&Client) -> bool| {
            let end = Instant::now() + WAIT;
            while !done(client) {
                events
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .unwrap();
                client.drain(&wake).unwrap();
            }
        };
        assert!(!client.drain(&wake).unwrap());
        let ask = |client: &mut Client| {
            client.connect(net).unwrap();
            assert_eq!(client.connect(net), Err(Failure::Busy));
            until(client, &|c| c.password_request(net).is_some());
            assert_eq!(
                client.take_problem(),
                Some((net, Failure::PasswordRequired))
            );
            client.password_request(net).unwrap()
        };
        let old = ask(&mut client);
        client.disconnect(net).unwrap();
        let prompt = ask(&mut client);
        let answer = Secret::new("test-answer");
        assert!(prompt.missing.server && !prompt.missing.sasl);
        assert_eq!(
            client.answer_passwords(&old, Some(&answer), None),
            Err(Failure::Stale)
        );
        assert_eq!(
            client.answer_passwords(&prompt, None, None),
            Err(Failure::PasswordRequired)
        );
        client
            .answer_passwords(&prompt, Some(&answer), None)
            .unwrap();
        until(&mut client, &|c| c.nickname_request(net).is_some());
        let nick = client.nickname_request(net).unwrap();
        assert_eq!(nick.rejected, "me");
        assert_eq!(
            client.answer_nickname(&nick, "invalid name"),
            Err(Failure::Nickname)
        );
        client.answer_nickname(&nick, "next").unwrap();
        assert_eq!(client.answer_nickname(&nick, "other"), Err(Failure::Stale));
        until(&mut client, &|c| {
            c.chat().status(net) == Some(&ConnectionStatus::Online)
        });
        client.submit("/join #room").unwrap();
        until(&mut client, &|c| {
            c.selected()
                .is_some_and(|id| c.chat().is_active_channel(id))
        });
        let room = client.selected().unwrap();
        client.submit("/join #locked").unwrap();
        until(&mut client, &|c| !c.channel_key_requests().is_empty());
        assert_eq!(client.channel_key_requests().len(), 1);
        let locked = client.channel_key_requests()[0].clone();
        assert_eq!(locked.channel, "#locked");
        client.submit("/join #side").unwrap();
        until(&mut client, &|c| c.selected().is_some_and(|id| id != room));
        let side = client.selected();
        let key_answer = Secret::new("test-key");
        assert_eq!(
            client.answer_channel_key(&locked, Some(&Secret::new("a b"))),
            Err(Failure::InvalidKey)
        );
        client
            .answer_channel_key(&locked, Some(&key_answer))
            .unwrap();
        until(&mut client, &|c| {
            c.chat()
                .conversations()
                .iter()
                .any(|row| row.name == "#locked" && c.chat().is_active_channel(row.id))
        });
        assert_eq!(client.selected(), side);
        assert!(client.channel_key_requests().is_empty());
        client.select(room).unwrap();
        client.submit("hello room").unwrap();
        until(&mut client, &|c| {
            c.chat()
                .lines(room)
                .is_some_and(|lines| lines.iter().any(|m| m.text == "received"))
        });
        client.submit("/join #later").unwrap();
        until(&mut client, &|c| !c.channel_key_requests().is_empty());
        let first = client.channel_key_requests()[0].clone();
        client
            .answer_channel_key(&first, Some(&Secret::new("wrong")))
            .unwrap();
        until(&mut client, &|c| !c.channel_key_requests().is_empty());
        assert_eq!(client.answer_channel_key(&first, None), Err(Failure::Stale));
        let retry = client.channel_key_requests()[0].clone();
        client.answer_channel_key(&retry, None).unwrap();
        assert!(client.channel_key_requests().is_empty());

        client.submit("/join #later").unwrap();
        until(&mut client, &|c| !c.channel_key_requests().is_empty());
        let late = client.channel_key_requests()[0].clone();
        client.disconnect(net).unwrap();
        assert_eq!(
            client.answer_channel_key(&late, Some(&key_answer)),
            Err(Failure::Stale)
        );
        until(&mut client, &|c| {
            matches!(
                c.chat().status(net),
                Some(ConnectionStatus::Disconnected(_))
            )
        });
        assert!(store.get(&key).unwrap().is_none());
    })
    .await
    .unwrap();
    peer.join().unwrap();
}

#[tokio::test]
async fn an_unanswered_join_cannot_prompt_on_the_next_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut settings = Settings::default();
    settings.servers.push(ServerProfile {
        id: "test".into(),
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        use_tls: false,
        nickname: "me".into(),
        nick_collision: cayenchat_storage::NickCollision::Dialog,
        username: "me".into(),
        connect_on_startup: true,
        ..Default::default()
    });
    let peer = std::thread::spawn(move || {
        for first in [true, false] {
            let (mut out, _) = listener.accept().unwrap();
            out.set_read_timeout(Some(WAIT)).unwrap();
            for line in BufReader::new(out.try_clone().unwrap()).lines() {
                let line = line.unwrap();
                if line.starts_with("CAP LS") {
                    out.write_all(b":irc CAP * LS :\r\n").unwrap();
                } else if line.starts_with("USER ") {
                    if first {
                        out.write_all(b":irc 001 me :Welcome\r\n:irc 376 me :End\r\n")
                            .unwrap();
                    } else {
                        // The nickname prompt tells us the preceding 475 was processed.
                        out.write_all(b":irc 475 * #old :bad key\r\n:irc 433 * me :In use\r\n")
                            .unwrap();
                    }
                } else if line == "JOIN #old" {
                    assert!(first);
                    break;
                } else if line.starts_with("QUIT") {
                    return;
                }
            }
        }
    });
    let store =
        CredentialStore::with_backend(Arc::new(MemoryBackend::new(settings.credential_backend)));
    let mut client = Client::open(settings, &store).unwrap();
    let net = client.chat().networks()[0].id;
    tokio::time::timeout(WAIT, async {
        while client.chat().status(net) != Some(&ConnectionStatus::Online) {
            client.poll(WAIT).await.unwrap();
        }
        client.submit("/join #old").unwrap();
        while client.nickname_request(net).is_none() {
            client.poll(WAIT).await.unwrap();
        }
        assert!(client.channel_key_requests().is_empty());
    })
    .await
    .unwrap();
    drop(client);
    peer.join().unwrap();
}

/// Registers three connections that must all send the password saved when the
/// client opened. The first is dropped on `drop_first`, after the client has
/// seen it online, so that it retries by itself.
fn original_password_server(listener: TcpListener, drop_first: mpsc::Receiver<()>) {
    for attempt in 0..3 {
        let (mut out, _) = listener.accept().unwrap();
        out.set_read_timeout(Some(WAIT)).unwrap();
        let mut password = false;
        for line in BufReader::new(out.try_clone().unwrap()).lines() {
            let line = line.unwrap();
            if line.starts_with("CAP LS") {
                out.write_all(b":irc CAP * LS :\r\n").unwrap();
            } else if let Some(sent) = line.strip_prefix("PASS ") {
                assert_eq!(sent.trim_start_matches(':'), "test-original");
                password = true;
            } else if line.starts_with("USER ") {
                assert!(password);
                out.write_all(b":irc 001 me :Welcome\r\n:irc 376 me :End of MOTD\r\n")
                    .unwrap();
                if attempt == 0 {
                    drop_first.recv_timeout(WAIT).unwrap();
                    break;
                }
            } else if line.starts_with("QUIT") {
                break;
            }
        }
    }
}

/// Another program moves the startup profile and saves its new password as
/// soon as the manual profile's secret is read.
struct MovedOnRead {
    inner: MemoryBackend,
    on: SecretKey,
    moved: SecretKey,
    replacement: Secret,
}

impl CredentialBackend for MovedOnRead {
    fn kind(&self) -> CredentialBackendKind {
        self.inner.kind()
    }
    fn get(&self, key: &SecretKey) -> Result<Option<Secret>, CredentialError> {
        if key.name() == self.on.name() {
            self.inner.set(&self.moved, &self.replacement)?;
        }
        self.inner.get(key)
    }
    fn set(&self, key: &SecretKey, value: &Secret) -> Result<(), CredentialError> {
        self.inner.set(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), CredentialError> {
        self.inner.delete(key)
    }
}

/// The store names secrets by profile ID, so what another program saves after
/// moving the profile to a new server must not reach the old one.
#[tokio::test]
async fn a_password_saved_later_is_not_sent_to_the_open_clients_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (drop_first, dropped) = mpsc::sync_channel(1);
    let peer = std::thread::spawn(move || original_password_server(listener, dropped));
    tokio::task::spawn_blocking(move || {
        let profile = |id: &str, connect_on_startup| ServerProfile {
            id: id.into(),
            host: "127.0.0.1".into(),
            port,
            use_tls: false,
            allow_plaintext_pass: true,
            nickname: "me".into(),
            username: "me".into(),
            connect_on_startup,
            server_saved: true,
            ..Default::default()
        };
        let mut settings = Settings::default();
        // The manual profile comes first, so reading it would come first.
        settings.servers = vec![profile("manual", false), profile("test", true)];
        let manual = settings.servers[0].server_password_key();
        let key = settings.servers[1].server_password_key();
        let here = settings.servers[1].destination();
        let there = Destination::new("b.example", false, false);
        // The entry the other program writes for its new server.
        let scratch = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            settings.credential_backend,
        )));
        let replacement = Secret::new("test-replacement");
        scratch.set_for(&key, &replacement, &there).unwrap();
        let backend = MovedOnRead {
            inner: MemoryBackend::new(settings.credential_backend),
            on: manual.bound(),
            moved: key.bound(),
            replacement: scratch.get(&key.bound()).unwrap().unwrap(),
        };
        let store = CredentialStore::with_backend(Arc::new(backend));
        store
            .set_for(&manual, &Secret::new("test-manual"), &here)
            .unwrap();
        store
            .set_for(&key, &Secret::new("test-original"), &here)
            .unwrap();
        let mut client = Client::open(settings, &store).unwrap();
        // Another program changes the destination and saves its password.
        store.delete(&key).unwrap();
        store.set_for(&key, &replacement, &there).unwrap();
        let networks = client.chat().networks();
        let (manual, net) = (networks[0].id, networks[1].id);
        // A manual profile asks instead of sending a saved password.
        client.connect(manual).unwrap();
        assert!(client.password_request(manual).unwrap().missing.server);
        client.disconnect(manual).unwrap();
        let (send, events) = mpsc::sync_channel(1);
        let wake = Waker::from(Arc::new(Window(send)));
        let until = |client: &mut Client, online: bool| {
            let end = Instant::now() + WAIT;
            client.drain(&wake).unwrap();
            while matches!(client.chat().status(net), Some(ConnectionStatus::Online)) != online {
                events
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .unwrap();
                client.drain(&wake).unwrap();
            }
        };
        until(&mut client, true); // startup
        drop_first.send(()).unwrap();
        until(&mut client, false);
        until(&mut client, true); // automatic retry
        client.disconnect(net).unwrap();
        until(&mut client, false);
        client.connect(net).unwrap(); // manual reconnect
        until(&mut client, true);
    })
    .await
    .unwrap();
    peer.join().unwrap();
}

/// A password of an earlier version has no record of its server: a client that
/// cannot ask holds the connection (D090).
#[tokio::test]
async fn an_unapproved_password_holds_the_embedded_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut profile = ServerProfile {
        id: "test".into(),
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        use_tls: false,
        allow_plaintext_pass: true,
        nickname: "me".into(),
        username: "me".into(),
        connect_on_startup: true,
        server_saved: true,
        ..Default::default()
    };
    profile.set_server_password_saved(true);
    let key = profile.server_password_key();
    let mut settings = Settings::default();
    settings.servers = vec![profile];
    let store =
        CredentialStore::with_backend(Arc::new(MemoryBackend::new(settings.credential_backend)));
    store.set(&key, &Secret::new("test-password")).unwrap();
    let mut client = Client::open(settings, &store).unwrap();
    let held = client.take_problem().map(|(_, failure)| failure);
    assert!(matches!(held, Some(Failure::StoredApproval)));
    assert!(listener.accept().is_err(), "nothing connects");
    assert_eq!(store.get(&key).unwrap(), Some(Secret::new("test-password")));
}
