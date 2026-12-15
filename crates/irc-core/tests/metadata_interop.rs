// SPDX-License-Identifier: MPL-2.0
//! Interoperability check of the avatar metadata subset against a real,
//! independent server (spec/development.md, "IRC metadata interoperability").
//! Ignored by default; it needs a disposable local server, for example the
//! pinned Ergo that `scripts/ergo-metadata-interop.sh` builds and runs:
//!
//! ```text
//! CAYENCHAT_INTEROP_IRC=127.0.0.1:36667 \
//!   cargo test --locked -p cayenchat-irc-core --test metadata_interop -- --ignored --nocapture
//! ```
//!
//! CayenChat's own connection code is the client under test; a minimal raw
//! client plays the other users. Nicknames and the channel carry a per-run
//! suffix, and every URL points at example.com: nothing is fetched.

use std::{
    io::BufRead,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use cayenchat_irc_core::{AvatarRequestFailure, Event, Ircv3Options, WireDirection};

mod common;
use common::{Raw, TIMEOUT, server};

/// Another user, speaking raw IRC with `batch` and `draft/metadata-2`.
type Peer = Raw;

impl Peer {
    fn connect(host: &str, port: u16, nick: &str) -> Self {
        let mut peer = Raw::open(host, port, nick, TIMEOUT);
        for line in [
            "CAP LS 302".to_owned(),
            format!("NICK {nick}"),
            format!("USER {nick} 0 * :{nick}"),
            "CAP REQ :batch draft/metadata-2".into(),
            "CAP END".into(),
        ] {
            peer.send(&line);
        }
        peer.expect(|line| line.contains(" 376 ") || line.contains(" 422 "));
        peer.send("METADATA * SUB avatar");
        peer.expect(|line| line.contains(" 770 "));
        peer
    }

    /// Reads for `period`, returning every line.
    fn drain(&mut self, period: Duration) -> Vec<String> {
        let deadline = Instant::now() + period;
        let mut lines = Vec::new();
        while Instant::now() < deadline {
            let mut line = String::new();
            if let Ok(n) = self.reader.read_line(&mut line)
                && n > 0
            {
                let line = line.trim_end().to_owned();
                println!("{} << {line}", self.name);
                if let Some(token) = line.strip_prefix("PING ") {
                    self.send(&format!("PONG {token}"));
                }
                lines.push(line);
            }
        }
        lines
    }
}

/// CayenChat's connection and everything it reported.
type Client = common::Client;

impl Client {
    fn connect(host: &str, port: u16, nick: &str, channel: &str) -> Self {
        let mut config = Self::config(host, port, nick, vec![channel.into()]);
        config.ircv3 = Ircv3Options {
            batch: true,
            metadata: true,
            ..Ircv3Options::default()
        };
        Self::start(config)
    }

    /// Waits for the answer to our request `request`.
    fn own(&mut self, request: u64) -> Event {
        self.wait("own avatar answer", |event| {
            matches!(event, Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar { request: Some(r), .. }) | Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatarFailed { request: r, .. }) if *r == request)
        })
    }

    fn sent(&self, prefix: &str) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event, Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire { direction: WireDirection::Sent, line, .. }) if line.starts_with(prefix)))
            .count()
    }
}

fn avatar(nickname: &str, url: Option<&str>) -> Event {
    Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar {
        nickname: nickname.into(),
        url: url.map(str::to_owned),
    })
}

