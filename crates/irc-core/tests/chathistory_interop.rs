// SPDX-License-Identifier: MPL-2.0
//! Interoperability check of recent channel history (`draft/chathistory`)
//! against a real, independent server (spec/development.md, "IRC
//! interoperability with Ergo"). Ignored by default; it needs a disposable
//! local server, for example the pinned Ergo that
//! `scripts/ergo-metadata-interop.sh` builds and runs:
//!
//! ```text
//! CAYENCHAT_INTEROP_IRC=127.0.0.1:36667 \
//!   cargo test --locked -p cayenchat-irc-core --test chathistory_interop -- --ignored --nocapture
//! ```
//!
//! A minimal raw client speaks first; CayenChat's own connection code then
//! joins and asks for history. Nicknames and channels carry a per-run suffix.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cayenchat_irc_core::{
    Event, HISTORY_LIMIT, HistoryMessage, HistoryResume, Ircv3Options, MessageReference,
    OlderHistoryStatus, WireDirection,
};

mod common;
use common::{Raw, server};

/// Ergo's default fakelag lets a client send about two lines a second after
/// a short burst, so filling a channel takes a while.
const FILL_TIMEOUT: Duration = Duration::from_secs(60);

fn suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    format!("{:x}", nanos % 0xffffff)
}

/// Another user speaking raw IRC without any capability.
type Peer = Raw;

impl Peer {
    fn connect(host: &str, port: u16, nick: &str) -> Self {
        let mut peer = Raw::open(host, port, "peer", FILL_TIMEOUT);
        peer.send(&format!("NICK {nick}"));
        peer.send(&format!("USER {nick} 0 * :{nick}"));
        peer.expect(|line| line.contains(" 376 ") || line.contains(" 422 "));
        peer
    }
}

type Client = common::Client;

impl Client {
    fn connect(host: &str, port: u16, nick: &str, channels: Vec<String>) -> Self {
        Self::resume(host, port, nick, channels, Vec::new())
    }

    fn resume(
        host: &str,
        port: u16,
        nick: &str,
        channels: Vec<String>,
        resume_history: Vec<HistoryResume>,
    ) -> Self {
        let mut config = Self::config(host, port, nick, channels);
        config.resume_history = resume_history;
        config.ircv3 = Ircv3Options {
            chathistory: true,
            ..Ircv3Options::default()
        };
        Self::start(config)
    }

    fn older_page(
        &mut self,
        channel: &str,
        request: u64,
        reference: MessageReference,
    ) -> (Vec<HistoryMessage>, OlderHistoryStatus) {
        self.connection
            .request_older_history(channel, request, reference, HISTORY_LIMIT)
            .unwrap();
        match self.wait(
            "older page",
            |event| matches!(event, Event::History(cayenchat_irc_core::HistoryEvent::OlderChannelHistory { request: r, .. }) if *r == request),
        ) {
            Event::History(cayenchat_irc_core::HistoryEvent::OlderChannelHistory { status, .. }) => {
                (self.take_lines(channel, Some(request)), status)
            }
            _ => unreachable!(),
        }
    }

    /// The streamed lines of a reply that has ended, in arrival order.
    fn take_lines(&mut self, channel: &str, request: Option<u64>) -> Vec<HistoryMessage> {
        let mut lines = Vec::new();
        self.events.retain(|event| match event {
            Event::History(cayenchat_irc_core::HistoryEvent::HistoryLine {
                channel: c,
                request: r,
                message,
            }) if c.eq_ignore_ascii_case(channel) && *r == request => {
                lines.push(message.clone());
                false
            }
            _ => true,
        });
        lines
    }

    fn history(&mut self, channel: &str) -> Vec<HistoryMessage> {
        self.history_reply(channel).0
    }

    fn history_reply(&mut self, channel: &str) -> (Vec<HistoryMessage>, bool) {
        match self.wait("history reply", |event| {
            matches!(event, Event::History(cayenchat_irc_core::HistoryEvent::ChannelHistory { channel: c, .. }) if c.eq_ignore_ascii_case(channel))
        }) {
            Event::History(cayenchat_irc_core::HistoryEvent::ChannelHistory { incomplete, .. }) => {
                (self.take_lines(channel, None), incomplete)
            }
            _ => unreachable!(),
        }
    }

    fn quit(self) {
        self.connection.disconnect().unwrap();
        let mut client = self;
        client.wait("disconnect", |event| {
            matches!(
                event,
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Closed(_))
            )
        });
    }
}