#[test]
#[ignore = "needs a disposable local metadata server (CAYENCHAT_INTEROP_IRC)"]
fn avatar_metadata_against_a_real_server() {
    let Some((host, port)) = server() else {
        panic!("set CAYENCHAT_INTEROP_IRC=host:port");
    };
    let run = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        % 100_000;
    let (me, bob, carol, dave) = (
        format!("cc{run}"),
        format!("bob{run}"),
        format!("carol{run}"),
        format!("dave{run}"),
    );
    let channel = format!("#cc-interop-{run}");
    let url = |name: &str| format!("https://example.com/{name}.png");

    // Bob is there first, with an avatar.
    let mut peer = Peer::connect(&host, port, &bob);
    peer.send(&format!("METADATA * SET avatar :{}", url("bob")));
    peer.expect(|line| line.contains(" 761 "));
    peer.send(&format!("JOIN {channel}"));
    peer.expect(|line| line.contains(" 366 "));

    // Negotiation, subscription, our own state and initial delivery.
    let mut client = Client::connect(&host, port, &me, &channel);
    client.wait("MetadataReady", |event| {
        *event == Event::Metadata(cayenchat_irc_core::MetadataEvent::MetadataReady)
    });
    assert_eq!(
        client.wait("own state", |event| matches!(
            event,
            Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar { .. })
        )),
        Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar {
            url: None,
            request: None
        })
    );
    client.wait("bob's avatar on join", |event| {
        *event == avatar(&bob, Some(&url("bob")))
    });
    peer.expect(|line| line.contains(&format!(":{me}!")) && line.contains("JOIN"));

    // Publish, confirmed by the server and seen by the other user.
    client
        .connection
        .set_own_avatar(1, Some(&url("me")))
        .unwrap();
    assert_eq!(
        client.own(1),
        Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar {
            url: Some(url("me")),
            request: Some(1)
        })
    );
    peer.expect(|line| line.contains(&format!(" {me} avatar ")) && line.contains(&url("me")));

    // Change it.
    client
        .connection
        .set_own_avatar(2, Some(&url("me2")))
        .unwrap();
    assert!(matches!(
        client.own(2),
        Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar {
            request: Some(2),
            ..
        })
    ));
    peer.expect(|line| line.contains(&url("me2")));

    // Bob changes his; we follow.
    peer.send(&format!("METADATA * SET avatar :{}", url("bob2")));
    client.wait("bob's change", |event| {
        *event == avatar(&bob, Some(&url("bob2")))
    });

    // Carol joins after us, with an avatar set beforehand: the server does
    // not announce it, so CayenChat looks her up once.
    let mut later = Peer::connect(&host, port, &carol);
    later.send(&format!("METADATA * SET avatar :{}", url("carol")));
    later.expect(|line| line.contains(" 761 "));
    later.send(&format!("JOIN {channel}"));
    client.wait("carol's avatar after joining", |event| {
        *event == avatar(&carol, Some(&url("carol")))
    });
    assert_eq!(client.sent(&format!("METADATA {carol} GET avatar")), 1);

    // Nickname change moves it; quitting ends it.
    later.send(&format!("NICK {dave}"));
    client.wait("move", |event| {
        *event
            == Event::Metadata(cayenchat_irc_core::MetadataEvent::AvatarMoved {
                from: carol.clone(),
                to: dave.clone(),
            })
    });
    later.send("QUIT :bye");
    client.wait("dave quit", |event| *event == avatar(&dave, None));

    // Someone else takes the name, without an avatar: looked up, none.
    let mut reuse = Peer::connect(&host, port, &dave);
    reuse.send(&format!("JOIN {channel}"));
    client.wait("lookup of the new dave", |event| {
        matches!(event, Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire { direction: WireDirection::Sent, line, .. }) if *line == format!("METADATA {dave} GET avatar"))
    });
    client.wait("answer for the new dave", |event| {
        matches!(event, Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire { direction: WireDirection::Received, line, .. }) if line.contains(&format!(" 766 {me} {dave} avatar")))
    });
    thread::sleep(Duration::from_millis(500));
    while let Some(event) = client.connection.try_recv() {
        client.events.push(event);
    }
    let reused: Vec<_> = client
        .events
        .iter()
        .filter(|event| matches!(event, Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar { nickname, url: Some(_) }) if *nickname == dave))
        .collect();
    assert!(reused.is_empty(), "new occupant got an avatar: {reused:?}");

    // Remove ours: only the avatar key, confirmed, seen by Bob.
    client.connection.set_own_avatar(3, None).unwrap();
    assert_eq!(
        client.own(3),
        Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar {
            url: None,
            request: Some(3)
        })
    );
    peer.expect(|line| line.contains(" 766 ") && line.contains(&format!(" {me} avatar")));

    // Rejection: Ergo limits key + value to 350 bytes.
    let long = format!("https://example.com/{}.png", "a".repeat(340));
    client.connection.set_own_avatar(4, Some(&long)).unwrap();
    let rejected = client.own(4);
    println!("long value: {rejected:?}");
    assert!(matches!(
        rejected,
        Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatarFailed {
            failure: AvatarRequestFailure::Rejected { .. },
            ..
        })
    ));

    // Rate limit: Ergo allows 10 changes per 2 minutes by default.
    let mut limited = None;
    for request in 5..20 {
        client
            .connection
            .set_own_avatar(request, Some(&url(&format!("r{request}"))))
            .unwrap();
        if let Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatarFailed {
            failure: failure @ AvatarRequestFailure::RateLimited { .. },
            ..
        }) = client.own(request)
        {
            limited = Some(failure);
            break;
        }
    }
    println!("rate limit: {limited:?}");
    assert!(limited.is_some(), "no RATE_LIMITED within 15 changes");

    // Reconnect: our draft is not republished; the server reports what it
    // kept, and Bob's avatar arrives again.
    let published = client.sent("METADATA * SET");
    client.connection.disconnect().unwrap();
    client.wait("disconnect", |event| {
        matches!(
            event,
            Event::Connection(cayenchat_irc_core::ConnectionEvent::Closed(_))
        )
    });
    let mut again = Client::connect(&host, port, &me, &channel);
    again.wait("MetadataReady", |event| {
        *event == Event::Metadata(cayenchat_irc_core::MetadataEvent::MetadataReady)
    });
    let kept = again.wait("own state", |event| {
        matches!(
            event,
            Event::Metadata(cayenchat_irc_core::MetadataEvent::OwnAvatar { .. })
        )
    });
    println!("after reconnect: {kept:?} (published {published} SETs before)");
    again.wait("bob again", |event| {
        *event == avatar(&bob, Some(&url("bob2")))
    });
    assert_eq!(again.sent("METADATA * SET"), 0, "nothing republished");
    peer.drain(Duration::from_millis(300));
    reuse.send("QUIT :bye");
    peer.send("QUIT :bye");
    again.connection.disconnect().unwrap();
}