#[test]
#[ignore = "needs a disposable local IRC server with chathistory (CAYENCHAT_INTEROP_IRC)"]
fn recent_channel_history_against_a_real_server() {
    let (host, port) = server().expect("set CAYENCHAT_INTEROP_IRC=host:port");
    let run = suffix();
    let busy = format!("#hist{run}");
    let quiet = format!("#quiet{run}");
    let mut peer = Peer::connect(&host, port, &format!("pe{run}"));
    peer.send(&format!("JOIN {busy}"));
    peer.expect(|line| line.contains(" 366 "));
    peer.send(&format!("JOIN {quiet}"));
    peer.expect(|line| line.contains(" 366 "));
    // More lines than CayenChat asks for.
    let total = HISTORY_LIMIT + 10;
    for index in 0..total {
        peer.send(&format!("PRIVMSG {busy} :line {index}"));
    }
    // Let the server store them before the client joins.
    peer.send(&format!("PING :stored{run}"));
    peer.expect(|line| line.contains(&format!("stored{run}")));

    let mut client = Client::connect(
        &host,
        port,
        &format!("cc{run}"),
        vec![busy.clone(), quiet.clone()],
    );
    client.wait("chathistory negotiated", |event| {
        matches!(event, Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Diagnostic { message, .. }) if message.contains("draft/chathistory enabled"))
    });
    let busy_history = client.history(&busy);
    assert!(
        busy_history.len() <= HISTORY_LIMIT,
        "{}",
        busy_history.len()
    );
    // Without event-playback Ergo 2.19 reports events (our own JOIN) as
    // PRIVMSGs from HistServ; they count against the limit and are shown
    // like any other history line.
    let (events, lines): (Vec<_>, Vec<_>) =
        busy_history.iter().partition(|m| m.sender == "HistServ");
    assert!(
        events.iter().all(|m| m.text.contains("joined")),
        "{events:?}"
    );
    let texts: Vec<_> = lines.iter().map(|m| m.text.clone()).collect();
    assert!(
        texts.len() + events.len() == HISTORY_LIMIT,
        "{}",
        texts.len()
    );
    let expected: Vec<_> = (total - texts.len()..total)
        .map(|index| format!("line {index}"))
        .collect();
    assert_eq!(texts, expected);
    assert!(
        busy_history
            .iter()
            .all(|m| m.msgid.is_some() && m.server_time.is_some())
    );
    // Nobody spoke: only the joins that Ergo reports through HistServ.
    let quiet_history = client.history(&quiet);
    assert!(
        quiet_history.iter().all(|m| m.sender == "HistServ"),
        "{quiet_history:?}"
    );
    // Requests went out one at a time, with our limit.
    let requests: Vec<_> = client
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire {
                direction: WireDirection::Sent,
                line,
                ..
            }) if line.starts_with("CHATHISTORY") && !line.starts_with("CHATHISTORY TARGETS") => {
                Some(line.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        requests,
        [
            format!("CHATHISTORY LATEST {busy} * {HISTORY_LIMIT}"),
            format!("CHATHISTORY LATEST {quiet} * {HISTORY_LIMIT}"),
        ]
    );
    // History never arrived as live messages; a new line does.
    peer.send(&format!("PRIVMSG {busy} :live after history"));
    client.wait("live line", |event| {
        matches!(event, Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage { text, replayed: false, .. }) if text == "live after history")
    });
    let live = client
        .events
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage { .. })
            )
        })
        .count();
    assert_eq!(live, 1);
}

#[test]
#[ignore = "needs a disposable local IRC server with chathistory (CAYENCHAT_INTEROP_IRC)"]
fn older_channel_history_pages_against_a_real_server() {
    let (host, port) = server().expect("set CAYENCHAT_INTEROP_IRC=host:port");
    let run = suffix();
    let channel = format!("#page{run}");
    let mut peer = Peer::connect(&host, port, &format!("pp{run}"));
    peer.send(&format!("JOIN {channel}"));
    peer.expect(|line| line.contains(" 366 "));
    // More than one page, fewer than two.
    let total = HISTORY_LIMIT + 20;
    for index in 0..total {
        peer.send(&format!("PRIVMSG {channel} :line {index}"));
    }
    peer.send(&format!("PING :stored{run}"));
    peer.expect(|line| line.contains(&format!("stored{run}")));

    let mut client = Client::connect(&host, port, &format!("cp{run}"), vec![channel.clone()]);
    client.wait("history available", |event| {
        matches!(
            event,
            Event::History(cayenchat_irc_core::HistoryEvent::HistoryAvailable(true))
        )
    });
    let recent = client.history(&channel);
    let oldest = recent
        .iter()
        .min_by_key(|m| m.server_time)
        .expect("recent history")
        .clone();

    // One page before the oldest line, by msgid.
    let (page, status) = client.older_page(
        &channel,
        1,
        MessageReference {
            msgid: oldest.msgid.clone(),
            time: oldest.server_time,
        },
    );
    println!("first older page: {} lines, {status:?}", page.len());
    let texts: Vec<_> = page
        .iter()
        .filter(|m| m.sender != "HistServ")
        .map(|m| m.text.clone())
        .collect();
    let first_recent = recent
        .iter()
        .find(|m| m.sender != "HistServ")
        .map(|m| m.text.clone())
        .unwrap();
    let first_recent: usize = first_recent.trim_start_matches("line ").parse().unwrap();
    let expected: Vec<_> = (0..first_recent).map(|i| format!("line {i}")).collect();
    assert_eq!(
        texts, expected,
        "the page ends right before the recent lines"
    );
    // Lines sent within one millisecond share a server-time (no fakelag), so
    // order is checked by the text comparison above, not strictly by time.
    assert!(page.iter().all(|m| m.server_time <= oldest.server_time));
    assert!(page.len() <= HISTORY_LIMIT);

    // Before the page's own oldest line, by timestamp only: nothing is left.
    let oldest = page.iter().min_by_key(|m| m.server_time).unwrap().clone();
    let (rest, status) = client.older_page(
        &channel,
        2,
        MessageReference {
            msgid: None,
            time: oldest.server_time,
        },
    );
    println!("second older page: {} lines, {status:?}", rest.len());
    assert!(rest.iter().all(|m| m.sender == "HistServ"), "{rest:?}");
    let requests: Vec<_> = client
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire {
                direction: WireDirection::Sent,
                line,
                ..
            }) if line.starts_with("CHATHISTORY BEFORE") => Some(line.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains(" msgid="), "{requests:?}");
    assert!(requests[1].contains(" timestamp="), "{requests:?}");
    // No history line arrived as live traffic.
    assert!(!client.events.iter().any(|event| matches!(
        event,
        Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage { .. })
    )));
}

#[test]
#[ignore = "needs a disposable local IRC server with chathistory (CAYENCHAT_INTEROP_IRC)"]
fn reconnect_recovers_missed_lines_against_a_real_server() {
    let (host, port) = server().expect("set CAYENCHAT_INTEROP_IRC=host:port");
    let run = suffix();
    let channel = format!("#gap{run}");
    let nick = format!("cg{run}");
    let mut peer = Peer::connect(&host, port, &format!("pg{run}"));
    peer.send(&format!("JOIN {channel}"));
    peer.expect(|line| line.contains(" 366 "));

    // The first session sees A live, then its link ends.
    let mut client = Client::connect(&host, port, &nick, vec![channel.clone()]);
    client.history(&channel);
    peer.send(&format!("PRIVMSG {channel} :A before the gap"));
    let Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
        msgid, server_time, ..
    }) = client.wait(
        "A",
        |event| matches!(event, Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage { text, .. }) if text == "A before the gap"),
    )
    else {
        unreachable!()
    };
    client.quit();

    // Lines sent while we were away.
    peer.send(&format!("PRIVMSG {channel} :B in the gap"));
    peer.send(&format!("PRIVMSG {channel} :C in the gap"));
    peer.send(&format!("PING :gap{run}"));
    peer.expect(|line| line.contains(&format!("gap{run}")));

    // By msgid: exactly what was missed.
    let resume = |msgid: Option<String>| {
        vec![HistoryResume {
            channel: channel.clone(),
            after: MessageReference {
                msgid,
                time: server_time,
            },
        }]
    };
    let mut client = Client::resume(
        &host,
        port,
        &nick,
        vec![channel.clone()],
        resume(msgid.clone()),
    );
    let (missed, incomplete) = client.history_reply(&channel);
    let texts: Vec<_> = missed
        .iter()
        .filter(|m| m.sender != "HistServ")
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(texts, ["B in the gap", "C in the gap"]);
    assert!(!incomplete);
    assert!(client.events.iter().any(|event| matches!(
        event,
        Event::History(cayenchat_irc_core::HistoryEvent::HistoryRequested { resumed: true, .. })
    )));
    let sent: Vec<_> = client
        .events
        .iter()
        .filter_map(|event| match event {
            Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Wire {
                direction: WireDirection::Sent,
                line,
                ..
            }) if line.starts_with("CHATHISTORY") && !line.starts_with("CHATHISTORY TARGETS") => {
                Some(line.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        sent,
        [format!(
            "CHATHISTORY LATEST {channel} msgid={} {HISTORY_LIMIT}",
            msgid.unwrap()
        )]
    );
    // A live line afterwards is live.
    peer.send(&format!("PRIVMSG {channel} :D after"));
    client.wait("D", |event| {
        matches!(event, Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage { text, replayed: false, .. }) if text == "D after")
    });
    client.quit();

    // By timestamp only: the skew allowance repeats A (the application
    // drops it as a duplicate); nothing missed is left out.
    let mut client = Client::resume(&host, port, &nick, vec![channel.clone()], resume(None));
    let (missed, _) = client.history_reply(&channel);
    let texts: Vec<_> = missed
        .iter()
        .filter(|m| m.sender != "HistServ")
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(
        texts,
        [
            "A before the gap",
            "B in the gap",
            "C in the gap",
            "D after"
        ]
    );
    client.quit();
}