/// Request counts for a burst of joiners and repeated updates: lookups stay
/// one per new user, spaced out, and updates cause no requests at all.
#[test]
#[ignore = "needs a disposable local metadata server (CAYENCHAT_INTEROP_IRC)"]
fn join_bursts_and_repeated_updates_stay_bounded() {
    let Some((host, port)) = server() else {
        panic!("set CAYENCHAT_INTEROP_IRC=host:port");
    };
    let run = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        % 100_000;
    let channel = format!("#cc-burst-{run}");
    let mut client = Client::connect(&host, port, &format!("cb{run}"), &channel);
    client.wait("MetadataReady", |event| {
        *event == Event::Metadata(cayenchat_irc_core::MetadataEvent::MetadataReady)
    });
    client.wait(
        "joined",
        |event| matches!(event, Event::Roster(cayenchat_irc_core::RosterEvent::Names { users, .. }) if !users.is_empty()),
    );

    const JOINERS: usize = 24;
    let mut peers: Vec<Peer> = (0..JOINERS)
        .map(|n| {
            let mut peer = Peer::connect(&host, port, &format!("j{n}x{run}"));
            if n % 2 == 0 {
                peer.send(&format!(
                    "METADATA * SET avatar :https://example.com/j{n}.png"
                ));
            }
            peer
        })
        .collect();
    let started = Instant::now();
    for peer in &mut peers {
        peer.send(&format!("JOIN {channel}"));
    }
    // Every even joiner's avatar arrives through a lookup, in any order.
    let joined_with_avatar = |events: &[Event]| {
        events
            .iter()
            .filter(|event| matches!(event, Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar { nickname, url: Some(_) }) if nickname.starts_with('j')))
            .count()
    };
    while joined_with_avatar(&client.events) < JOINERS / 2 {
        client.wait("joiner avatars", |event| {
            matches!(
                event,
                Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar { .. })
            )
        });
    }
    let elapsed = started.elapsed();
    // Joiners without an avatar are looked up after the ones above, so wait
    // until every joiner has been asked about (within the spaced-out budget).
    let lookup_lines = |client: &Client| -> Vec<String> {
        client
            .events
            .iter()
            .filter_map(|event| match event {
                Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire {
                    direction: WireDirection::Sent,
                    line,
                    ..
                }) if line.starts_with("METADATA j") => Some(line.clone()),
                _ => None,
            })
            .collect()
    };
    let deadline = Instant::now() + Duration::from_millis(2000 + 500 * JOINERS as u64 + 5000);
    while lookup_lines(&client).len() < JOINERS && Instant::now() < deadline {
        if let Some(event) = client.connection.try_recv() {
            client.events.push(event);
        } else {
            thread::sleep(Duration::from_millis(50));
        }
    }
    let lines = lookup_lines(&client);
    let lookups = lines.len();
    println!("{JOINERS} joiners: {lookups} lookups in {elapsed:?}");
    assert_eq!(lookups, JOINERS, "one lookup per joiner, no repeats");
    for n in 0..JOINERS {
        let nick = format!("j{n}x{run}");
        let asked = lines
            .iter()
            .filter(|line| line.split_whitespace().nth(1) == Some(nick.as_str()))
            .count();
        assert_eq!(asked, 1, "{nick} looked up exactly once: {lines:?}");
    }
    // At most two per second after the 2 s pause.
    assert!(elapsed >= Duration::from_millis(2000 + 500 * (JOINERS as u64 / 2 - 1)));

    // Repeated updates by one member: followed, and no request sent.
    let before = client.sent("METADATA");
    for version in 0..8 {
        peers[0].send(&format!(
            "METADATA * SET avatar :https://example.com/v{version}.png"
        ));
    }
    let nick = format!("j0x{run}");
    client.wait("last update", |event| {
        matches!(event, Event::Metadata(cayenchat_irc_core::MetadataEvent::UserAvatar { nickname, url: Some(url) }) if *nickname == nick && url.ends_with("v7.png"))
    });
    assert_eq!(client.sent("METADATA"), before, "updates cost no requests");
    // A NAMES refresh asks nothing either.
    client
        .connection
        .send_command(&format!("/names {channel}"), None)
        .ok();
    thread::sleep(Duration::from_secs(3));
    while let Some(event) = client.connection.try_recv() {
        client.events.push(event);
    }
    assert_eq!(client.sent("METADATA"), before, "NAMES triggers no lookups");
    for peer in &mut peers {
        peer.send("QUIT :bye");
    }
    client.connection.disconnect().unwrap();
}
