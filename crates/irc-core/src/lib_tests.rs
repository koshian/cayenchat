// SPDX-License-Identifier: MPL-2.0
use super::*;
use base64::Engine;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    time::Instant,
};

// These stand in for the functions of the same name, with the channel types
// of a server that announced none.
fn parse_slash_command(line: &str, selected: Option<&str>) -> Result<Outgoing, String> {
    super::parse_slash_command(ChanTypes::default(), line, selected)
}

fn member_outgoing(nickname: &str, action: MemberCommand) -> Result<Outgoing, String> {
    super::member_outgoing(ChanTypes::default(), nickname, action)
}

#[test]
fn topic_lines_become_topic_events() {
    let topic = |line: &str| {
        topic_event(
            &line.parse::<IrcMessage>().unwrap(),
            ChanTypes::default(),
            None,
        )
    };
    let event = |channel: &str, text: &str, changed_by: Option<&str>| {
        Some(Event::Channel(crate::ChannelEvent::Topic {
            channel: channel.into(),
            topic: text.into(),
            changed_by: changed_by.map(str::to_owned),
            server_time: None,
        }))
    };
    assert_eq!(
        topic(":irc.example 332 me #test :Welcome, all"),
        event("#test", "Welcome, all", None)
    );
    assert_eq!(
        topic(":irc.example 331 me #test :No topic is set"),
        event("#test", "", None)
    );
    assert_eq!(
        topic(":alice!u@h TOPIC #test :New topic"),
        event("#test", "New topic", Some("alice"))
    );
    assert_eq!(
        topic(":alice!u@h TOPIC #test :"),
        event("#test", "", Some("alice"))
    );
    assert_eq!(topic(":alice!u@h PRIVMSG #test :hi"), None);
}

#[test]
fn member_commands_validate_targets_and_build_expected_irc_lines() {
    let wire = |action| match member_outgoing("Alice", action).unwrap() {
        Outgoing::Raw(message) => message.to_string().trim_end().to_owned(),
        other => panic!("expected raw command: {other:?}"),
    };
    assert_eq!(wire(MemberCommand::Whois), "WHOIS Alice");
    assert_eq!(
        wire(MemberCommand::Invite {
            channel: "#test".into()
        }),
        "INVITE Alice #test"
    );
    assert_eq!(
        wire(MemberCommand::GiveOp {
            channel: "#test".into()
        }),
        "MODE #test +o Alice"
    );
    assert_eq!(
        wire(MemberCommand::Deop {
            channel: "#test".into()
        }),
        "MODE #test -o Alice"
    );
    for tag in ["PING", "TIME", "VERSION", "USERINFO", "CLIENTINFO"] {
        match member_outgoing("Alice", MemberCommand::Ctcp { tag: tag.into() }).unwrap() {
            Outgoing::Ctcp {
                nick,
                tag: sent,
                args,
            } => {
                assert_eq!(
                    (nick.as_str(), sent.as_str(), args.as_str()),
                    ("Alice", tag, "")
                );
            }
            other => panic!("expected CTCP request: {other:?}"),
        }
    }
    assert!(member_outgoing("bad nick", MemberCommand::Ctcp { tag: "TIME".into() }).is_err());
    assert!(member_outgoing("bad nick", MemberCommand::Whois).is_err());
    assert!(member_outgoing("Alice,Bob", MemberCommand::Whois).is_err());
}

#[test]
fn private_conversations_are_targets_for_me_and_msg_but_not_channel_commands() {
    let target = |line: &str| match parse_slash_command(line, Some("bob")) {
        Ok(Outgoing::Message { target, .. }) => Ok(target),
        Ok(other) => Err(format!("{other:?}")),
        Err(error) => Err(error),
    };
    assert_eq!(target("/me waves").as_deref(), Ok("bob"));
    assert_eq!(target("/msg :hello").as_deref(), Ok("bob"));
    assert_eq!(target("/msg carol hi").as_deref(), Ok("carol"));
    assert!(parse_slash_command("/part", Some("bob")).is_err());
    assert!(parse_slash_command("/topic new", Some("bob")).is_err());
}

#[test]
fn service_credentials_are_not_echoed_into_conversations() {
    assert_eq!(
        echo_text("NickServ", "IDENTIFY hunter2".into()),
        "[redacted]"
    );
    assert_eq!(
        echo_text("nickserv@services.example", "identify a b".into()),
        "[redacted]"
    );
    // Every message to a credential service is hidden, not only known
    // password commands, and one such recipient among several is enough.
    for (target, body) in [
        ("NickServ", "REGAIN nick pw"),
        ("NickServ", "DROP nick pw"),
        ("NickServ", "GROUP nick pw"),
        ("NickServ", "SETPASS acct key pw"),
        ("NickServ", "LOGOUT nick pw"),
        ("NickServ", "INFO bob"),
        ("NickServ,bob", "IDENTIFY pw"),
        ("bob,nickserv", "IDENTIFY pw"),
    ] {
        assert_eq!(echo_text(target, body.into()), "[redacted]", "{target}");
    }
    assert_eq!(
        echo_text("bob", "IDENTIFY hunter2".into()),
        "IDENTIFY hunter2"
    );
    assert_eq!(
        echo_text("bob,alice", "IDENTIFY hunter2".into()),
        "IDENTIFY hunter2"
    );
    assert_eq!(
        echo_text("bob", "IDENTIFY hunter2".into()),
        "IDENTIFY hunter2"
    );
    // Other networks' services.
    for (target, body) in [
        ("Q@CServe.quakenet.org", "AUTH alice hunter2"),
        ("Q", "NEWPASS old new new"),
        ("X@channels.undernet.org", "login alice hunter2"),
        ("AuthServ", "auth alice hunter2"),
        ("AuthServ@Services.GameSurge.net", "PASS old new"),
    ] {
        assert_eq!(echo_text(target, body.into()), "[redacted]", "{target}");
    }
    assert_eq!(echo_text("Q", "WHOIS #chan".into()), "[redacted]");
}

/// The transcript line of `command`, which masks secrets the same whether
/// or not the tags are kept whole.
fn both_paths(command: IrcCommand) -> String {
    let message = IrcMessage::from(command);
    let shortened = redacted_wire_line(&message, false);
    assert_eq!(redacted_wire_line(&message, true), shortened);
    shortened
}

#[test]
fn account_registration_secrets_stay_out_of_the_transcript() {
    for (typed, shown) in [
        (
            "/register alice a@example.org dummypw",
            "REGISTER [redacted]",
        ),
        ("/Verify alice dummycode", "VERIFY [redacted]"),
        ("/quote REGISTER * * dummypw", "REGISTER [redacted]"),
        ("/raw verify alice dummycode", "VERIFY [redacted]"),
    ] {
        let Outgoing::Raw(message) = parse_slash_command(typed, None).unwrap() else {
            panic!("{typed} is not a raw line");
        };
        for full_tags in [false, true] {
            assert_eq!(redacted_wire_line(&message, full_tags), shown, "{typed}");
        }
    }
}

#[test]
fn credentials_to_other_networks_services_stay_out_of_the_transcript() {
    let line = both_paths;
    assert_eq!(
        line(IrcCommand::PRIVMSG(
            "Q@CServe.quakenet.org".into(),
            "AUTH alice hunter2".into()
        )),
        "PRIVMSG Q@CServe.quakenet.org :[redacted]"
    );
    assert_eq!(
        line(IrcCommand::Raw(
            "AUTH".into(),
            vec!["alice".into(), "hunter2".into()]
        )),
        "AUTH [redacted]"
    );
    assert_eq!(
        line(IrcCommand::Raw(
            "AUTHSERV".into(),
            vec!["AUTH".into(), "alice".into(), "hunter2".into()]
        )),
        "AUTHSERV [redacted]"
    );
    // `/quote AUTHSERV :AUTH alice hunter2` is one trailing argument.
    assert_eq!(
        line(IrcCommand::Raw(
            "AUTHSERV".into(),
            vec!["AUTH alice hunter2".into()]
        )),
        "AUTHSERV [redacted]"
    );
}

#[test]
fn account_tags_ride_along_with_channel_and_private_messages() {
    let private = |line: &str| {
        private_message(
            CaseMapping::Rfc1459,
            &line.parse::<IrcMessage>().unwrap(),
            "me",
            false,
            None,
        )
    };
    let account = |event: Option<Event>| match event {
        Some(Event::Message(crate::MessageEvent::PrivateMessage { account, .. })) => account,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        account(private("@account=alice :alice!u@h PRIVMSG me :hi")),
        Some("alice".into())
    );
    // Not logged in: the tag is absent; `*` and empty values are not accounts.
    assert_eq!(account(private(":alice!u@h PRIVMSG me :hi")), None);
    assert_eq!(
        account(private("@account=* :alice!u@h PRIVMSG me :hi")),
        None
    );
    assert_eq!(
        account(private("@account= :alice!u@h PRIVMSG me :hi")),
        None
    );
    // The account can differ between messages of one nickname.
    assert_eq!(
        account(private("@account=alice2 :alice!u@h PRIVMSG me :again")),
        Some("alice2".into())
    );
}

#[test]
fn private_messages_come_only_from_users_to_our_nickname() {
    let translate = |line: &str| {
        private_message(
            CaseMapping::Rfc1459,
            &line.parse::<IrcMessage>().unwrap(),
            "Me",
            false,
            None,
        )
    };
    assert_eq!(
        translate(":alice!u@h PRIVMSG me :hello"),
        Some(Event::Message(crate::MessageEvent::PrivateMessage {
            sender: "alice".into(),
            text: "hello".into(),
            notice: false,
            server_time: None,
            msgid: None,
            account: None,
            replayed: false,
        }))
    );
    assert_eq!(
        translate(":alice!u@h NOTICE Me :psst"),
        Some(Event::Message(crate::MessageEvent::PrivateMessage {
            sender: "alice".into(),
            text: "psst".into(),
            notice: true,
            server_time: None,
            msgid: None,
            account: None,
            replayed: false,
        }))
    );
    assert!(matches!(
        translate(":alice!u@h PRIVMSG Me :\u{1}ACTION waves\u{1}"),
        Some(Event::Message(crate::MessageEvent::PrivateMessage { .. }))
    ));
    assert_eq!(translate(":alice!u@h PRIVMSG Me :\u{1}VERSION\u{1}"), None);
    assert_eq!(translate(":irc.example NOTICE Me :*** Looking up"), None);
    assert_eq!(translate(":alice!u@h PRIVMSG other :hello"), None);
    // RFC 1459 case mapping: `[` and `{` are the same letter.
    let message = ":alice!u@h PRIVMSG m{e} :x".parse::<IrcMessage>().unwrap();
    assert!(private_message(CaseMapping::Rfc1459, &message, "M[E]", false, None).is_some());
    // Our own line to someone, relayed by a bouncer (another client of
    // ours, or its playback).
    let own = |line: &str| {
        private_message(
            CaseMapping::Rfc1459,
            &line.parse::<IrcMessage>().unwrap(),
            "Me",
            true,
            None,
        )
    };
    assert_eq!(
        own("@msgid=x1 :me!u@h PRIVMSG bob :sent elsewhere"),
        Some(Event::Message(crate::MessageEvent::OwnPrivateMessage {
            target: "bob".into(),
            text: "sent elsewhere".into(),
            notice: false,
            server_time: None,
            msgid: Some("x1".into()),
            replayed: true,
        }))
    );
    assert!(matches!(
        own(":me!u@h PRIVMSG NickServ :IDENTIFY hunter2"),
        Some(Event::Message(crate::MessageEvent::OwnPrivateMessage { text, .. })) if text == "[redacted]"
    ));
    assert_eq!(own(":me!u@h PRIVMSG #chan :channel"), None);
    assert_eq!(own(":me!u@h PRIVMSG bob :\u{1}VERSION\u{1}"), None);
    assert_eq!(translate(":alice!u@h PRIVMSG #chan :hello"), None);
}

#[test]
fn whois_collector_bounds_unfinished_replies() {
    let mut collector = WhoisCollector::default();
    for index in 0..MAX_PENDING_WHOIS + 10 {
        let line = format!(":srv 311 me nick{index} u h * :real");
        assert_eq!(
            collector.observe(&line.parse().unwrap(), &Isupport::default()),
            None
        );
    }
    assert_eq!(collector.pending.len(), MAX_PENDING_WHOIS);
    for _ in 0..MAX_WHOIS_ITEMS {
        let line = ":srv 319 me nick0 :#a #b";
        collector.observe(&line.parse().unwrap(), &Isupport::default());
        let line = ":srv 671 me nick0 :is using a secure connection";
        collector.observe(&line.parse().unwrap(), &Isupport::default());
    }
    let info = collector
        .observe(
            &":srv 318 me nick0 :End".parse().unwrap(),
            &Isupport::default(),
        )
        .unwrap();
    assert_eq!(info.channels.len(), MAX_WHOIS_ITEMS);
    assert_eq!(info.extra.len(), MAX_WHOIS_ITEMS);
}

#[test]
fn whois_extra_bytes_are_bounded_per_connection_and_replies_still_complete() {
    let mut collector = WhoisCollector::default();
    let mut feed =
        |line: &str| collector.observe(&line.parse::<IrcMessage>().unwrap(), &Isupport::default());
    // 64 lines of 4 KiB fill the budget, shared by both nicknames.
    let text = "a".repeat(4096);
    for _ in 0..40 {
        for nick in ["alice", "bob"] {
            assert_eq!(feed(&format!(":srv 320 me {nick} :{text}")), None);
        }
    }
    for nick in ["alice", "bob"] {
        let info = feed(&format!(":srv 318 me {nick} :End of WHOIS list.")).unwrap();
        assert_eq!(info.extra.len(), MAX_WHOIS_EXTRA_BYTES / text.len() / 2);
    }
    assert_eq!(collector.extra_bytes, 0);
}

#[test]
fn whois_channel_bytes_are_bounded_and_completion_is_still_emitted() {
    let mut collector = WhoisCollector::default();
    collector.observe(
        &":srv 311 me Alice u h * :Alice".parse().unwrap(),
        &Isupport::default(),
    );
    let channel = format!("#{}", "a".repeat(1023));
    let line = format!(":srv 319 me Alice :{channel}");
    for _ in 0..MAX_WHOIS_CHANNEL_BYTES / channel.len() + 1 {
        collector.observe(&line.parse().unwrap(), &Isupport::default());
    }
    assert!(collector.channel_bytes <= MAX_WHOIS_CHANNEL_BYTES);
    assert_eq!(
        collector.channel_bytes,
        MAX_WHOIS_CHANNEL_BYTES / channel.len() * channel.len()
    );

    let info = collector
        .observe(
            &":srv 318 me Alice :End of WHOIS list.".parse().unwrap(),
            &Isupport::default(),
        )
        .unwrap();
    assert_eq!(
        info.channels
            .iter()
            .map(|channel| channel.entry().len())
            .sum::<usize>(),
        MAX_WHOIS_CHANNEL_BYTES
    );
    assert_eq!(collector.channel_bytes, 0);
}

#[test]
fn whois_skips_oversized_channel_and_keeps_later_fitting_channel() {
    let mut collector = WhoisCollector::default();
    collector.observe(
        &":srv 311 me Alice u h * :Alice".parse().unwrap(),
        &Isupport::default(),
    );
    collector.channel_bytes = MAX_WHOIS_CHANNEL_BYTES - 10;

    collector.observe(
        &":srv 319 me Alice :#toolong123 #ok".parse().unwrap(),
        &Isupport::default(),
    );
    let info = collector
        .observe(
            &":srv 318 me Alice :End of WHOIS list.".parse().unwrap(),
            &Isupport::default(),
        )
        .unwrap();

    assert_eq!(
        info.channels
            .iter()
            .map(|channel| channel.entry())
            .collect::<Vec<_>>(),
        ["#ok"]
    );
    assert_eq!(collector.channel_bytes, MAX_WHOIS_CHANNEL_BYTES - 10);
}

#[test]
fn whois_realname_hides_both_avatar_marks() {
    for (wire, shown, marked) in [
        ("\\x034\\x03Alice", "Alice", true),
        ("\u{3}4\u{f}Alice", "Alice", true),
        ("\u{3}4\u{f}\\x034\\x03Alice", "Alice", true),
        ("\\x031\\x03Alice", "Alice", false),
        ("Alice", "Alice", false),
    ] {
        let mut collector = WhoisCollector::default();
        let mut feed = |line: &str| {
            collector.observe(&line.parse::<IrcMessage>().unwrap(), &Isupport::default())
        };
        feed(&format!(":srv 311 me Alice u h * :{wire}"));
        let info = feed(":srv 318 me Alice :End of WHOIS list.").unwrap();
        assert_eq!(info.realname.as_deref(), Some(shown), "{wire:?}");
        assert_eq!(info.avatar_mark, marked, "{wire:?}");
    }
}

#[test]
fn whois_collector_merges_replies_until_end_of_whois() {
    let mut collector = WhoisCollector::default();
    let mut isupport = Isupport::default();
    isupport.apply(&":srv 005 me CHANTYPES=#+ :ok".parse().unwrap());
    let mut feed = |line: &str| collector.observe(&line.parse::<IrcMessage>().unwrap(), &isupport);
    assert_eq!(feed(":srv 301 me Alice :before whois"), None);
    assert_eq!(
        feed(":srv 311 me Alice ~alice example.org * :Alice Liddell"),
        None
    );
    assert_eq!(feed(":srv 319 me Alice :@#one +#two"), None);
    assert_eq!(feed(":srv 319 me Alice :+review"), None);
    assert_eq!(
        feed(":srv 312 me Alice irc.example.org :Example server"),
        None
    );
    assert_eq!(feed(":srv 301 me Alice :gone fishing"), None);
    assert_eq!(feed(":srv 330 me Alice alice :is logged in as"), None);
    assert_eq!(
        feed(":srv 671 me Alice :is using a secure connection"),
        None
    );
    assert_eq!(
        feed(":srv 317 me Alice 665 1788066240 :seconds idle, signon time"),
        None
    );
    let info = feed(":srv 318 me Alice :End of WHOIS list.").unwrap();
    assert!(info.found());
    assert_eq!(info.nickname, "Alice");
    assert_eq!(info.username.as_deref(), Some("~alice"));
    assert_eq!(info.host.as_deref(), Some("example.org"));
    assert_eq!(info.realname.as_deref(), Some("Alice Liddell"));
    let channels: Vec<_> = info
        .channels
        .iter()
        .map(|channel| (channel.entry(), channel.name()))
        .collect();
    assert_eq!(
        channels,
        [("@#one", "#one"), ("+#two", "#two"), ("+review", "+review")]
    );
    // The name is a slice of the entry, not a second copy of it.
    for channel in &info.channels {
        assert_eq!(
            channel.name().as_bytes().as_ptr_range().end,
            channel.entry().as_bytes().as_ptr_range().end
        );
    }
    assert_eq!(info.server.as_deref(), Some("irc.example.org"));
    assert_eq!(info.server_info.as_deref(), Some("Example server"));
    assert_eq!(info.away.as_deref(), Some("gone fishing"));
    assert_eq!(info.account.as_deref(), Some("alice"));
    assert_eq!(info.idle_seconds, Some(665));
    assert_eq!(info.signon, Some(1788066240));
    assert_eq!(info.extra, ["is using a secure connection"]);
    assert_eq!(feed(":srv 301 me Alice :after whois"), None);

    assert_eq!(feed(":srv 401 me Nobody :No such nick/channel"), None);
    let missing = feed(":srv 318 me Nobody :End of WHOIS list.").unwrap();
    assert_eq!(missing.nickname, "Nobody");
    assert!(!missing.found());
}

#[test]
fn tls_provider_is_explicit_when_both_backends_are_enabled() {
    ensure_tls_crypto_provider().unwrap();
    assert!(rustls::crypto::CryptoProvider::get_default().is_some());
    let _ = rustls::ClientConfig::builder();
}

#[test]
fn closed_worker_keeps_buffered_diagnostics_readable() {
    let (commands, _) = mpsc::channel(1);
    let (event_tx, events) = mpsc::channel(1);
    event_tx
        .try_send(Event::Diagnostic(crate::DiagnosticEvent::Diagnostic {
            at: SystemTime::now(),
            elapsed: Duration::ZERO,
            message: "TLS failed".into(),
        }))
        .unwrap();
    drop(event_tx);
    let mut connection = Connection {
        commands,
        cancel: Arc::new(Notify::new()),
        quit: Arc::default(),
        events: Some(Events(events)),
        encoding: "UTF-8".into(),
        realname_mark: peer_avatar::RealnameMark::None,
        charsets: Arc::new(ChannelCharsets::new(&[]).unwrap()),
        char_refs: CharRefMode::Auto,
        part_message: None,
        modes_per_line: Arc::new(AtomicUsize::new(0)),
        chantypes: Arc::default(),
        relay_prefix: Arc::new(AtomicUsize::new(0)),
        closed: None,
        transcript: Arc::default(),
        detailed_version: Arc::default(),
    };
    assert!(!connection.is_closed());
    assert!(matches!(
        connection.try_recv(),
        Some(Event::Diagnostic(crate::DiagnosticEvent::Diagnostic { .. }))
    ));
    assert!(connection.is_closed());
}

/// A connection whose queue the test reads, with the server's `encoding`,
/// `char_refs` set and the given channel overrides.
fn queueing_connection(
    encoding: &str,
    char_refs: bool,
    overrides: &[ChannelEncoding],
) -> (Connection, mpsc::Receiver<Outgoing>) {
    let (commands, queued) = mpsc::channel(8);
    let (_event_tx, events) = mpsc::channel(1);
    let connection = Connection {
        commands,
        cancel: Arc::new(Notify::new()),
        quit: Arc::default(),
        events: Some(Events(events)),
        encoding: encoding.into(),
        realname_mark: peer_avatar::RealnameMark::None,
        charsets: Arc::new(ChannelCharsets::new(overrides).unwrap()),
        char_refs: if char_refs {
            CharRefMode::Auto
        } else {
            CharRefMode::Off
        },
        part_message: None,
        modes_per_line: Arc::new(AtomicUsize::new(0)),
        chantypes: Arc::default(),
        relay_prefix: Arc::new(AtomicUsize::new(0)),
        closed: None,
        transcript: Arc::default(),
        detailed_version: Arc::default(),
    };
    (connection, queued)
}

fn queued_texts(queued: &mut mpsc::Receiver<Outgoing>) -> Vec<(String, String)> {
    let mut sent = Vec::new();
    while let Ok(Outgoing::Message {
        text, display_text, ..
    }) = queued.try_recv()
    {
        sent.push((text, display_text));
    }
    sent
}

#[test]
fn iso2022jp_text_without_a_character_gets_references_when_enabled() {
    let (connection, mut queued) = queueing_connection("ISO-2022-JP", true, &[]);
    connection
        .send_message("#t", "こんにちは😀", false)
        .unwrap();
    connection.send_private_message("bob", "🍒", true).unwrap();
    connection.send_command("/msg #t 🍒おいしい", None).unwrap();
    connection.send_command("/me 笑う😀", Some("#t")).unwrap();
    assert_eq!(
        queued_texts(&mut queued),
        [
            ("こんにちは&#128512;".into(), "こんにちは&#128512;".into()),
            ("&#127826;".into(), "&#127826;".into()),
            ("&#127826;おいしい".into(), "&#127826;おいしい".into()),
            (
                "\u{1}ACTION 笑う&#128512;\u{1}".into(),
                "* 笑う&#128512;".into()
            ),
        ]
    );
    // Nothing but the text: a target with such a character is still refused.
    assert!(connection.send_message("#t😀", "x", false).is_err());
    assert!(connection.send_command("/msg a😀 hi", None).is_err());
    assert!(connection.send_command("/topic #t 😀", None).is_err());
}

#[test]
fn iso2022jp_credentials_for_services_are_never_converted() {
    let (connection, mut queued) = queueing_connection("ISO-2022-JP", true, &[]);
    assert!(
        connection
            .send_command("/msg NickServ IDENTIFY dummy😀", None)
            .is_err()
    );
    assert!(
        connection
            .send_private_message("NickServ", "REGISTER dummy😀 a@b.c", false)
            .is_err()
    );
    // A service among several recipients counts, wherever it is listed.
    for command in [
        "/msg NickServ,bob IDENTIFY dummy😀",
        "/msg bob,NickServ IDENTIFY dummy😀",
        "/notice bob,NickServ REGISTER dummy😀 a@b.c",
    ] {
        assert!(connection.send_command(command, None).is_err(), "{command}");
    }
    assert!(queued.try_recv().is_err());
    // Everything to a service is strict, whatever the command.
    assert!(
        connection
            .send_private_message("NickServ", "HELP 😀", false)
            .is_err()
    );
    assert!(queued.try_recv().is_err());
    // Other recipients are still converted.
    connection
        .send_private_message("bob", "HELP 😀", false)
        .unwrap();
    assert_eq!(
        queued_texts(&mut queued),
        [("HELP &#128512;".into(), "HELP &#128512;".into())]
    );
}

#[test]
fn iso2022jp_text_is_refused_when_the_option_is_off_or_the_text_is_not_iso2022jp() {
    let (connection, mut queued) = queueing_connection("ISO-2022-JP", false, &[]);
    assert!(connection.send_message("#t", "😀", false).is_err());
    assert!(connection.send_command("/me 😀", Some("#t")).is_err());
    assert!(queued.try_recv().is_err());

    // UTF-8 is not touched, with the option on.
    let (connection, mut queued) = queueing_connection("UTF-8", true, &[]);
    connection.send_message("#t", "😀", false).unwrap();
    assert_eq!(queued_texts(&mut queued), [("😀".into(), "😀".into())]);

    // The channel's own encoding decides, whichever the server's is.
    let channel = |encode: &str| {
        [ChannelEncoding {
            channel: "#jp".into(),
            decode: None,
            encode: Some(encode.into()),
            char_refs: None,
        }]
    };
    let (connection, mut queued) = queueing_connection("UTF-8", true, &channel("ISO-2022-JP"));
    connection.send_message("#jp", "😀", false).unwrap();
    connection.send_message("#other", "😀", false).unwrap();
    assert_eq!(
        queued_texts(&mut queued),
        [
            ("&#128512;".into(), "&#128512;".into()),
            ("😀".into(), "😀".into())
        ]
    );
    let (connection, mut queued) = queueing_connection("ISO-2022-JP", true, &channel("UTF-8"));
    connection.send_message("#jp", "😀", false).unwrap();
    assert_eq!(queued_texts(&mut queued), [("😀".into(), "😀".into())]);
}

#[test]
fn iso2022jp_keeps_half_width_kana_and_the_former_7bit_jis_label_is_the_same() {
    let channel = [ChannelEncoding {
        channel: "#jp".into(),
        decode: None,
        encode: Some("7bit-jis".into()),
        char_refs: None,
    }];
    // On the channel only; the connection's own encoding is not changed.
    let (connection, mut queued) = queueing_connection("UTF-8", true, &channel);
    connection.send_message("#jp", "😀ｱ", false).unwrap();
    connection.send_message("#other", "😀ｱ", false).unwrap();
    assert_eq!(
        queued_texts(&mut queued),
        [
            ("&#128512;ｱ".into(), "&#128512;ｱ".into()),
            ("😀ｱ".into(), "😀ｱ".into())
        ]
    );
    // As the connection's encoding too.
    let (connection, mut queued) = queueing_connection("7bit-jis", true, &[]);
    connection.send_message("#t", "😀ｱ", false).unwrap();
    assert_eq!(
        queued_texts(&mut queued),
        [("&#128512;ｱ".into(), "&#128512;ｱ".into())]
    );
    // The bytes checked are the bytes written: half-width kana stay one
    // byte each, full-width ones take two.
    let kept = encode_strict("PRIVMSG #t :ｱ\r\n", "7bit-jis").unwrap();
    let same = encode_strict("PRIVMSG #t :ｱ\r\n", "ISO-2022-JP").unwrap();
    assert_eq!(&*kept, b"PRIVMSG #t :\x1b(I\x31\x1b(B\r\n");
    assert_eq!(kept, same);
}

#[test]
fn iso2022jp_compatible_mode_converts_whatever_the_wire_encoding_is() {
    let (mut connection, mut queued) = queueing_connection("UTF-8", true, &[]);
    // Auto leaves a UTF-8 line as it is.
    connection
        .send_message("#t", "こんにちは😀", false)
        .unwrap();
    connection.char_refs = CharRefMode::Iso2022Jp;
    connection
        .send_message("#t", "こんにちは😀", false)
        .unwrap();
    connection.send_private_message("bob", "🍒", true).unwrap();
    connection.send_command("/me 笑う😀", Some("#t")).unwrap();
    // Already a reference is not converted twice; kana stay as they are.
    connection.send_message("#t", "&#128512;あ", false).unwrap();
    // A service password is never altered.
    connection
        .send_private_message("NickServ", "IDENTIFY pä😀ss", false)
        .unwrap();
    assert_eq!(
        queued_texts(&mut queued),
        [
            ("こんにちは😀".into(), "こんにちは😀".into()),
            ("こんにちは&#128512;".into(), "こんにちは&#128512;".into()),
            ("&#127826;".into(), "&#127826;".into()),
            (
                "\u{1}ACTION 笑う&#128512;\u{1}".into(),
                "* 笑う&#128512;".into()
            ),
            ("&#128512;あ".into(), "&#128512;あ".into()),
            ("IDENTIFY pä😀ss".into(), "IDENTIFY pä😀ss".into()),
        ]
    );
    connection.char_refs = CharRefMode::Off;
    connection.send_message("#t", "😀", false).unwrap();
    assert_eq!(queued_texts(&mut queued), [("😀".into(), "😀".into())]);
}

#[test]
fn a_channels_own_char_ref_mode_overrides_the_servers() {
    let channel = |mode| {
        [ChannelEncoding {
            channel: "#jp".into(),
            char_refs: Some(mode),
            ..ChannelEncoding::default()
        }]
    };
    // Server Off, channel compatible: converted on UTF-8; others untouched.
    let (connection, mut queued) =
        queueing_connection("UTF-8", false, &channel(CharRefMode::Iso2022Jp));
    connection.send_message("#jp", "😀", false).unwrap();
    connection.send_message("#other", "😀", false).unwrap();
    assert_eq!(
        queued_texts(&mut queued),
        [
            ("&#128512;".into(), "&#128512;".into()),
            ("😀".into(), "😀".into())
        ]
    );
    // Server ISO-2022-JP with Auto, channel Off: the channel is refused.
    let (connection, _queued) =
        queueing_connection("ISO-2022-JP", true, &channel(CharRefMode::Off));
    assert!(connection.send_message("#jp", "😀", false).is_err());
    // Changed while connected: the next message follows, a queued one keeps
    // what it was converted with.
    let (connection, mut queued) = queueing_connection("UTF-8", true, &[]);
    connection.send_message("#jp", "😀", false).unwrap();
    connection
        .set_channel_encoding("#jp", None, None, Some(CharRefMode::Iso2022Jp))
        .unwrap();
    connection.send_message("#jp", "😀", false).unwrap();
    connection
        .set_channel_encoding("#jp", None, None, None)
        .unwrap();
    connection.send_message("#jp", "😀", false).unwrap();
    assert_eq!(
        queued_texts(&mut queued),
        [
            ("😀".into(), "😀".into()),
            ("&#128512;".into(), "&#128512;".into()),
            ("😀".into(), "😀".into())
        ]
    );
}

#[test]
fn iso2022jp_references_count_toward_the_wire_limit() {
    let (connection, mut queued) = queueing_connection("ISO-2022-JP", true, &[]);
    // "PRIVMSG #t :" is 12 bytes and the CRLF 2; each reference is 9.
    let fits = "😀".repeat((512 - 14) / 9);
    connection.send_message("#t", &fits, false).unwrap();
    assert_eq!(queued_texts(&mut queued).len(), 1);
    let too_long = "😀".repeat((512 - 14) / 9 + 1);
    let error = connection.send_message("#t", &too_long, false).unwrap_err();
    assert!(error.contains("512"), "{error}");
    assert!(queued.try_recv().is_err());
}

#[test]
fn member_modes_are_split_to_the_announced_limit_and_validated_first() {
    let (commands, mut queued) = mpsc::channel(8);
    let (_event_tx, events) = mpsc::channel(1);
    let connection = Connection {
        commands,
        cancel: Arc::new(Notify::new()),
        quit: Arc::default(),
        events: Some(Events(events)),
        encoding: "UTF-8".into(),
        realname_mark: peer_avatar::RealnameMark::None,
        charsets: Arc::new(ChannelCharsets::new(&[]).unwrap()),
        char_refs: CharRefMode::Auto,
        part_message: None,
        modes_per_line: Arc::new(AtomicUsize::new(2)),
        chantypes: Arc::default(),
        relay_prefix: Arc::new(AtomicUsize::new(0)),
        closed: None,
        transcript: Arc::default(),
        detailed_version: Arc::default(),
    };
    let names = |list: &[&str]| list.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>();
    connection
        .send_member_modes("#t", MemberMode::Voice, &names(&["a", "b", "c"]))
        .unwrap();
    let mut sent = Vec::new();
    while let Ok(Outgoing::Raw(message)) = queued.try_recv() {
        sent.push(message.to_string().trim_end().to_owned());
    }
    assert_eq!(sent, ["MODE #t +vv a b", "MODE #t +v c"]);
    for (channel, list) in [
        ("#t", names(&["a", "bad nick"])),
        ("#t", names(&[])),
        ("nochannel", names(&["a"])),
    ] {
        assert!(
            connection
                .send_member_modes(channel, MemberMode::Op, &list)
                .is_err()
        );
    }
    assert!(queued.try_recv().is_err(), "nothing queued on error");
}

#[test]
fn member_modes_are_not_sent_in_part_when_the_queue_is_nearly_full() {
    // Room for two commands; three are needed (one mode per line).
    let (commands, mut queued) = mpsc::channel(2);
    let (_event_tx, events) = mpsc::channel(1);
    let connection = Connection {
        commands,
        cancel: Arc::new(Notify::new()),
        quit: Arc::default(),
        events: Some(Events(events)),
        encoding: "UTF-8".into(),
        realname_mark: peer_avatar::RealnameMark::None,
        charsets: Arc::new(ChannelCharsets::new(&[]).unwrap()),
        char_refs: CharRefMode::Auto,
        part_message: None,
        modes_per_line: Arc::new(AtomicUsize::new(1)),
        chantypes: Arc::default(),
        relay_prefix: Arc::new(AtomicUsize::new(0)),
        closed: None,
        transcript: Arc::default(),
        detailed_version: Arc::default(),
    };
    let names = ["a", "b", "c"].map(str::to_owned).to_vec();
    assert!(
        connection
            .send_member_modes("#t", MemberMode::Op, &names)
            .is_err()
    );
    assert!(queued.try_recv().is_err(), "not even the first line went");
    // With enough room the same request goes through whole.
    connection
        .send_member_modes("#t", MemberMode::Op, &names[..2])
        .unwrap();
    assert!(queued.try_recv().is_ok() && queued.try_recv().is_ok());
}

#[test]
fn selected_message_commands_keep_their_conversation_id() {
    let (connection, mut queued) = queueing_connection("UTF-8", true, &[]);
    let conversation = ConversationId(19);
    connection
        .send_command_for("/me waves", Some("#room"), Some(conversation))
        .unwrap();
    assert!(matches!(
        queued.try_recv(),
        Ok(Outgoing::Message {
            conversation: Some(id),
            target,
            text,
            ..
        }) if id == conversation && target == "#room" && text.contains("ACTION waves")
    ));
}

#[test]
fn send_lines_queues_every_line_in_order_or_none() {
    let (connection, mut queued) = queueing_connection("UTF-8", true, &[]);
    let lines = |list: &[&str]| list.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
    connection
        .send_lines("#t", &lines(&["one", "two", "three"]), true, false)
        .unwrap();
    let mut sent = Vec::new();
    let Ok(Outgoing::Lines(queued_lines)) = queued.try_recv() else {
        panic!("the lines go as one command");
    };
    for line in queued_lines {
        let Outgoing::Message {
            target,
            text,
            notice,
            ..
        } = line
        else {
            panic!("only messages");
        };
        sent.push((target, text, notice));
    }
    let expected = ["one", "two", "three"].map(|t| ("#t".to_owned(), t.to_owned(), true));
    assert_eq!(sent, expected);

    // A bad line behind good ones stops the whole send.
    let too_long = "x".repeat(600);
    let error = connection
        .send_lines("#t", &lines(&["ok", &too_long]), false, false)
        .unwrap_err();
    assert!(error.contains("512"), "{error}");
    assert!(queued.try_recv().is_err(), "nothing queued on a bad line");

    // More lines than the limit are refused whole, whatever the room.
    let many = vec!["x".to_owned(); MAX_SEND_LINES + 1];
    let error = connection
        .send_lines("#t", &many, false, false)
        .unwrap_err();
    assert!(error.contains("100"), "{error}");
    assert!(queued.try_recv().is_err(), "nothing queued over the limit");
    connection
        .send_lines("#t", &many[..MAX_SEND_LINES], false, false)
        .unwrap();
    assert!(matches!(queued.try_recv(), Ok(Outgoing::Lines(l)) if l.len() == MAX_SEND_LINES));

    // No room in the queue queues nothing.
    for _ in 0..8 {
        connection.send_message("#t", "busy", false).unwrap();
    }
    assert!(
        connection
            .send_lines("#t", &lines(&["a", "b", "c"]), false, false)
            .is_err()
    );
    assert_eq!(queued_texts(&mut queued).len(), 8, "no part of it went");
}

/// Reads `count` PRIVMSG lines from `reader`, with the time each arrived.
fn timed_privmsgs(
    reader: &mut BufReader<std::net::TcpStream>,
    count: usize,
) -> Vec<(String, Instant)> {
    (0..count)
        .map(|_| {
            let line = read_line_starting(reader, b"PRIVMSG ");
            let text = String::from_utf8(line).unwrap();
            let text = text.trim_end().rsplit(' ').next().unwrap().to_owned();
            (text, Instant::now())
        })
        .collect()
}

/// A pasted block goes out as a burst and then one line per interval; a line
/// typed meanwhile waits behind it, in order.
#[test]
fn pasted_lines_are_spaced_out_and_keep_their_order() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        timed_privmsgs(&mut reader, 11)
    });
    let mut connection = alive_check_connection(port);
    wait_for_event(&mut connection, "registration", |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
        .then_some(())
    });
    let lines: Vec<String> = (0..10).map(|n| format!("l{n}")).collect();
    let start = Instant::now();
    let conversation = ConversationId(42);
    connection
        .send_lines_for("#c", &lines, false, false, Some(conversation))
        .unwrap();
    connection.send_message("#c", "typed", false).unwrap();
    let received = server.join().unwrap();
    let texts: Vec<_> = received.iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "l0", "l1", "l2", "l3", "l4", "l5", "l6", "l7", "l8", "l9", "typed"
        ]
    );
    for _ in 0..lines.len() {
        let accepted = wait_for_event(&mut connection, "pasted line acceptance", |event| {
            matches!(
                event,
                Event::Message(crate::MessageEvent::OutgoingAccepted { .. })
            )
            .then_some(event.clone())
        });
        assert!(matches!(
            accepted,
            Event::Message(crate::MessageEvent::OutgoingAccepted {
                conversation: Some(id), ..
            }) if id == conversation
        ));
    }
    let at = |n: usize| received[n].1;
    assert!(at(PACED_BURST - 1) - at(0) < PACED_INTERVAL / 2, "burst");
    for n in PACED_BURST..received.len() {
        // Measured from before sending: the gap between two arrivals shrinks
        // when the server reads the earlier line late.
        let intervals = (n - PACED_BURST + 1) as u32;
        assert!(
            at(n) - start >= PACED_INTERVAL * intervals,
            "line {n} came {:?} after sending began",
            at(n) - start
        );
    }
}

/// Lines still waiting when the link ends are not sent. The queue belongs to
/// the connection's worker, so a reconnection (a new worker) starts empty.
#[test]
fn waiting_pasted_lines_are_dropped_when_the_link_ends() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (burst_seen, wait_burst) = std_mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        let first = timed_privmsgs(&mut reader, PACED_BURST);
        burst_seen.send(()).unwrap();
        let mut rest = Vec::new();
        while reader.read_until(b'\n', &mut rest).unwrap() > 0 {}
        let rest = String::from_utf8_lossy(&rest).into_owned();
        assert!(!rest.contains("PRIVMSG"), "{rest:?}");
        first.len()
    });
    let mut connection = alive_check_connection(port);
    wait_for_event(&mut connection, "registration", |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
        .then_some(())
    });
    let lines: Vec<String> = (0..10).map(|n| format!("l{n}")).collect();
    connection.send_lines("#c", &lines, false, false).unwrap();
    wait_burst.recv_timeout(Duration::from_secs(5)).unwrap();
    connection.disconnect().unwrap();
    assert_eq!(server.join().unwrap(), PACED_BURST);
}

/// Lines waiting for a user who changes nickname or quits are not sent: the
/// name may be taken by someone else, and the lines were for its holder.
#[test]
fn waiting_pasted_lines_for_a_user_who_renamed_are_not_sent_to_the_new_holder() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (burst_seen, wait_burst) = std_mpsc::channel::<()>();
    let (renamed_seen, wait_renamed) = std_mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        let first = timed_privmsgs(&mut reader, PACED_BURST);
        reader
            .get_mut()
            .write_all(b":bob!u@h NICK carol\r\n")
            .unwrap();
        burst_seen.send(()).unwrap();
        wait_renamed.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut rest = Vec::new();
        while reader.read_until(b'\n', &mut rest).unwrap() > 0 {}
        let rest = String::from_utf8_lossy(&rest).into_owned();
        assert!(!rest.contains("PRIVMSG"), "{rest:?}");
        first.len()
    });
    let mut connection = alive_check_connection(port);
    wait_for_event(&mut connection, "registration", |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
        .then_some(())
    });
    let lines: Vec<String> = (0..10).map(|n| format!("l{n}")).collect();
    connection.send_lines("bob", &lines, false, true).unwrap();
    wait_burst.recv_timeout(Duration::from_secs(5)).unwrap();
    wait_for_event(&mut connection, "the rename", |event| {
        matches!(
            event,
            Event::Roster(crate::RosterEvent::UserNickChanged { .. })
        )
        .then_some(())
    });
    wait_for_event(&mut connection, "the notice of dropped lines", |event| {
        matches!(
            event,
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line))
                if line.contains("not sent")
        )
        .then_some(())
    });
    renamed_seen.send(()).unwrap();
    connection.disconnect().unwrap();
    assert_eq!(server.join().unwrap(), PACED_BURST);
}

/// A rename the server already sent is handled before the next waiting line
/// goes out, even when the events were not read for longer than the pacing
/// interval and the paste's timer is due while the rename still waits.
#[test]
fn a_backlogged_rename_is_handled_before_the_next_waiting_line_is_sent() {
    backlogged_end_of_identity("NICK carol", 513);
}

#[test]
fn a_backlogged_quit_is_handled_before_the_next_waiting_line_is_sent() {
    backlogged_end_of_identity("QUIT :bye", 513);
}

/// A backlog that spans refills of the read buffer, where a read can yield to
/// the scheduler although data is available.
#[test]
fn a_rename_behind_a_long_backlog_is_handled_before_the_next_waiting_line_is_sent() {
    backlogged_end_of_identity("NICK carol", 900);
    backlogged_end_of_identity("QUIT :bye", 900);
}

/// Also when a command (here a message to `#control`) arrives meanwhile.
/// Every flood line is 32 bytes with its CRLF.
fn backlogged_end_of_identity(ending: &'static str, flood_lines: usize) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (burst_seen, wait_burst) = std_mpsc::channel::<()>();
    let (flood_sent, wait_flood) = std_mpsc::channel::<()>();
    let (control_seen, wait_control) = std_mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        let first = timed_privmsgs(&mut reader, PACED_BURST);
        burst_seen.send(()).unwrap();
        let mut flood = String::new();
        for n in 0..flood_lines {
            flood.push_str(&format!(":x!u@h PRIVMSG #c :{n:011}\r\n"));
        }
        flood.push_str(&format!(":bob!u@h {ending}\r\n:dave!u2@h2 NICK bob\r\n"));
        reader.get_mut().write_all(flood.as_bytes()).unwrap();
        flood_sent.send(()).unwrap();
        let mut rest = Vec::new();
        let mut control_reported = false;
        while reader.read_until(b'\n', &mut rest).unwrap() > 0 {
            if !control_reported && String::from_utf8_lossy(&rest).contains("PRIVMSG #control end")
            {
                control_reported = true;
                control_seen.send(()).unwrap();
            }
        }
        let rest = String::from_utf8_lossy(&rest).into_owned();
        assert!(!rest.contains("PRIVMSG bob"), "{rest:?}");
        assert!(rest.contains("PRIVMSG #control end"), "{rest:?}");
        first.len()
    });
    let mut connection = alive_check_connection(port);
    wait_for_event(&mut connection, "registration", |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
        .then_some(())
    });
    let lines: Vec<String> = (0..=PACED_BURST).map(|n| format!("l{n}")).collect();
    connection.send_lines("bob", &lines, false, true).unwrap();
    wait_burst.recv_timeout(Duration::from_secs(5)).unwrap();
    // Read no events while the flood and the renames pile up.
    wait_flood.recv_timeout(Duration::from_secs(5)).unwrap();
    thread::sleep(PACED_INTERVAL + Duration::from_millis(300));
    connection.send_message("#control", "end", false).unwrap();
    wait_for_event(&mut connection, "the notice of dropped lines", |event| {
        matches!(
            event,
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line))
                if line.contains("not sent")
        )
        .then_some(())
    });
    // Disconnect only once the waiting message has reached the server.
    wait_control.recv_timeout(Duration::from_secs(5)).unwrap();
    connection.disconnect().unwrap();
    assert_eq!(server.join().unwrap(), PACED_BURST);
}

#[test]
fn taken_events_can_be_awaited_until_the_worker_ends() {
    let (commands, _) = mpsc::channel(1);
    let (event_tx, events) = mpsc::channel(1);
    let mut connection = Connection {
        commands,
        cancel: Arc::new(Notify::new()),
        quit: Arc::default(),
        events: Some(Events(events)),
        encoding: "UTF-8".into(),
        realname_mark: peer_avatar::RealnameMark::None,
        charsets: Arc::new(ChannelCharsets::new(&[]).unwrap()),
        char_refs: CharRefMode::Auto,
        part_message: None,
        modes_per_line: Arc::new(AtomicUsize::new(0)),
        chantypes: Arc::default(),
        relay_prefix: Arc::new(AtomicUsize::new(0)),
        closed: None,
        transcript: Arc::default(),
        detailed_version: Arc::default(),
    };
    let mut events = connection.take_events().unwrap();
    assert!(connection.take_events().is_none());
    assert!(connection.try_recv().is_none());
    event_tx
        .try_send(Event::Connection(
            crate::ConnectionEvent::TransportConnected,
        ))
        .unwrap();
    drop(event_tx);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    runtime.block_on(async {
        assert!(matches!(
            events.recv().await,
            Some(Event::Connection(
                crate::ConnectionEvent::TransportConnected
            ))
        ));
        assert!(events.recv().await.is_none());
    });
    assert!(events.is_closed());
}

#[test]
fn diagnostic_wire_preserves_messages_and_redacts_credentials() {
    let line = both_paths;
    assert_eq!(
        line(IrcCommand::PASS("server-secret".into())),
        "PASS [redacted]"
    );
    assert_eq!(
        line(IrcCommand::AUTHENTICATE("base64-secret".into())),
        "AUTHENTICATE [redacted]"
    );
    assert_eq!(
        line(IrcCommand::AUTHENTICATE("PLAIN".into())),
        "AUTHENTICATE PLAIN"
    );
    for mechanism in [
        "SCRAM-SHA-1",
        "SCRAM-SHA-256",
        "SCRAM-SHA-512",
        "ECDSA-NIST256P-CHALLENGE",
        "+",
        "*",
    ] {
        assert_eq!(
            line(IrcCommand::AUTHENTICATE(mechanism.into())),
            format!("AUTHENTICATE {mechanism}")
        );
    }
    // A proof or signature is data, whatever the line before it was.
    assert_eq!(
        line(IrcCommand::AUTHENTICATE("cD1wcm9vZg==".into())),
        "AUTHENTICATE [redacted]"
    );
    assert_eq!(
        line(IrcCommand::OPER("alice".into(), "oper-secret".into())),
        "OPER [redacted]"
    );
    // Typed with a separator that is not a space, the password is part of
    // another argument, with any number of arguments.
    for typed in [
        "OPER alice oper-secret",
        "OPER alice\u{3000}oper-secret",
        "OPER alice\toper-secret",
        "OPER alice\u{a0}oper-secret",
        "OPER alice\u{3000}oper-secret extra",
        "oper alice oper-secret extra",
        "OPER :alice oper-secret",
    ] {
        let Ok(Outgoing::Raw(message)) = checked_raw(typed) else {
            panic!("not sent: {typed:?}");
        };
        for full_tags in [false, true] {
            assert_eq!(
                redacted_wire_line(&message, full_tags),
                "OPER [redacted]",
                "{typed:?}"
            );
        }
    }
    assert_eq!(
        line(IrcCommand::JOIN(
            "#test".into(),
            Some("channel-key".into()),
            None
        )),
        "JOIN #test [redacted]"
    );
    assert_eq!(
        line(IrcCommand::PRIVMSG(
            "NickServ".into(),
            "IDENTIFY account-secret".into()
        )),
        "PRIVMSG NickServ :[redacted]"
    );
    assert_eq!(
        line(IrcCommand::CHANSERV("IDENTIFY channel-secret".into())),
        "CHANSERV [redacted]"
    );
    for (target, body, shown) in [
        ("NickServ", "REGAIN nick pw", "PRIVMSG NickServ :[redacted]"),
        ("NickServ", "DROP nick pw", "PRIVMSG NickServ :[redacted]"),
        ("NickServ", "SETPASS a k pw", "PRIVMSG NickServ :[redacted]"),
        (
            "NickServ,bob",
            "IDENTIFY pw",
            "PRIVMSG NickServ,bob :[redacted]",
        ),
    ] {
        assert_eq!(line(IrcCommand::PRIVMSG(target.into(), body.into())), shown);
    }
    assert_eq!(
        line(IrcCommand::NOTICE(
            "X@channels.undernet.org".into(),
            "pw".into()
        )),
        "NOTICE X@channels.undernet.org :[redacted]"
    );
    assert_eq!(
        line(IrcCommand::SQUERY("NickServ".into(), "IDENTIFY pw".into())),
        "SQUERY NickServ :[redacted]"
    );
    assert_eq!(
        line(IrcCommand::SQUERY("bob".into(), "hello".into())),
        "SQUERY bob hello"
    );
    for (verb, args) in [
        ("NS", "REGAIN nick pw"),
        ("CS", "DROP #chan"),
        ("NICKSERV", "GROUP nick pw"),
        ("AUTHSERV", "anything pw"),
        ("IDENTIFY", "pw"),
        ("ID", "pw"),
        ("login", "acct pw"),
        ("REGAIN", "nick pw"),
    ] {
        assert_eq!(
            line(IrcCommand::Raw(verb.into(), vec![args.into()])),
            format!("{verb} [redacted]")
        );
    }
    assert_eq!(
        line(IrcCommand::PRIVMSG(
            "#test".into(),
            "hello from the channel".into()
        )),
        "PRIVMSG #test :hello from the channel"
    );
    let error = transport::Error::from(irc_proto::error::ProtocolError::InvalidMessage {
        string: "PASS server-secret".into(),
        cause: irc_proto::error::MessageParseError::InvalidCommand,
    });
    assert!(!stream_error_detail(&error).contains("server-secret"));
    assert!(!stream_error_reason(&error).contains("server-secret"));
}

#[test]
fn debug_output_redacts_credentials_and_username_is_validated() {
    let mut config = ConnectionConfig::tls("irc.example.org".into(), "alice".into(), vec![]);
    config.server_password = Some("server-secret".into());
    config.sasl = Some(SaslCredentials {
        mechanism: Default::default(),
        username: "account".into(),
        password: "sasl-secret".into(),
    });
    let debug = format!("{config:?}");
    assert!(!debug.contains("server-secret"), "{debug}");
    assert!(!debug.contains("sasl-secret"), "{debug}");
    assert!(debug.contains("account"));

    assert_eq!(config.username, "alice");
    config.username = "ident".into();
    config.validate().unwrap();
    assert_eq!(config.nickname, "alice");
    for bad in ["", "two words", "a@b", "bad\r\nQUIT"] {
        config.username = bad.into();
        assert!(config.validate().is_err(), "{bad:?}");
    }
}

#[test]
fn config_and_outgoing_reject_protocol_control_characters() {
    let mut config = ConnectionConfig::tls(
        "irc.example.org".into(),
        "alice".into(),
        vec!["#test".into()],
    );
    assert!(config.validate().is_ok());
    config.nickname = "bad\r\nNICK".into();
    assert!(config.validate().is_err());
    assert!(!valid_channel("#bad\nJOIN"));
    config.nickname = "alice".into();
    config.sasl = Some(SaslCredentials {
        mechanism: Default::default(),
        username: "account".into(),
        password: "secret".into(),
    });
    config.use_tls = false;
    assert!(config.validate().is_err());
    assert!(validate_wire("PRIVMSG #test :🙂\r\n", "ISO-2022-JP").is_err());
    let japanese = "あ".repeat(200);
    let outgoing = parse_slash_command(&format!("/msg #test {japanese}"), None).unwrap();
    assert!(validate_outgoing(&outgoing, "ISO-2022-JP").is_ok());
    assert!(validate_outgoing(&outgoing, "UTF-8").is_err());
}

#[test]
fn utf8_only_isupport_is_detected() {
    let message: IrcMessage = ":server 005 alice UTF8ONLY CHANTYPES=# :are supported"
        .parse()
        .unwrap();
    assert!(requires_utf8(&message));
    let message: IrcMessage = ":server 005 alice CHANTYPES=# :are supported"
        .parse()
        .unwrap();
    assert!(!requires_utf8(&message));
    let message: IrcMessage = ":server 005 alice CHANTYPES=# :see UTF8ONLY"
        .parse()
        .unwrap();
    assert!(!requires_utf8(&message));
}

#[test]
fn isupport_tokens_left_joined_by_the_parser_are_read() {
    let parse = |line: &str| line.parse::<IrcMessage>().unwrap();
    // With 13 tokens the parser keeps the space before the description.
    let twelve = "A B C D E F G H I J K L";
    let thirteenth = |token: &str| parse(&format!(":s 005 me {twelve} {token} :NICKLEN=1"));
    assert_eq!(advertised_nicklen(&thirteenth("NICKLEN=15")), Some(15));
    assert!(requires_utf8(&thirteenth("UTF8ONLY")));
    assert_eq!(
        advertised_filehost(&thirteenth("draft/FILEHOST=https://files.example/u")),
        Some(FileHostUpdate {
            draft: Some(Some("https://files.example/u".to_owned())),
            soju: None,
        })
    );
    // Repeated spaces use up the parameters, so the last holds several tokens.
    let spaced = parse(":s 005 me A  B  C  D  E  F  G  NICKLEN=15  UTF8ONLY :NICKLEN=1");
    assert_eq!(advertised_nicklen(&spaced), Some(15));
    assert!(requires_utf8(&spaced));
    // Spaces before our nickname can use them up too, leaving it in the same
    // parameter as the tokens.
    let gap = " ".repeat(14);
    let led = parse(&format!(":s 005{gap}me NICKLEN=15 UTF8ONLY :see NICKLEN=1"));
    assert_eq!(advertised_nicklen(&led), Some(15));
    assert!(requires_utf8(&led));
}

#[test]
fn filehost_isupport_tracks_both_spellings_and_withdrawals() {
    let read = |line: &str| {
        let message: IrcMessage = line.parse().unwrap();
        advertised_filehost(&message)
    };
    assert_eq!(
        read(":srv 005 alice FILEHOST=https://ignored.example/u :supported"),
        None
    );
    assert_eq!(
        read(":srv 005 alice soju.im/FILEHOST=https://soju.example/u :supported"),
        Some(FileHostUpdate {
            draft: None,
            soju: Some(Some("https://soju.example/u".into()))
        })
    );
    assert_eq!(
        read(
            ":srv 005 alice draft/FILEHOST=https://draft.example/u soju.im/FILEHOST=https://soju.example/u :supported"
        ),
        Some(FileHostUpdate {
            draft: Some(Some("https://draft.example/u".into())),
            soju: Some(Some("https://soju.example/u".into())),
        })
    );
    assert_eq!(
        read(":srv 005 alice -draft/FILEHOST :supported"),
        Some(FileHostUpdate {
            draft: Some(None),
            soju: None
        })
    );
    // The trailing description is text, not tokens.
    assert_eq!(
        read(":srv 005 alice NETWORK=Sample :see draft/FILEHOST=https://docs.example/u for help"),
        None
    );
    // A URI that is not HTTPS counts as no endpoint for that spelling.
    assert_eq!(
        read(
            ":srv 005 alice draft/FILEHOST=ftp://files.example/u soju.im/FILEHOST=HTTPS://soju.example/u :supported"
        ),
        Some(FileHostUpdate {
            draft: Some(None),
            soju: Some(Some("HTTPS://soju.example/u".into())),
        })
    );
    // Nor does an HTTPS URI without a host.
    assert_eq!(
        read(
            ":srv 005 alice draft/FILEHOST=https:/// soju.im/FILEHOST=https:/files.example/u :supported"
        ),
        Some(FileHostUpdate {
            draft: Some(None),
            soju: Some(None),
        })
    );
}

#[test]
fn filehost_state_prefers_draft_and_falls_back_after_withdrawal() {
    let mut state = FileHostState::default();
    let update = |draft, soju| FileHostUpdate { draft, soju };
    assert_eq!(
        state.update(update(None, Some(Some("https://soju.example/u".into())))),
        Some(Some("https://soju.example/u".into()))
    );
    assert_eq!(
        state.update(update(Some(Some("https://draft.example/u".into())), None)),
        Some(Some("https://draft.example/u".into()))
    );
    assert_eq!(
        state.update(update(
            None,
            Some(Some("https://new-soju.example/u".into()))
        )),
        None
    );
    assert_eq!(
        state.update(update(Some(None), None)),
        Some(Some("https://new-soju.example/u".into()))
    );
    assert_eq!(state.update(update(None, Some(None))), Some(None));
    assert_eq!(state.update(update(None, Some(None))), None);
}

/// Over real connections: the description and unsupported URIs announce
/// nothing, withdrawal falls back, and the next connection starts empty, so
/// the same endpoint is announced again.
#[test]
fn filehost_is_announced_per_connection_and_not_carried_over() {
    const FIRST: &[u8] = b":server 005 alice NETWORK=Sample :see draft/FILEHOST=https://docs.example/u for help\r\n\
:server 005 alice FILEHOST=https://plain.example/u draft/FILEHOST=https:/// soju.im/FILEHOST=https://soju.example/u :are supported\r\n\
:server 005 alice draft/FILEHOST=https://draft.example/u :are supported\r\n\
:server 005 alice -draft/FILEHOST :are supported\r\n";
    const SECOND: &[u8] =
        b":server 005 alice soju.im/FILEHOST=https://soju.example/u :are supported\r\n";
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        for script in [FIRST, SECOND] {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            read_line_starting(&mut reader, b"USER ");
            socket
                .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End\r\n")
                .unwrap();
            socket.write_all(script).unwrap();
            socket.write_all(b":server NOTICE alice :sent\r\n").unwrap();
            // Until the client quits.
            let mut rest = Vec::new();
            while matches!(reader.read_until(b'\n', &mut rest), Ok(n) if n > 0) {}
        }
    });
    let announced = |events: &[Event]| -> Vec<Option<String>> {
        events
            .iter()
            .filter_map(|event| match event {
                Event::Connection(crate::ConnectionEvent::FileHost(uri)) => Some(uri.clone()),
                _ => None,
            })
            .collect()
    };
    let sent = |events: &[Event]| {
        events
            .iter()
            .any(|event| matches!(event, Event::Message(crate::MessageEvent::PrivateMessage { text, .. }) if text == "sent"))
    };
    let options = Ircv3Options {
        message_tags: false,
        server_time: false,
        batch: false,
        metadata: false,
        peer_avatars: false,
        chathistory: false,
        confirmed_sending: false,
        accounts: false,
    };
    let soju = Some("https://soju.example/u".to_owned());
    let first = run_fixture(plain_config(port, options), sent);
    assert_eq!(
        announced(&first),
        [
            soju.clone(),
            Some("https://draft.example/u".into()),
            soju.clone()
        ]
    );
    let second = run_fixture(plain_config(port, options), sent);
    assert_eq!(announced(&second), [soju]);
    server.join().unwrap();
}

/// IRC lines reach the transcript during registration, and afterwards
/// only while the UI asks for them.
#[test]
fn the_transcript_follows_registration_and_the_ui() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (next, wait) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        loop {
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).unwrap();
            if line.starts_with(b"USER ") {
                break;
            }
        }
        socket
            .write_all(b":server 001 alice :Welcome\r\n:bob!u@h PRIVMSG alice :one\r\n")
            .unwrap();
        wait.recv().unwrap();
        socket
            .write_all(b":bob!u@h PRIVMSG alice :two\r\n")
            .unwrap();
        wait.recv().unwrap();
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let until_message = |connection: &mut Connection, text: &str| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut wire = Vec::new();
        loop {
            assert!(Instant::now() < deadline, "no message {text}");
            match connection.try_recv() {
                Some(Event::Diagnostic(crate::DiagnosticEvent::Wire { line, .. })) => {
                    wire.push(line)
                }
                Some(Event::Message(crate::MessageEvent::PrivateMessage { text: got, .. }))
                    if got == text =>
                {
                    break wire;
                }
                Some(_) => {}
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
    };
    let before = until_message(&mut connection, "one");
    assert!(before.iter().any(|line| line.starts_with("NICK alice")));
    assert!(before.iter().any(|line| line.contains(" 001 alice ")));
    assert!(!before.iter().any(|line| line.contains("PRIVMSG")));
    connection.set_transcript(true);
    next.send(()).unwrap();
    let after = until_message(&mut connection, "two");
    assert_eq!(after, [":bob!u@h PRIVMSG alice two"]);
    next.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn iso_2022_jp_channel_name_and_message_round_trip() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            mut reader,
        } = io;
        loop {
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).unwrap();
            if line.starts_with(b"USER ") {
                break;
            }
        }
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        let mut join = Vec::new();
        reader.read_until(b'\n', &mut join).unwrap();
        // The encoded comma is part of が, not a channel-list separator.
        assert_eq!(join, b"JOIN #\x1b$B$,$,\x1b(B\r\n");
        socket.write_all(b":alice!u@h JOIN #\x1b$B$,$,\x1b(B\r\n:alice!u@h PRIVMSG #\x1b$B$,$,\x1b(B :\x1b$B$3$s$K$A$O\x1b(B\r\n").unwrap();
        let reply = loop {
            let mut line = Vec::new();
            reader.read_until(b'\n', &mut line).unwrap();
            if line.starts_with(b"PRIVMSG ") {
                break line;
            }
        };
        assert_eq!(reply, b"PRIVMSG #\x1b$B$,$,\x1b(B \x1b$BJV;v\x1b(B\r\n");
    });
    let mut config =
        ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["#がが".into()]);
    config.port = port;
    config.use_tls = false;
    config.encoding = "ISO-2022-JP".into();
    config.char_refs = CharRefMode::Off;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut joined = false;
    let mut received = false;
    while Instant::now() < deadline && !(joined && received) {
        match connection.try_recv() {
            Some(Event::Channel(crate::ChannelEvent::Joined { channel })) => {
                joined = channel == "#がが"
            }
            Some(Event::Message(crate::MessageEvent::ChannelMessage { channel, text, .. })) => {
                received = channel == "#がが" && text == "こんにちは";
            }
            Some(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("unexpected disconnect: {reason}")
            }
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(joined && received, "Japanese channel event was not decoded");
    assert!(connection.send_message("#がが", "🙂", false).is_err());
    connection.send_message("#がが", "返事", false).unwrap();
    server.join().unwrap();
}

/// Reads lines until one starts with `prefix`.
fn read_line_starting(reader: &mut BufReader<std::net::TcpStream>, prefix: &[u8]) -> Vec<u8> {
    loop {
        let mut line = Vec::new();
        assert_ne!(reader.read_until(b'\n', &mut line).unwrap(), 0, "closed");
        if line.starts_with(prefix) {
            return line;
        }
    }
}

/// The next chat message event: its channel and text.
fn next_channel_message(connection: &mut Connection) -> (String, String) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "no channel message");
        match connection.try_recv() {
            Some(Event::Message(crate::MessageEvent::ChannelMessage { channel, text, .. })) => {
                return (channel, text);
            }
            Some(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("unexpected disconnect: {reason}")
            }
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn registered_server(
    listener: TcpListener,
    extra: &'static [u8],
) -> BufReader<std::net::TcpStream> {
    let (mut socket, _) = listener.accept().unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(socket.try_clone().unwrap());
    read_line_starting(&mut reader, b"USER ");
    socket
        .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
        .unwrap();
    socket.write_all(extra).unwrap();
    reader
}

/// Two channels of one UTF-8 server use different encodings for their text,
/// in both directions, while the server's default stays for everything else
/// and for a side that is not overridden.
#[test]
fn channels_of_one_server_use_their_own_text_encodings() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (seen, wait) = std_mpsc::channel();
    let server = thread::spawn(move || {
        let mut reader = registered_server(
            listener,
            b":bob!u@h PRIVMSG #jp :\x1b$B$3$s$K$A$O\x1b(B\r\n\
              :bob!u@h PRIVMSG #utf :\xe3\x81\x93\xe3\x82\x93\r\n\
              :bob!u@h PRIVMSG #JP :\x1b$B$3$s\x1b(B\r\n\
              :bob!u@h PRIVMSG #euc :\xa4\xb3\xa4\xf3\r\n",
        );
        assert_eq!(
            read_line_starting(&mut reader, b"PRIVMSG #jp"),
            b"PRIVMSG #jp \x1b$B$3$s\x1b(B\r\n"
        );
        assert_eq!(
            read_line_starting(&mut reader, b"PRIVMSG #utf"),
            "PRIVMSG #utf こん\r\n".as_bytes()
        );
        // Only the received side of #euc is overridden: it sends UTF-8.
        assert_eq!(
            read_line_starting(&mut reader, b"PRIVMSG #euc"),
            "PRIVMSG #euc こん\r\n".as_bytes()
        );
        // The action is converted like any text.
        assert_eq!(
            read_line_starting(&mut reader, b"PRIVMSG #jp"),
            b"PRIVMSG #jp :\x01ACTION \x1b$B$3\x1b(B\x01\r\n"
        );
        seen.send(()).unwrap();
        // After a reset the server's encoding applies again.
        assert_eq!(
            read_line_starting(&mut reader, b"PRIVMSG #jp"),
            "PRIVMSG #jp こ\r\n".as_bytes()
        );
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    config.char_refs = CharRefMode::Off;
    config.channel_encodings = vec![
        ChannelEncoding {
            channel: "#jp".into(),
            decode: Some("ISO-2022-JP".into()),
            encode: Some("ISO-2022-JP".into()),
            char_refs: None,
        },
        ChannelEncoding {
            channel: "#euc".into(),
            decode: Some("EUC-JP".into()),
            encode: None,
            char_refs: None,
        },
    ];
    let mut connection = Connection::connect(config).unwrap();
    for expected in [
        ("#jp", "こんにちは"),
        ("#utf", "こん"),
        // The same channel under the server's case mapping.
        ("#JP", "こん"),
        ("#euc", "こん"),
    ] {
        assert_eq!(
            next_channel_message(&mut connection),
            (expected.0.to_owned(), expected.1.to_owned())
        );
    }
    connection.send_message("#jp", "こん", false).unwrap();
    connection.send_message("#utf", "こん", false).unwrap();
    connection.send_message("#euc", "こん", false).unwrap();
    connection.send_command("/me こ", Some("#jp")).unwrap();
    // A character the channel's encoding cannot hold is refused, naming it.
    let error = connection.send_message("#jp", "🙂", false).unwrap_err();
    assert!(error.contains("ISO-2022-JP"), "{error}");
    assert!(connection.send_message("#utf", "🙂", false).is_ok());
    // The worker writes queued lines later; the override goes once it has.
    wait.recv_timeout(Duration::from_secs(5)).unwrap();
    connection
        .set_channel_encoding("#jp", None, None, None)
        .unwrap();
    connection.send_message("#jp", "こ", false).unwrap();
    server.join().unwrap();
}

/// The channel name keeps the server's encoding, ISO-2022-JP here, while the
/// channel's text uses another one.
#[test]
fn a_channel_override_leaves_the_channel_name_in_the_server_encoding() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let mut reader = registered_server(
            listener,
            b":bob!u@h PRIVMSG #\x1b$B$,$,\x1b(B :\xe3\x81\x93\xe3\x82\x93\r\n",
        );
        let join = read_line_starting(&mut reader, b"JOIN");
        assert_eq!(join, b"JOIN #\x1b$B$,$,\x1b(B\r\n");
        assert_eq!(
            read_line_starting(&mut reader, b"PRIVMSG"),
            b"PRIVMSG #\x1b$B$,$,\x1b(B \x82\xb1\x82\xf1\r\n"
        );
    });
    let mut config =
        ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["#がが".into()]);
    config.port = port;
    config.use_tls = false;
    config.encoding = "ISO-2022-JP".into();
    config.channel_encodings = vec![ChannelEncoding {
        channel: "#がが".into(),
        decode: Some("UTF-8".into()),
        encode: Some("Shift_JIS".into()),
        char_refs: None,
    }];
    let mut connection = Connection::connect(config).unwrap();
    assert_eq!(
        next_channel_message(&mut connection),
        ("#がが".to_owned(), "こん".to_owned())
    );
    connection.send_message("#がが", "こん", false).unwrap();
    server.join().unwrap();
}

#[test]
fn utf8_only_switches_off_other_channel_encodings() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let mut reader = registered_server(
            listener,
            b":server 005 alice UTF8ONLY :are supported\r\n\
              :bob!u@h PRIVMSG #jp :\xe3\x81\x93\r\n",
        );
        assert_eq!(
            read_line_starting(&mut reader, b"PRIVMSG"),
            "PRIVMSG #jp こ\r\n".as_bytes()
        );
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    config.channel_encodings = vec![ChannelEncoding {
        channel: "#jp".into(),
        decode: Some("ISO-2022-JP".into()),
        encode: Some("ISO-2022-JP".into()),
        char_refs: None,
    }];
    let mut connection = Connection::connect(config).unwrap();
    assert_eq!(
        next_channel_message(&mut connection),
        ("#jp".to_owned(), "こ".to_owned())
    );
    assert!(connection.utf8_only());
    connection.send_message("#jp", "こ", false).unwrap();
    // Nothing but UTF-8 can be set from now on.
    assert!(
        connection
            .set_channel_encoding("#x", Some("Shift_JIS"), None, None)
            .is_err()
    );
    assert!(
        connection
            .set_channel_encoding("#x", Some("utf-8"), None, None)
            .is_ok()
    );
    server.join().unwrap();
}

#[test]
fn utf8_only_refuses_a_connection_in_another_encoding() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        registered_server(listener, b":server 005 alice UTF8ONLY :are supported\r\n");
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    config.encoding = "ISO-2022-JP".into();
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let refusal = loop {
        assert!(Instant::now() < deadline, "no refusal");
        match connection.try_recv() {
            Some(Event::Connection(crate::ConnectionEvent::Refused(refusal))) => break refusal,
            _ => thread::sleep(Duration::from_millis(10)),
        }
    };
    assert!(
        matches!(&refusal, crate::ConnectionRefusal::Other(reason) if reason.contains("UTF8ONLY")),
        "{refusal}"
    );
    server.join().unwrap();
}

/// Every encoding the application offers is accepted by the connection and
/// by a channel override, and its text survives the wire in both directions.
#[test]
fn every_offered_encoding_round_trips() {
    use cayenchat_storage::TextEncoding;
    let sample = |encoding: TextEncoding| match encoding {
        TextEncoding::Utf8 => "日本語 🙂",
        TextEncoding::Iso2022Jp | TextEncoding::ShiftJis | TextEncoding::EucJp => "こんにちは",
        TextEncoding::EucKr => "한국어",
        TextEncoding::Windows1254 => "Çağrı şİ",
        TextEncoding::Windows1252 => "café €",
        TextEncoding::Gbk | TextEncoding::Big5 => "你好",
        TextEncoding::Koi8U => "Привіт ґ",
        _ => "Привет",
    };
    for encoding in TextEncoding::ALL {
        let label = encoding.label();
        let text = sample(encoding);
        let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
        config.encoding = label.into();
        config.channel_encodings = vec![ChannelEncoding {
            channel: "#c".into(),
            decode: Some(label.into()),
            encode: Some(label.into()),
            char_refs: None,
        }];
        config
            .validate()
            .unwrap_or_else(|error| panic!("{label}: {error}"));
        let line = format!("PRIVMSG #c :{text}\r\n");
        let codec = ChannelCharsets::new(&config.channel_encodings).unwrap();
        for charsets in [None, Some(&codec as &dyn BodyCharsets)] {
            let wire = Wire { label, charsets };
            let bytes =
                encode_strict(&line, wire).unwrap_or_else(|error| panic!("{label}: {error}"));
            let encoding_rs = charsets::resolve(label).unwrap().encoding;
            let back = irc_proto::charsets::decode_line(&bytes, encoding_rs, charsets);
            assert_eq!(back, line, "{label}");
        }
    }
    // Names other than the canonical one stay input aliases only.
    assert!(
        charsets::resolve("ISO-8859-1").is_ok(),
        "a WHATWG label, not an offered name"
    );
    assert_eq!(TextEncoding::parse("ISO-8859-1"), None);
}

#[test]
fn channel_encodings_are_validated() {
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    let entry = |channel: &str, decode: Option<&str>| ChannelEncoding {
        channel: channel.into(),
        decode: decode.map(str::to_owned),
        encode: None,
        char_refs: None,
    };
    config.channel_encodings = vec![entry("#a", Some("Big5")), entry("#b", Some("windows-1251"))];
    assert!(config.validate().is_ok());
    config.channel_encodings = vec![entry("#a", Some("klingon"))];
    assert!(config.validate().unwrap_err().contains("klingon"));
    // Encodings that cannot be written are no encodings here.
    config.channel_encodings = vec![entry("#a", Some("utf-16le"))];
    assert!(config.validate().is_err());
    config.channel_encodings = vec![entry("alice", Some("Big5"))];
    assert!(config.validate().is_err());
}

/// A server that never ends its line is disconnected once the line passes
/// the codec's limit, instead of being buffered without bound.
#[test]
fn an_endless_line_disconnects_with_the_reason() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let chunk = [b'a'; 4096];
        // Stops when the client hangs up.
        while socket.write_all(&chunk).is_ok() {}
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut diagnostics = String::new();
    let reason = loop {
        assert!(Instant::now() < deadline, "the client kept reading");
        match connection.try_recv() {
            Some(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => break reason,
            Some(Event::Diagnostic(crate::DiagnosticEvent::Diagnostic { message, .. })) => {
                diagnostics.push_str(&message)
            }
            _ => thread::sleep(Duration::from_millis(10)),
        }
    };
    assert_eq!(reason, "A communication error occurred.");
    assert!(
        diagnostics.contains("longer than 16384 bytes"),
        "{diagnostics}"
    );
    drop(connection);
    server.join().unwrap();
}

#[test]
fn many_spaces_in_a_command_do_not_change_what_is_sent() {
    let wire =
        |line: &str| match parse_slash_command(line, Some("#test")).map(|outgoing| match outgoing {
            Outgoing::Raw(message) => message.to_string().trim_end().to_owned(),
            other => panic!("expected raw command: {other:?}"),
        }) {
            Ok(wire) => wire,
            Err(error) => error,
        };
    let pad = " ".repeat(13);
    for (line, sent) in [
        (format!("/mode #other{pad}+k xyz"), "MODE #other +k xyz"),
        (
            format!("/mode #other{pad}+o kate +k dummy"),
            "MODE #other +o kate +k dummy",
        ),
        (format!("/mode{pad}+k{pad}xyz"), "MODE #test +k xyz"),
        (format!("/raw MODE{pad}#other +k xyz"), "MODE #other +k xyz"),
        (format!("/raw MODE me{pad}+i"), "MODE me +i"),
        // Spaces in a trailing parameter are text.
        (
            format!("/raw TOPIC{pad}#other :a{pad}b"),
            &format!("TOPIC #other :a{pad}b"),
        ),
    ] {
        assert_eq!(wire(&line), sent, "{line}");
    }
    for line in [
        "/mode +k\txyz",
        "/mode #other +k\txyz",
        "/mode +o\u{3000}kate",
        "/mode #other :+k xyz",
        "/raw MODE me +i\t+w",
    ] {
        assert_eq!(
            wire(line),
            "Separate modes and their arguments with spaces.",
            "{line}"
        );
    }
}

/// Such a line would be sent with the secret in its command name, which the
/// transcript does not mask.
#[test]
fn a_command_name_ends_only_at_a_space() {
    for space in ['\u{3000}', '\t', '\u{a0}'] {
        for line in [
            format!("/quote PASS{space}dummyPW"),
            format!("/raw PASS{space}:dummyPW"),
            format!("/pass{space}dummyPW"),
            format!("/register{space}alice * dummyPW"),
            format!("/raw verify{space}alice dummyCode"),
            format!("/quote PRIVMSG{space}NickServ :IDENTIFY dummyPW"),
        ] {
            assert_eq!(
                parse_slash_command(&line, Some("#test")).unwrap_err(),
                "IRC command name must contain only letters.",
                "{line:?}"
            );
        }
    }
    let Ok(Outgoing::Raw(message)) = parse_slash_command("/quote PASS dummy\u{3000}PW", None)
    else {
        panic!("a full-width space in a parameter is sent");
    };
    assert_eq!(message.to_string(), "PASS dummy\u{3000}PW\r\n");
    assert_eq!(redacted_wire_line(&message, false), "PASS [redacted]");
}

#[test]
fn slash_commands_infer_selected_channel_and_reject_injection() {
    let wire =
        |line: &str, selected: Option<&str>| match parse_slash_command(line, selected).unwrap() {
            Outgoing::Raw(message) => message.to_string().trim_end().to_owned(),
            other => panic!("expected raw command: {other:?}"),
        };
    assert_eq!(wire("/part", Some("#test")), "PART #test");
    assert_eq!(
        wire("/part Leaving now", Some("#test")),
        "PART #test :Leaving now"
    );
    assert_eq!(
        wire("/topic New topic", Some("#test")),
        "TOPIC #test :New topic"
    );
    assert_eq!(wire("/mode +o bob", Some("#test")), "MODE #test +o bob");
    assert_eq!(wire("/mode #other k dummy", None), "MODE #other k dummy");
    assert_eq!(wire("/raw MODE alice +s +cF", None), "MODE alice +s +cF");
    assert_eq!(
        wire("/mode #other +k ::dummy", None),
        "MODE #other +k ::dummy"
    );
    // Spaces or many arguments must not join the last ones into one.
    assert_eq!(
        wire("/mode #other +ov            bob eve", None),
        "MODE #other +o+v bob eve"
    );
    let flags = "+o".repeat(13);
    assert_eq!(
        wire(
            "/mode #other +ooooooooooooo a b c d e f g h i j k l m",
            None
        ),
        format!("MODE #other {flags} a b c d e f g h i j k l m")
    );
    assert_eq!(
        wire("/kick bob goodbye", Some("#test")),
        "KICK #test bob goodbye"
    );
    assert_eq!(wire("/invite bob", Some("#test")), "INVITE bob #test");
    assert_eq!(wire("/names", Some("#test")), "NAMES #test");
    assert_eq!(wire("/join #other", None), "JOIN #other");
    assert_eq!(wire("/raw WHOIS bob", None), "WHOIS bob");
    assert!(parse_slash_command("/part", None).is_err());
    assert!(parse_slash_command("/raw PRIVMSG #test :hi\r\nQUIT", Some("#test")).is_err());
    match parse_slash_command("/ctcp alice version", None).unwrap() {
        Outgoing::Ctcp { nick, tag, args } => {
            assert_eq!(
                (nick.as_str(), tag.as_str(), args.as_str()),
                ("alice", "VERSION", "")
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    match parse_slash_command("/ping alice", Some("#test")).unwrap() {
        Outgoing::Ctcp { nick, tag, args } => {
            assert_eq!(
                (nick.as_str(), tag.as_str(), args.as_str()),
                ("alice", "PING", "")
            );
        }
        other => panic!("unexpected {other:?}"),
    }
    for line in [
        "/ping",
        "/ping alice bob",
        "/ping #test",
        "/ctcp alice",
        "/ctcp #a VERSION",
        "/ctcp alice DCC SEND",
    ] {
        assert!(parse_slash_command(line, None).is_err(), "{line}");
    }
    match parse_slash_command("/me waves", Some("#test")).unwrap() {
        Outgoing::Message {
            target,
            text,
            display_text,
            ..
        } => {
            assert_eq!(target, "#test");
            assert_eq!(text, "\u{1}ACTION waves\u{1}");
            assert_eq!(display_text, "* waves");
        }
        other => panic!("expected action: {other:?}"),
    }
    match parse_slash_command("/msg :hello everyone", Some("#test")).unwrap() {
        Outgoing::Message { target, text, .. } => {
            assert_eq!(target, "#test");
            assert_eq!(text, "hello everyone");
        }
        other => panic!("expected message: {other:?}"),
    }
}

#[test]
fn channel_targets_and_commands_keep_the_full_name() {
    for channel in ["#", "&", "!test", "!ABCDEtest", "!ABCDE日本語"] {
        let config = ConnectionConfig::tls(
            "irc.example.org".into(),
            "alice".into(),
            vec![channel.into()],
        );
        assert!(config.validate().is_ok());
        assert!(!valid_nickname(channel));
        for (line, expected) in [
            (format!("/join {channel}"), format!("JOIN {channel}")),
            ("/part".into(), format!("PART {channel}")),
            (
                format!("/part {channel} bye"),
                format!("PART {channel} bye"),
            ),
            (
                "/topic new topic".into(),
                format!("TOPIC {channel} :new topic"),
            ),
            (
                format!("/topic {channel} topic"),
                format!("TOPIC {channel} topic"),
            ),
            ("/mode +o bob".into(), format!("MODE {channel} +o bob")),
            (
                format!("/mode {channel} +o bob"),
                format!("MODE {channel} +o bob"),
            ),
            ("/kick bob bye".into(), format!("KICK {channel} bob bye")),
            (
                format!("/kick {channel} bob bye"),
                format!("KICK {channel} bob bye"),
            ),
            ("/invite bob".into(), format!("INVITE bob {channel}")),
            (
                format!("/invite bob {channel}"),
                format!("INVITE bob {channel}"),
            ),
            ("/names".into(), format!("NAMES {channel}")),
        ] {
            let Outgoing::Raw(message) = parse_slash_command(&line, Some(channel)).unwrap() else {
                panic!("expected a raw command for {line}");
            };
            assert_eq!(message.to_string().trim_end(), expected);
        }
        let Outgoing::Message { target, .. } =
            parse_slash_command("/me waves", Some(channel)).unwrap()
        else {
            panic!("expected an action");
        };
        assert_eq!(target, channel);
        for action in [
            MemberCommand::Invite {
                channel: channel.into(),
            },
            MemberCommand::GiveOp {
                channel: channel.into(),
            },
            MemberCommand::Deop {
                channel: channel.into(),
            },
        ] {
            assert!(member_outgoing("bob", action).is_ok());
        }
    }
    // An explicit `#` wins over the selected channel, like any other name.
    let Outgoing::Raw(message) = parse_slash_command("/part #", Some("#other")).unwrap() else {
        panic!("expected a raw command");
    };
    assert_eq!(message.to_string().trim_end(), "PART #");
    for invalid in [
        "",
        "# x",
        "#,#a",
        "#\r\nJOIN",
        "#\0",
        "#\u{7}",
        "!bad name",
        "!bad,other",
        "!bad\r\nJOIN",
        "!bad\0",
    ] {
        assert!(!valid_channel(invalid));
    }
    // Accepting safe channels must not mistake mode flags for channel names.
    assert!(!valid_channel("+o"));
}

#[test]
fn bare_hash_channel_can_be_joined_and_left() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        let read = |lines: &mut std::io::Lines<BufReader<std::net::TcpStream>>| {
            loop {
                let line = lines.next().expect("client closed the connection").unwrap();
                if !is_mode_query(&line) {
                    break line;
                }
            }
        };
        while !read(&mut lines).starts_with("USER ") {}
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        // `/part #`, then the leave action of the channel list and dialog.
        for part in ["PART #", "PART # bye"] {
            assert_eq!(read(&mut lines), "JOIN #");
            socket
                .write_all(b":alice!u@h JOIN #\r\n:server 366 alice # :End of NAMES\r\n")
                .unwrap();
            assert_eq!(read(&mut lines), part);
            socket.write_all(b":alice!u@h PART #\r\n").unwrap();
        }
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["#".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut joined, mut parted) = (0, 0);
    while Instant::now() < deadline && parted < 2 {
        match connection.try_recv() {
            Some(Event::Channel(crate::ChannelEvent::Joined { channel })) => {
                assert_eq!(channel, "#");
                joined += 1;
                if joined == 1 {
                    connection.send_command("/part #", Some("#")).unwrap();
                } else {
                    connection.part_channel("#", Some("bye")).unwrap();
                }
            }
            Some(Event::Channel(crate::ChannelEvent::OwnParted { channel, .. })) => {
                assert_eq!(channel, "#");
                parted += 1;
                if parted == 1 {
                    connection.send_command("/join #", None).unwrap();
                }
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert_eq!((joined, parted), (2, 2));
    server.join().unwrap();
}

#[test]
fn safe_channel_join_names_messages_and_part_round_trip() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        let read = |lines: &mut std::io::Lines<BufReader<std::net::TcpStream>>| {
            loop {
                let line = lines.next().expect("client closed the connection").unwrap();
                if !is_mode_query(&line) {
                    break line;
                }
            }
        };
        while !read(&mut lines).starts_with("USER ") {}
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        assert_eq!(read(&mut lines), "JOIN !test");
        // IRCnet resolves the short name to the server-assigned full name.
        socket.write_all(b":alice!u@h JOIN !ABCDEtest\r\n:server 353 alice = !ABCDEtest :@alice bob\r\n:server 366 alice !ABCDEtest :End of NAMES\r\n:bob!u@h PRIVMSG !ABCDEtest :hello\r\n:bob!u@h NOTICE !ABCDEtest :notice\r\n").unwrap();
        for expected in [
            "PRIVMSG !ABCDEtest reply",
            "NOTICE !ABCDEtest notice",
            "INVITE bob !ABCDEtest",
            "MODE !ABCDEtest +o bob",
            "PART !ABCDEtest",
        ] {
            assert_eq!(read(&mut lines), expected);
        }
        socket.write_all(b":alice!u@h PART !ABCDEtest\r\n").unwrap();
    });
    let mut config =
        ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["!test".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut joined, mut names, mut message, mut notice, mut parted) =
        (false, false, false, false, false);
    let mut sent = false;
    while Instant::now() < deadline && !parted {
        match connection.try_recv() {
            Some(Event::Channel(crate::ChannelEvent::Joined { channel })) => {
                assert_eq!(channel, "!ABCDEtest");
                joined = true;
            }
            Some(Event::Roster(crate::RosterEvent::Names { channel, users }))
                if users.len() == 2 =>
            {
                assert_eq!(channel, "!ABCDEtest");
                assert!(users.contains(&member("@alice")));
                assert!(users.contains(&member("bob")));
                names = true;
            }
            Some(Event::Message(crate::MessageEvent::ChannelMessage {
                channel,
                sender,
                text,
                notice: is_notice,
                ..
            })) => {
                assert_eq!(channel, "!ABCDEtest");
                assert_eq!(sender, "bob");
                assert_eq!(text, if is_notice { "notice" } else { "hello" });
                if is_notice {
                    notice = true;
                } else {
                    message = true;
                }
            }
            Some(Event::Channel(crate::ChannelEvent::OwnParted { channel, .. })) => {
                assert_eq!(channel, "!ABCDEtest");
                parted = true;
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
        if joined && names && message && notice && !sent {
            connection
                .send_message("!ABCDEtest", "reply", false)
                .unwrap();
            connection
                .send_message("!ABCDEtest", "notice", true)
                .unwrap();
            connection
                .send_member_command(
                    "bob",
                    MemberCommand::Invite {
                        channel: "!ABCDEtest".into(),
                    },
                )
                .unwrap();
            connection
                .send_member_command(
                    "bob",
                    MemberCommand::GiveOp {
                        channel: "!ABCDEtest".into(),
                    },
                )
                .unwrap();
            connection
                .send_command("/part", Some("!ABCDEtest"))
                .unwrap();
            sent = true;
        }
    }
    assert!(
        joined && names && message && notice && parted,
        "safe channel lifecycle incomplete"
    );
    server.join().unwrap();
}

#[test]
fn rejoining_after_a_kick_lists_each_member_once() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n:server 353 alice = #test :@alice bob\r\n:server 366 alice #test :End of NAMES\r\n:bob!u@h KICK #test alice :bye\r\n:alice!u@h JOIN #test\r\n:server 353 alice = #test :alice @bob\r\n:server 366 alice #test :End of NAMES\r\n").unwrap();
        // The mode query of each join; the socket must outlive them.
        for _ in 0..2 {
            assert_eq!(lines.next().unwrap().unwrap(), "MODE #test");
        }
    });
    let mut config =
        ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["#test".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut rosters = Vec::new();
    while Instant::now() < deadline && rosters.len() < 2 {
        match connection.try_recv() {
            Some(Event::Roster(crate::RosterEvent::Names { users, .. })) => {
                rosters.push(labels(&users))
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    // Only the end of each NAMES publishes a snapshot; the KICK between them
    // dropped the first list, so the second holds nobody from it.
    assert_eq!(rosters.len(), 2, "{rosters:?}");
    let mut last = rosters[1].clone();
    last.sort();
    assert_eq!(last, ["@bob", "alice"], "{rosters:?}");
    server.join().unwrap();
}

#[test]
fn joining_queries_the_channel_modes_and_follows_changes_without_arguments() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 me :Welcome\r\n:server 376 me :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #a");
        socket.write_all(b":me!u@h JOIN #a\r\n").unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "MODE #a");
        socket
            .write_all(b":server 324 me #a +sntkl secret 50\r\n:op!o@h MODE #a +m-s\r\n:op!o@h MODE #a +ov me me\r\n")
            .unwrap();
        // Keep the socket open until the client has read everything.
        let _ = lines.next();
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec!["#a".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut flags = Vec::new();
    let mut logged = Vec::new();
    while Instant::now() < deadline && flags.len() < 3 {
        match connection.try_recv() {
            Some(Event::Channel(crate::ChannelEvent::ChannelModes { channel, label })) => {
                assert_eq!(channel, "#a");
                flags.push(label);
            }
            Some(Event::Roster(crate::RosterEvent::ChannelActivity {
                kind: ChannelActivityKind::ModeChanged { modes, .. },
                ..
            })) => logged.push(modes),
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert_eq!(flags, ["+sntkl", "+ntklm", "+ntklm"]);
    // Only the MODE lines are activity; the 324 is not a mode change.
    assert_eq!(logged.len(), 2, "{logged:?}");
    assert!(logged.iter().all(|modes| !modes.contains("secret")));
    drop(connection);
    server.join().unwrap();
}

#[test]
fn a_join_burst_sends_only_a_few_mode_queries_until_they_are_answered() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 me :Welcome\r\n:server 376 me :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #c0");
        let burst: String = (0..10).map(|n| format!(":me!u@h JOIN #c{n}\r\n")).collect();
        socket.write_all(burst.as_bytes()).unwrap();
        // Further lines from the server do not release more queries.
        socket
            .write_all(b":server 366 me #c0 :End of NAMES\r\n:server 366 me #c1 :End of NAMES\r\n")
            .unwrap();
        let mut asked = Vec::new();
        for _ in 0..4 {
            asked.push(lines.next().unwrap().unwrap());
        }
        assert_eq!(asked, ["MODE #c0", "MODE #c1", "MODE #c2", "MODE #c3"]);
        // A slow machine may let the 10 s give-up time pass while we wait;
        // a query then is a legitimate timeout, not a burst.
        let sent = Instant::now();
        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let line = lines.next().unwrap();
        assert!(
            line.is_err() || sent.elapsed() > Duration::from_secs(8),
            "a fifth query went out"
        );
        if line.is_ok() {
            return;
        }
        // One answer frees one place.
        socket.write_all(b":server 324 me #c2 +n\r\n").unwrap();
        let answered = Instant::now();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "MODE #c4");
        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let line = lines.next().unwrap();
        assert!(
            line.is_err() || answered.elapsed() > Duration::from_secs(8),
            "more than one query went out"
        );
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec!["#c0".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !server.is_finished() {
        if connection.try_recv().is_none() {
            thread::sleep(Duration::from_millis(5));
        }
    }
    server.join().unwrap();
}

/// A member from an entry as the list shows it, with the usual symbols.
fn member(entry: &str) -> Member {
    let nickname = entry.trim_start_matches(['~', '&', '@', '%', '+']);
    let symbol = entry
        .chars()
        .next()
        .filter(|_| nickname.len() < entry.len());
    Member {
        nickname: nickname.to_owned(),
        symbol,
        operator: symbol.is_some_and(|symbol| symbol != '+'),
    }
}

fn labels(members: &[Member]) -> Vec<String> {
    members.iter().map(|m| m.label().into_owned()).collect()
}

/// Applies a member event of `channel` to `list`, the way the application
/// keeps its member list: NAMES replaces it, the deltas edit it.
fn follow_members(list: &mut Vec<String>, channel: &str, event: &Event) {
    fn nickname(entry: &str) -> &str {
        entry.trim_start_matches(['~', '&', '@', '%', '+'])
    }
    match event {
        Event::Roster(crate::RosterEvent::Names { channel: c, users }) if c == channel => {
            *list = labels(users)
        }
        Event::Channel(crate::ChannelEvent::Parted { channel: c }) if c == channel => list.clear(),
        Event::Roster(crate::RosterEvent::ChannelActivity {
            channel: c,
            members,
            ..
        }) if c == channel => {
            for change in members {
                match change {
                    MemberChange::Joined { nickname: n } => list.push(n.clone()),
                    MemberChange::Left { nickname: n } => {
                        list.retain(|entry| nickname(entry) != n);
                    }
                    MemberChange::Renamed { from, to } => {
                        for entry in list.iter_mut().filter(|entry| nickname(entry) == from) {
                            *entry = format!("{}{to}", &entry[..entry.len() - from.len()]);
                        }
                    }
                    MemberChange::Role(member) => {
                        for entry in list
                            .iter_mut()
                            .filter(|entry| nickname(entry) == member.nickname)
                        {
                            *entry = member.label().into_owned();
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/// Events that carry the member list: NAMES, or an activity that changed it.
fn is_member_event(event: &Event) -> bool {
    match event {
        Event::Roster(crate::RosterEvent::Names { .. }) => true,
        Event::Roster(crate::RosterEvent::ChannelActivity { members, .. }) => !members.is_empty(),
        _ => false,
    }
}

#[test]
fn modes_after_rejoining_from_a_kick_reach_the_roster() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 me :Welcome\r\n:server 376 me :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #a");
        // carol left while we were out of the channel and is never reported.
        socket.write_all(b":me!u@h JOIN #a\r\n:server 353 me = #a :@op bob alice carol me\r\n:server 366 me #a :End of NAMES\r\n:op!o@h KICK #a me :bye\r\n:me!u@h JOIN #a\r\n:server 353 me = #a :@op bob alice me\r\n:server 366 me #a :End of NAMES\r\n:op!o@h MODE #a +o alice\r\n:op!o@h MODE #a +v bob\r\n").unwrap();
        // The mode query of each join; the socket must outlive them.
        for _ in 0..2 {
            assert_eq!(lines.next().unwrap().unwrap(), "MODE #a");
        }
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec!["#a".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut last = Vec::new();
    let mut modes = 0;
    while Instant::now() < deadline && modes < 2 {
        match connection.try_recv() {
            Some(event) => {
                follow_members(&mut last, "#a", &event);
                if matches!(
                    event,
                    Event::Roster(crate::RosterEvent::ChannelActivity {
                        kind: ChannelActivityKind::ModeChanged { .. },
                        ..
                    })
                ) {
                    modes += 1;
                }
            }
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    // The role changes come before their mode lines; nothing follows.
    thread::sleep(Duration::from_millis(100));
    while let Some(event) = connection.try_recv() {
        follow_members(&mut last, "#a", &event);
    }
    last.sort();
    assert_eq!(last, ["+bob", "@alice", "@op", "me"], "modes: {modes}");
    server.join().unwrap();
}

/// Connects to a server that sends `script` after the JOIN and returns the last roster.
fn roster_after_script(script: &'static [u8], settle_events: usize) -> Vec<String> {
    roster_after_script_as("me", script, settle_events)
}

/// [`roster_after_script`] for a client registered as `nick`.
fn roster_after_script_as(
    nick: &'static str,
    script: &'static [u8],
    settle_events: usize,
) -> Vec<String> {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(
                format!(":server 001 {nick} :Welcome\r\n:server 376 {nick} :End of MOTD\r\n")
                    .as_bytes(),
            )
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #a");
        socket.write_all(script).unwrap();
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), nick.into(), vec!["#a".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut last = Vec::new();
    let mut seen = 0;
    while Instant::now() < deadline && seen < settle_events {
        match connection.try_recv() {
            Some(event) => {
                follow_members(&mut last, "#a", &event);
                seen += usize::from(is_member_event(&event));
            }
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    thread::sleep(Duration::from_millis(100));
    while let Some(event) = connection.try_recv() {
        follow_members(&mut last, "#a", &event);
    }
    last.sort();
    server.join().unwrap();
    last
}

/// The member list is published once per NAMES; JOIN, PART, NICK, MODE and
/// KICK arrive as deltas, a rename keeps the role, and nothing of the stay
/// that ended with our KICK is in the list after rejoining.
#[test]
fn member_changes_arrive_as_deltas_and_a_kick_leaves_nothing_behind() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 me :Welcome\r\n:server 376 me :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #a");
        socket.write_all(b":me!u@h JOIN #a\r\n:server 353 me = #a :@op bob alice me\r\n:server 366 me #a :End of NAMES\r\n:carol!u@h JOIN #a\r\n:op!o@h MODE #a +o bob\r\n:bob!u@h NICK bobby\r\n:op!o@h MODE #a +v alice\r\n:op!o@h MODE #a -o bobby\r\n:alice!u@h PART #a\r\n:op!o@h KICK #a carol :out\r\n:op!o@h KICK #a me :out\r\n:me!u@h JOIN #a\r\n:server 353 me = #a :me dave\r\n:server 366 me #a :End of NAMES\r\n:dave!u@h QUIT :bye\r\nPING :done\r\n").unwrap();
        for line in lines {
            if line.unwrap().starts_with("PONG") {
                break;
            }
        }
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec!["#a".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    /// What the list's follower sees: the events that move it, and each
    /// change a channel activity carries.
    #[derive(Debug, PartialEq)]
    enum Seen {
        Event(Event),
        Change(MemberChange),
    }
    let channel = || "#a".to_owned();
    let nick = |name: &str| name.to_owned();
    let dave_left = Seen::Change(MemberChange::Left {
        nickname: nick("dave"),
    });
    let mut seen = Vec::new();
    while Instant::now() < deadline && !seen.contains(&dave_left) {
        match connection.try_recv() {
            Some(Event::Roster(crate::RosterEvent::Names { channel, mut users })) => {
                users.sort_by_key(|user| user.label().into_owned());
                seen.push(Seen::Event(Event::Roster(crate::RosterEvent::Names {
                    channel,
                    users,
                })));
            }
            Some(
                event @ (Event::Channel(crate::ChannelEvent::Parted { .. })
                | Event::Channel(crate::ChannelEvent::Joined { .. })),
            ) => seen.push(Seen::Event(event)),
            Some(Event::Roster(crate::RosterEvent::ChannelActivity {
                channel: c,
                members,
                ..
            })) => {
                assert!(members.is_empty() || c == "#a", "{c}: {members:?}");
                seen.extend(members.into_iter().map(Seen::Change));
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert_eq!(
        seen,
        [
            Seen::Event(Event::Channel(crate::ChannelEvent::Joined {
                channel: channel()
            })),
            Seen::Event(Event::Roster(crate::RosterEvent::Names {
                channel: channel(),
                users: ["@op", "alice", "bob", "me"].map(member).to_vec(),
            })),
            Seen::Change(MemberChange::Joined {
                nickname: nick("carol")
            }),
            Seen::Change(MemberChange::Role(member("@bob"))),
            Seen::Change(MemberChange::Renamed {
                from: nick("bob"),
                to: nick("bobby")
            }),
            Seen::Change(MemberChange::Role(member("+alice"))),
            Seen::Change(MemberChange::Role(member("bobby"))),
            Seen::Change(MemberChange::Left {
                nickname: nick("alice")
            }),
            Seen::Change(MemberChange::Left {
                nickname: nick("carol")
            }),
            Seen::Event(Event::Channel(crate::ChannelEvent::Parted {
                channel: channel()
            })),
            Seen::Event(Event::Channel(crate::ChannelEvent::Joined {
                channel: channel()
            })),
            Seen::Event(Event::Roster(crate::RosterEvent::Names {
                channel: channel(),
                users: ["dave", "me"].map(member).to_vec()
            })),
            dave_left,
        ]
    );
    connection.disconnect().unwrap();
    server.join().unwrap();
}

#[test]
fn a_kick_after_our_nick_changed_drops_the_old_roster() {
    let last = roster_after_script(
        b":server 353 me = #a :@op bob alice me\r\n:server 366 me #a :End of NAMES\r\n:me!u@h NICK renamed\r\n:op!o@h KICK #a renamed :bye\r\n:renamed!u@h JOIN #a\r\n:server 353 renamed = #a :@op bob alice renamed\r\n:server 366 renamed #a :End of NAMES\r\n:op!o@h MODE #a +o renamed\r\n:op!o@h MODE #a +v bob\r\n",
        3,
    );
    assert_eq!(last, ["+bob", "@op", "@renamed", "alice"]);
}

#[test]
fn a_kick_of_someone_using_our_old_nick_keeps_the_roster() {
    let last = roster_after_script(
        b":me!u@h JOIN #a\r\n:server 353 me = #a :@op bob me\r\n:server 366 me #a :End of NAMES\r\n:me!u@h NICK renamed\r\n:me!x@y JOIN #a\r\n:op!o@h KICK #a me :bye\r\n:op!o@h MODE #a +v bob\r\n",
        2,
    );
    assert_eq!(last, ["+bob", "@op", "renamed"]);
}

/// NAMES for a channel we are not in is ignored (no event, no roster, no
/// republish on QUIT), a repeated NAMES rebuilds the roster so PART, MODE and
/// QUIT reach it, and a second end of MOTD joins nothing (#597).
#[test]
fn unjoined_names_are_ignored_and_a_repeated_names_rebuilds_the_roster() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 me :Welcome\r\n:server 376 me :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #a");
        socket.write_all(b":me!u@h JOIN #a\r\n:server 353 me = #a :@op bob carol x1 me\r\n:server 366 me #a :End of NAMES\r\n:server 353 me = #ghost1 :x1 x2 x3\r\n:server 366 me #ghost1 :End of NAMES\r\n:server 353 me = #a :@op bob carol x1 me\r\n:server 366 me #a :End of NAMES\r\n:server 376 me :End of MOTD\r\n:op!o@h MODE #a +o bob\r\n:carol!u@h PART #a\r\n:x1!u@h QUIT :bye\r\nPING :sync\r\n").unwrap();
        let mut joins = Vec::new();
        for line in lines {
            let line = line.unwrap();
            if line.starts_with("JOIN ") {
                joins.push(line);
            } else if line == "PONG sync" || line == "PONG :sync" {
                break;
            }
        }
        joins
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec!["#a".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let joins = loop {
        if server.is_finished() || Instant::now() >= deadline {
            break server.join().unwrap();
        }
        thread::sleep(Duration::from_millis(5));
    };
    assert!(joins.is_empty(), "joined again: {joins:?}");
    thread::sleep(Duration::from_millis(100));
    let mut last = Vec::new();
    let mut snapshots = 0;
    while let Some(event) = connection.try_recv() {
        if is_member_event(&event)
            && let Event::Roster(
                crate::RosterEvent::Names { channel, .. }
                | crate::RosterEvent::ChannelActivity { channel, .. },
            ) = &event
        {
            assert_eq!(channel, "#a", "roster published for an unjoined channel");
        }
        snapshots += usize::from(matches!(
            event,
            Event::Roster(crate::RosterEvent::Names { .. })
        ));
        follow_members(&mut last, "#a", &event);
    }
    // One snapshot per end of NAMES of the joined channel, none for #ghost1.
    assert_eq!(snapshots, 2);
    last.sort();
    assert_eq!(last, ["@bob", "@op", "me"]);
}

/// A KICK of us is recognised under the connection's casemapping, whatever
/// case the server spells our nickname in.
fn own_kick_with_spelling(casemapping: &str, nick: &str, kicked: &str) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let welcome = format!(
        ":server 001 {nick} :Welcome\r\n:server 005 {nick} CASEMAPPING={casemapping} :are supported\r\n:server 376 {nick} :End of MOTD\r\n"
    );
    let script = format!(
        ":{nick}!u@h JOIN #c\r\n:server 324 {nick} #c +n\r\n:op!o@h KICK #c {kicked} :bye\r\n:server 324 {nick} #c +m\r\n"
    );
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap()).lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket.write_all(welcome.as_bytes()).unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #c");
        socket.write_all(script.as_bytes()).unwrap();
        // Keep the socket open until the client has read everything.
        let _ = lines.next();
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), nick.into(), vec!["#c".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let mut modes = Vec::new();
    let mut kicked_own = None;
    let mut parted = false;
    let mut kicked_at: Option<Instant> = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    // Linger after the kick to see whether later lines are still tracked.
    while Instant::now() < deadline
        && kicked_at.is_none_or(|at| at.elapsed() < Duration::from_millis(300))
    {
        match connection.try_recv() {
            Some(Event::Channel(crate::ChannelEvent::ChannelModes { label, .. })) => {
                modes.push(label)
            }
            Some(Event::Roster(crate::RosterEvent::ChannelActivity {
                kind: ChannelActivityKind::Kicked { own, .. },
                ..
            })) => {
                kicked_own = Some(own);
                kicked_at = Some(Instant::now());
            }
            Some(Event::Channel(crate::ChannelEvent::Parted { .. })) => parted = true,
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert_eq!(kicked_own, Some(true));
    assert!(parted);
    // The 324 after the kick finds no tracked channel.
    assert_eq!(modes, ["+n"]);
    drop(connection);
    server.join().unwrap();
}

#[test]
fn a_kick_of_us_spelled_in_another_rfc1459_case_is_ours() {
    own_kick_with_spelling("rfc1459", "nick[1]", "nick{1}");
}

#[test]
fn rejoining_after_a_kick_spelled_in_another_rfc1459_case_starts_a_fresh_roster() {
    let last = roster_after_script_as(
        "nick[1]",
        b":server 353 nick[1] = #a :@op bob nick[1]\r\n:server 366 nick[1] #a :End of NAMES\r\n:op!o@h KICK #a nick{1} :bye\r\n:nick[1]!u@h JOIN #a\r\n:server 353 nick[1] = #a :charlie nick[1]\r\n:server 366 nick[1] #a :End of NAMES\r\n",
        3,
    );
    assert_eq!(last, ["charlie", "nick[1]"]);
}

#[test]
fn a_kick_of_us_spelled_in_another_ascii_case_is_ours() {
    own_kick_with_spelling("ascii", "Alice", "alice");
}

#[test]
fn kicks_and_refused_joins_reach_the_channel_log() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n:server 353 alice = #test :@alice bob carol\r\n:server 366 alice #test :End of NAMES\r\n:op!u@h KICK #test bob :spam\r\n:op!u@h KICK #test alice :bye\r\n:server 474 alice #test :Cannot join channel (+b)\r\n").unwrap();
    });
    let mut config =
        ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["#test".into()]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut kinds = Vec::new();
    while Instant::now() < deadline && kinds.len() < 3 {
        match connection.try_recv() {
            Some(Event::Roster(crate::RosterEvent::ChannelActivity {
                actor,
                kind,
                channel,
                ..
            })) if kind.is_alert() => kinds.push((channel, actor, kind)),
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert_eq!(
        kinds,
        [
            (
                "#test".to_owned(),
                "op".to_owned(),
                ChannelActivityKind::Kicked {
                    target: "bob".into(),
                    reason: Some("spam".into()),
                    own: false,
                },
            ),
            (
                "#test".to_owned(),
                "op".to_owned(),
                ChannelActivityKind::Kicked {
                    target: "alice".into(),
                    reason: Some("bye".into()),
                    own: true,
                },
            ),
            (
                "#test".to_owned(),
                "server".to_owned(),
                ChannelActivityKind::JoinFailed {
                    banned: true,
                    bad_key: false,
                    reason: "Cannot join channel (+b)".into(),
                },
            ),
        ]
    );
    server.join().unwrap();
}

#[test]
fn local_server_registration_join_receive_and_send() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut line = String::new();
        let mut registration = Vec::new();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            registration.push(line.trim_end().to_owned());
            if line.starts_with("USER ") {
                break;
            }
        }
        // Without credentials there is no PASS, and USER carries the
        // configured username rather than the nickname.
        assert!(!registration.iter().any(|line| line.starts_with("PASS")));
        assert!(registration.contains(&"NICK alice".to_owned()));
        assert!(
            registration.last().unwrap().starts_with("USER ident1 0 * "),
            "{registration:?}"
        );
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            if line.starts_with("JOIN #test") {
                break;
            }
        }
        socket.write_all(b"PING :ping-token\r\n").unwrap();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            if line.starts_with("PONG ") {
                assert_eq!(line.trim_end(), "PONG ping-token");
                break;
            }
        }
        socket.write_all(
                b":alice!u@h JOIN #test\r\n:alice!u@h JOIN #other\r\n:server 353 alice = #other :alice\r\n:server 366 alice #other :End of NAMES\r\n:alice!u@h PRIVMSG #test :hello\r\n:server 353 alice = #test :@alice  bob \r\n:server 366 alice #test :End of NAMES\r\n:charlie!u@h JOIN #test\r\n:alice!u@h MODE #test +o charlie\r\n:bob!u@h PART #test\r\n:charlie!u@h NICK dave\r\n:dave!u@h QUIT :bye\r\n"
            ).unwrap();
        let mut outgoing = Vec::new();
        while outgoing.len() < 7 {
            line.clear();
            lines.read_line(&mut line).unwrap();
            if line.starts_with("PRIVMSG ")
                || line.starts_with("NOTICE ")
                || line.starts_with("WHOIS ")
                || line.starts_with("INVITE ")
                || (line.starts_with("MODE ") && !is_mode_query(&line))
            {
                outgoing.push(line.trim_end().to_owned());
            }
        }
        outgoing
    });

    let mut config = ConnectionConfig::tls(
        "127.0.0.1".into(),
        "alice".into(),
        vec!["#test".into(), "#other".into()],
    );
    config.username = "ident1".into();
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    // The transcript is checked after registration too.
    connection.set_transcript(true);
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen_registered = false;
    let mut seen_joined = false;
    let mut seen_message = false;
    let mut seen_names = false;
    let mut seen_roster_updated = false;
    let mut seen_nick_update = false;
    let mut seen_quit_update = false;
    let mut activities = Vec::new();
    let mut people = Vec::new();
    let mut rosters = Vec::new();
    let mut roster = Vec::new();
    let mut snapshots: Vec<String> = Vec::new();
    let mut transcript = Vec::new();
    while Instant::now() < deadline
        && !(seen_registered
            && seen_joined
            && seen_message
            && seen_names
            && seen_roster_updated
            && seen_nick_update
            && seen_quit_update)
    {
        if let Some(event) = connection.try_recv() {
            match event {
                Event::Connection(crate::ConnectionEvent::Registered { nickname }) => {
                    seen_registered = nickname == "alice"
                }
                Event::Channel(crate::ChannelEvent::Joined { channel }) => {
                    seen_joined |= channel == "#test"
                }
                Event::Message(crate::MessageEvent::ChannelMessage {
                    channel,
                    sender,
                    text,
                    ..
                }) => {
                    seen_message = channel == "#test" && sender == "alice" && text == "hello";
                }
                event if is_member_event(&event) => {
                    if let Event::Roster(crate::RosterEvent::Names { channel, users }) = &event {
                        // Extra spaces in NAMES must not become members.
                        assert!(
                            users.iter().all(|user| !user.nickname.is_empty()),
                            "empty roster entry in {users:?}"
                        );
                        // The snapshot comes once per end of NAMES.
                        assert!(
                            !snapshots.contains(channel),
                            "{channel} published twice: {snapshots:?}"
                        );
                        snapshots.push(channel.clone());
                    }
                    // charlie only ever joins #test, so its NICK and QUIT
                    // must not change #other.
                    if let Event::Roster(crate::RosterEvent::ChannelActivity {
                        channel,
                        actor,
                        kind,
                        ..
                    }) = &event
                    {
                        assert_eq!(channel, "#test", "#other changed for an unrelated user");
                        activities.push((actor.clone(), kind.clone()));
                    }
                    follow_members(&mut roster, "#test", &event);
                    rosters.push(roster.clone());
                    let users = &roster;
                    seen_names |=
                        users.contains(&"@alice".to_owned()) && users.contains(&"bob".to_owned());
                    seen_roster_updated |= users.contains(&"@alice".to_owned())
                        && users.contains(&"@charlie".to_owned())
                        && !users.contains(&"bob".to_owned());
                    seen_nick_update |= users.contains(&"@dave".to_owned())
                        && !users.contains(&"@charlie".to_owned());
                    seen_quit_update |= *users == ["@alice"];
                }
                Event::Roster(crate::RosterEvent::ChannelActivity {
                    channel,
                    actor,
                    kind,
                    ..
                }) if channel == "#test" => activities.push((actor, kind)),
                Event::Roster(crate::RosterEvent::ChannelActivity {
                    channel,
                    actor,
                    kind: ChannelActivityKind::Quit { .. },
                    ..
                }) => panic!("{actor} quit shown in {channel} without being a member"),
                Event::Diagnostic(crate::DiagnosticEvent::Wire {
                    direction, line, ..
                }) => transcript.push((direction, line)),
                Event::Connection(crate::ConnectionEvent::Disconnected(reason)) => {
                    panic!("unexpected disconnect: {reason}")
                }
                event @ (Event::Roster(crate::RosterEvent::UserNickChanged { .. })
                | Event::Roster(crate::RosterEvent::UserQuit { .. })) => people.push(event),
                _ => {}
            }
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }
    // Other users' renames and quits, once each, for private
    // conversations.
    assert_eq!(
        people,
        [
            Event::Roster(crate::RosterEvent::UserNickChanged {
                from: "charlie".into(),
                to: "dave".into()
            }),
            Event::Roster(crate::RosterEvent::UserQuit {
                nickname: "dave".into(),
                reason: Some("bye".into())
            }),
        ]
    );
    assert!(
        seen_registered
            && seen_joined
            && seen_message
            && seen_names
            && seen_roster_updated
            && seen_nick_update
            && seen_quit_update,
        "rosters: {rosters:?}"
    );
    for expected in [
        (
            "alice",
            ChannelActivityKind::Joined {
                mask: Some("u@h".into()),
            },
        ),
        (
            "charlie",
            ChannelActivityKind::Joined {
                mask: Some("u@h".into()),
            },
        ),
        (
            "alice",
            ChannelActivityKind::ModeChanged {
                modes: "+o charlie".into(),
                privileges: vec![PrivilegeChange {
                    granted: true,
                    mode: 'o',
                    target: "charlie".into(),
                }],
            },
        ),
        ("bob", ChannelActivityKind::Left { reason: None }),
        (
            "charlie",
            ChannelActivityKind::NickChanged { to: "dave".into() },
        ),
        (
            "dave",
            ChannelActivityKind::Quit {
                reason: Some("bye".into()),
            },
        ),
    ] {
        assert!(
            activities
                .iter()
                .any(|(actor, kind)| actor == expected.0 && kind == &expected.1),
            "missing {expected:?}: {activities:?}"
        );
    }
    connection.send_message("#test", "outgoing", false).unwrap();
    connection.send_message("#test", "notice", true).unwrap();
    connection
        .send_private_message("charlie", "hello", false)
        .unwrap();
    connection
        .send_member_command("charlie", MemberCommand::Whois)
        .unwrap();
    connection
        .send_member_command(
            "charlie",
            MemberCommand::Invite {
                channel: "#other".into(),
            },
        )
        .unwrap();
    connection
        .send_member_command(
            "charlie",
            MemberCommand::GiveOp {
                channel: "#test".into(),
            },
        )
        .unwrap();
    connection
        .send_member_command(
            "charlie",
            MemberCommand::Deop {
                channel: "#test".into(),
            },
        )
        .unwrap();
    let outgoing = server.join().unwrap();
    for expected in [
        "PRIVMSG charlie hello",
        "WHOIS charlie",
        "INVITE charlie #other",
        "MODE #test +o charlie",
        "MODE #test -o charlie",
    ] {
        assert!(
            outgoing.iter().any(|line| line == expected),
            "missing {expected}: {outgoing:?}"
        );
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && !transcript.iter().any(|(direction, line)| {
            *direction == WireDirection::Sent && line == "NOTICE #test notice"
        })
    {
        if let Some(Event::Diagnostic(crate::DiagnosticEvent::Wire {
            direction, line, ..
        })) = connection.try_recv()
        {
            transcript.push((direction, line));
        } else {
            thread::sleep(Duration::from_millis(10));
        }
    }
    for (direction, expected) in [
        (WireDirection::Sent, "CAP END"),
        (WireDirection::Sent, "JOIN #test"),
        (WireDirection::Received, "PING ping-token"),
        (WireDirection::Sent, "PONG ping-token"),
        (WireDirection::Sent, "PRIVMSG #test outgoing"),
        (WireDirection::Sent, "NOTICE #test notice"),
    ] {
        assert!(
            transcript
                .iter()
                .any(|(actual_direction, line)| *actual_direction == direction && line == expected),
            "missing {direction:?} {expected}: {transcript:?}"
        );
    }
    assert!(
        transcript.iter().any(|(direction, line)| {
            *direction == WireDirection::Received
                && line.starts_with(":alice!u@h PRIVMSG #test")
                && line.ends_with("hello")
        }),
        "{transcript:?}"
    );
    assert!(
        outgoing.contains(&"PRIVMSG #test outgoing".to_owned()),
        "{outgoing:?}"
    );
    assert!(
        outgoing.contains(&"NOTICE #test notice".to_owned()),
        "{outgoing:?}"
    );
}

#[test]
fn disconnect_during_tls_handshake_ends_immediately() {
    // The listener accepts but never answers the TLS ClientHello, so the
    // worker would otherwise wait for the full transport timeout.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || listener.accept().map(|(socket, _)| socket));

    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    let mut connection = Connection::connect(config).unwrap();
    let _socket = server.join().unwrap().unwrap();
    connection.disconnect().unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut reason = None;
    while Instant::now() < deadline && reason.is_none() {
        match connection.try_recv() {
            Some(Event::Connection(crate::ConnectionEvent::Closed(detail))) => {
                reason = Some(detail)
            }
            Some(Event::Connection(
                end
                @ (crate::ConnectionEvent::Disconnected(_) | crate::ConnectionEvent::Refused(_)),
            )) => panic!("not a user disconnect: {end:?}"),
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert_eq!(reason.as_deref(), Some(USER_DISCONNECT));
}

#[test]
fn plaintext_server_password_requires_opt_in_and_sasl_still_requires_tls() {
    let mut config = ConnectionConfig::tls("irc.example.org".into(), "alice".into(), vec![]);
    config.use_tls = false;
    config.server_password = Some("user/network:secret".into());
    assert!(config.validate().is_err());
    config.allow_plaintext_pass = true;
    config.validate().unwrap();
    for mechanism in [
        SaslMechanism::Plain,
        SaslMechanism::ScramSha1,
        SaslMechanism::ScramSha256,
        SaslMechanism::ScramSha512,
        SaslMechanism::EcdsaNist256pChallenge,
    ] {
        config.use_tls = false;
        config.sasl = Some(SaslCredentials {
            mechanism,
            username: "account".into(),
            password: "secret".into(),
        });
        assert!(config.validate().is_err(), "{mechanism:?} without TLS");
        config.use_tls = true;
        config.validate().unwrap();
    }
}

#[test]
fn opted_in_plaintext_connection_sends_server_password() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut received = Vec::new();
        let mut line = String::new();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            received.push(line.trim_end().to_owned());
            if line.starts_with("USER ") {
                break;
            }
        }
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        received
    });

    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false;
    config.server_password = Some("alice/net:secret".into());
    config.allow_plaintext_pass = true;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut registered = false;
    while Instant::now() < deadline && !registered {
        match connection.try_recv() {
            Some(Event::Connection(crate::ConnectionEvent::Registered { .. })) => registered = true,
            Some(Event::Connection(
                end
                @ (crate::ConnectionEvent::Disconnected(_) | crate::ConnectionEvent::Refused(_)),
            )) => panic!("unexpected disconnect: {end:?}"),
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(registered, "client did not register");
    let received = server.join().unwrap();
    assert!(
        received.contains(&"PASS alice/net:secret".to_owned()),
        "{received:?}"
    );
}

#[test]
fn the_quit_message_defaults_and_is_validated() {
    let mut config = ConnectionConfig::tls("irc.example.org".into(), "alice".into(), vec![]);
    assert_eq!(config.wire_quit_message(), "Leaving CayenChat");
    config.quit_message = "   ".into();
    assert_eq!(config.wire_quit_message(), "Leaving CayenChat");
    config.quit_message = " Gone fishing ".into();
    assert_eq!(config.wire_quit_message(), "Gone fishing");
    config.validate().unwrap();
    config.quit_message = "two\nlines".into();
    assert!(config.validate().is_err());
    config.quit_message = "a\0b".into();
    assert!(config.validate().is_err());
    config.quit_message = "x".repeat(600);
    assert!(config.validate().is_err());
    config.quit_message = "さよなら".into();
    config.encoding = "iso-8859-1".into();
    assert!(config.validate().is_err());
    config.encoding = "shift_jis".into();
    config.validate().unwrap();
}

/// Connects to a local server, disconnects, and returns the raw `QUIT`
/// line the server received (without its line ending).
fn quit_line_sent_with(configure: impl FnOnce(&mut ConnectionConfig)) -> Vec<u8> {
    quit_line_after(configure, |connection| connection.disconnect().unwrap())
}

/// The QUIT line a server receives after `end` ends a registered
/// connection and the worker has finished.
fn quit_line_after(
    configure: impl FnOnce(&mut ConnectionConfig),
    end: impl FnOnce(&mut Connection),
) -> Vec<u8> {
    quit_line_after_flood(configure, end, 0, Duration::ZERO)
}

/// As [`quit_line_after`], with the server sending `flood` NOTICE lines
/// after registering that nobody drains from the connection, and not
/// reading anything from the client for `read_delay` after that.
fn quit_line_after_flood(
    configure: impl FnOnce(&mut ConnectionConfig),
    end: impl FnOnce(&mut Connection),
    flood: usize,
    read_delay: Duration,
) -> Vec<u8> {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut line = Vec::new();
        loop {
            line.clear();
            lines.read_until(b'\n', &mut line).unwrap();
            if line.starts_with(b"USER ") {
                break;
            }
        }
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        for index in 0..flood {
            socket
                .write_all(format!(":server NOTICE alice :flood {index}\r\n").as_bytes())
                .unwrap();
        }
        thread::sleep(read_delay);
        loop {
            line.clear();
            lines.read_until(b'\n', &mut line).unwrap();
            if line.starts_with(b"QUIT ") {
                while line
                    .last()
                    .is_some_and(|byte| matches!(byte, b'\r' | b'\n'))
                {
                    line.pop();
                }
                // Like an IRC server: more lines, ERROR, then it closes. A client
                // that drops the socket with these unread sends RST, which shows
                // here as an error instead of a clean end.
                for index in 0..100 {
                    let _ = socket
                        .write_all(format!(":server NOTICE alice :late {index}\r\n").as_bytes());
                }
                let _ = socket.write_all(b"ERROR :Closing Link: alice (Quit)\r\n");
                let reset = "client reset the connection instead of closing it";
                socket.shutdown(std::net::Shutdown::Write).expect(reset);
                let mut rest = Vec::new();
                std::io::Read::read_to_end(&mut lines, &mut rest).expect(reset);
                return line;
            }
        }
    });

    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false;
    configure(&mut config);
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut registered = false;
    while Instant::now() < deadline {
        if let Some(Event::Connection(crate::ConnectionEvent::Registered { .. })) =
            connection.try_recv()
        {
            registered = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(registered, "client did not register");
    end(&mut connection);
    assert!(connection.wait_closed(Duration::from_secs(5)));
    server.join().unwrap()
}

#[test]
fn the_quit_command_sends_the_default_or_the_given_reason() {
    let line = quit_line_after(
        |config| config.quit_message = "Back soon".into(),
        |connection| connection.send_command("/quit", None).unwrap(),
    );
    assert_eq!(line, b"QUIT :Back soon".to_vec());
    let line = quit_line_after(
        |_| {},
        |connection| connection.send_command("/QUIT :Bye now", None).unwrap(),
    );
    assert_eq!(line, b"QUIT :Bye now".to_vec());
}

#[test]
fn shutdown_sends_quit_while_the_event_queue_is_full() {
    // More lines than EVENT_CAPACITY, and the test never drains them.
    let line = quit_line_after_flood(
        |_| {},
        |connection| {
            thread::sleep(Duration::from_millis(500));
            connection.shutdown();
            // The same deadline the application waits for on exit.
            assert!(connection.wait_closed(QUIT_WAIT));
        },
        EVENT_CAPACITY * 4,
        Duration::ZERO,
    );
    assert_eq!(line, b"QUIT :Leaving CayenChat".to_vec());
}

#[test]
fn shutdown_writes_quit_behind_a_send_backlog_while_lines_arrive() {
    // The server reads nothing for a while, so the socket fills up and
    // the writer stalls with QUIT queued behind the messages.
    let text = "x".repeat(400);
    let line = quit_line_after_flood(
        |_| {},
        |connection| {
            let stop = Instant::now() + Duration::from_secs(3);
            let mut queued = 0;
            while queued < 20_000 && Instant::now() < stop {
                while connection.try_recv().is_some() {}
                match connection.send_message("#test", &text, false) {
                    Ok(()) => queued += 1,
                    Err(_) => thread::sleep(Duration::from_millis(1)),
                }
            }
            // The irc queue holds at most 1024 messages or 1 MiB (#678), so
            // a stalled socket ends the flood with refused sends; QUIT is
            // still admitted behind the backlog.
            assert!(queued > 500, "only {queued} messages were queued");
            connection.shutdown();
            // The server reads QUIT and the worker ends within the time
            // the application waits on exit.
            assert!(connection.wait_closed(QUIT_WAIT));
        },
        EVENT_CAPACITY * 4,
        Duration::from_millis(800),
    );
    assert_eq!(line, b"QUIT :Leaving CayenChat".to_vec());
}

#[test]
fn disconnect_flushes_quit_to_server() {
    assert_eq!(
        quit_line_sent_with(|_| {}),
        b"QUIT :Leaving CayenChat".to_vec()
    );
}

#[test]
fn disconnect_sends_the_configured_quit_message() {
    let line = quit_line_sent_with(|config| config.quit_message = " Back soon ".into());
    assert_eq!(line, b"QUIT :Back soon".to_vec());
    // Blank keeps the default.
    let line = quit_line_sent_with(|config| config.quit_message = "  ".into());
    assert_eq!(line, b"QUIT :Leaving CayenChat".to_vec());
}

#[test]
fn disconnect_reports_the_quit_reason_that_was_sent() {
    for (configured, shown) in [(" Back soon ", "Back soon"), ("  ", "Leaving CayenChat")] {
        let mut closed = None;
        quit_line_after(
            |config| config.quit_message = configured.into(),
            |connection| {
                connection.disconnect().unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline && closed.is_none() {
                    match connection.try_recv() {
                        Some(Event::Connection(crate::ConnectionEvent::Closed(detail))) => {
                            closed = Some(detail)
                        }
                        Some(_) => {}
                        None => thread::sleep(Duration::from_millis(10)),
                    }
                }
            },
        );
        assert_eq!(closed.as_deref(), Some(shown));
    }
}

#[test]
fn sleep_sends_the_sleep_message_and_closes_within_the_limit() {
    let started = Instant::now();
    let line = quit_line_after(
        |config| {
            config.quit_message = "Bye".into();
            config.sleep_quit_message = " Sleeping ".into();
        },
        |connection| connection.sleep("Sleeping"),
    );
    assert_eq!(line, b"QUIT Sleeping".to_vec());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_silent_server_does_not_hold_a_sleep_quit_past_the_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        let mut line = String::new();
        while !line.starts_with("USER ") {
            line.clear();
            lines.read_line(&mut line).unwrap();
        }
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        // Reads QUIT but never closes.
        while !line.starts_with("QUIT ") {
            line.clear();
            lines.read_line(&mut line).unwrap();
        }
        wait.recv_timeout(Duration::from_secs(10)).ok();
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "not registered");
        if let Some(Event::Connection(crate::ConnectionEvent::Registered { .. })) =
            connection.try_recv()
        {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let started = Instant::now();
    connection.sleep("Zzz");
    assert!(connection.wait_closed(Duration::from_secs(3)));
    assert!(started.elapsed() < Duration::from_millis(1800));
    let mut closed = None;
    while let Some(event) = connection.try_recv() {
        if let Event::Connection(crate::ConnectionEvent::Closed(reason)) = event {
            closed = Some(reason);
        }
    }
    assert_eq!(closed.as_deref(), Some("Disconnected before sleep."));
    done.send(()).unwrap();
    server.join().unwrap();
}

#[test]
fn the_sleep_quit_message_falls_back_and_is_validated() {
    let mut config = ConnectionConfig::tls("irc.example.org".into(), "alice".into(), vec![]);
    assert_eq!(config.wire_sleep_quit_message(), "Leaving CayenChat");
    config.quit_message = "Bye".into();
    config.sleep_quit_message = "  ".into();
    assert_eq!(config.wire_sleep_quit_message(), "Bye");
    config.sleep_quit_message = " Zzz ".into();
    assert_eq!(config.wire_sleep_quit_message(), "Zzz");
    config.validate().unwrap();
    config.sleep_quit_message = "two\nlines".into();
    assert!(config.validate().is_err());
    config.sleep_quit_message = "a\0b".into();
    assert!(config.validate().is_err());
    config.sleep_quit_message = "x".repeat(600);
    assert!(config.validate().is_err());
}

#[test]
fn the_quit_message_follows_the_connection_encoding() {
    let line = quit_line_sent_with(|config| {
        config.encoding = "ISO-2022-JP".into();
        config.quit_message = "さよなら".into();
    });
    // The whole line goes through the codec; a message without spaces
    // needs no leading colon.
    let mut want = encode_strict("QUIT さよなら\r\n", "ISO-2022-JP")
        .unwrap()
        .into_owned();
    assert!(want.contains(&0x1b), "ISO-2022-JP uses escape sequences");
    want.truncate(want.len() - 2);
    assert_eq!(line, want);
}

#[test]
fn the_part_message_is_validated_independently_of_quit() {
    let mut config = ConnectionConfig::tls("irc.example.org".into(), "alice".into(), vec![]);
    config.validate().unwrap();
    assert_eq!(config.wire_part_message(), None);
    config.part_message = "   ".into();
    assert_eq!(config.wire_part_message(), None);
    config.part_message = " またね ".into();
    assert_eq!(config.wire_part_message().as_deref(), Some("またね"));
    config.validate().unwrap();
    config.encoding = "iso-8859-1".into();
    assert!(config.validate().is_err());
    config.encoding = "UTF-8".into();
    config.part_message = "two\nlines".into();
    assert!(config.validate().is_err());
    config.part_message = "a\0b".into();
    assert!(config.validate().is_err());
    config.part_message = "x".repeat(600);
    assert!(config.validate().is_err());
    // A bad PART message does not touch QUIT, and the reverse.
    config.part_message = String::new();
    config.quit_message = "Bye".into();
    config.validate().unwrap();
    assert_eq!(config.wire_quit_message(), "Bye");
}

#[test]
fn the_default_part_reason_applies_only_without_an_explicit_one() {
    let wire = |line: &str, default: Option<&str>| {
        let outgoing = parse_slash_command(line, Some("#example")).unwrap();
        match with_default_part_reason(outgoing, default) {
            Outgoing::Raw(message) => message.to_string().trim_end().to_owned(),
            other => panic!("expected raw command: {other:?}"),
        }
    };
    assert_eq!(wire("/part", Some("またね")), "PART #example またね");
    assert_eq!(
        wire("/part #example", Some("またね")),
        "PART #example またね"
    );
    assert_eq!(wire("/part #example :", Some("bye")), "PART #example bye");
    assert_eq!(
        wire("/part #example :休憩", Some("またね")),
        "PART #example 休憩"
    );
    assert_eq!(wire("/part #example", None), "PART #example");
    assert_eq!(wire("/topic hello", Some("またね")), "TOPIC #example hello");
}

#[test]
fn the_quit_line_may_use_the_whole_512_bytes() {
    // "QUIT :" is 6 bytes and CRLF 2, leaving 504 for the message.
    let mut config = ConnectionConfig::tls("irc.example.org".into(), "alice".into(), vec![]);
    config.quit_message = "x".repeat(504);
    config.validate().unwrap();
    config.quit_message = "x".repeat(505);
    assert!(config.validate().is_err());
}

#[test]
fn sasl_plain_waits_for_success_before_ending_cap_negotiation() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let read = |reader: &mut BufReader<std::net::TcpStream>| {
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if !line.starts_with("PING ") && !is_mode_query(&line) {
                    break line.trim_end().to_owned();
                }
            }
        };
        let initial = (0..4).map(|_| read(&mut lines)).collect::<Vec<_>>();
        assert!(initial.contains(&"CAP LS 302".to_owned()), "{initial:?}");
        assert!(
            initial.contains(&"PASS server-secret".to_owned()),
            "{initial:?}"
        );
        assert!(initial.contains(&"NICK alice".to_owned()), "{initial:?}");
        assert!(
            initial.iter().any(|line| line.starts_with("USER alice ")),
            "{initial:?}"
        );
        socket
            .write_all(b":server CAP alice LS :sasl=PLAIN,EXTERNAL\r\n")
            .unwrap();
        assert_eq!(read(&mut lines), "CAP REQ sasl");
        socket
            .write_all(b":server CAP alice ACK :sasl\r\n")
            .unwrap();
        assert_eq!(read(&mut lines), "AUTHENTICATE PLAIN");
        socket.write_all(b"AUTHENTICATE +\r\n").unwrap();
        let expected = base64::engine::general_purpose::STANDARD.encode(b"\0account\0secret");
        assert_eq!(read(&mut lines), format!("AUTHENTICATE {expected}"));
        socket
            .write_all(b":server 903 alice :SASL authentication successful\r\n")
            .unwrap();
        assert_eq!(read(&mut lines), "CAP END");
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        assert_eq!(read(&mut lines), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n").unwrap();
        assert_eq!(read(&mut lines), "QUIT :Leaving CayenChat");
    });

    let mut config =
        ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["#test".into()]);
    config.port = port;
    // This local fixture exercises the SASL protocol without a certificate. The public
    // constructor rejects this combination; production credentials require TLS.
    config.use_tls = false;
    config.server_password = Some("server-secret".into());
    config.sasl = Some(SaslCredentials {
        mechanism: Default::default(),
        username: "account".into(),
        password: "secret".into(),
    });
    let (command_tx, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut registered = false;
    let mut joined = false;
    let mut transcript = Vec::new();
    while Instant::now() < deadline && !(registered && joined) {
        match event_rx.try_recv() {
            Ok(Event::Connection(crate::ConnectionEvent::Registered { nickname })) => {
                registered = nickname == "alice"
            }
            Ok(Event::Channel(crate::ChannelEvent::Joined { channel })) => {
                joined = channel == "#test"
            }
            Ok(Event::Diagnostic(crate::DiagnosticEvent::Wire {
                direction, line, ..
            })) => transcript.push((direction, line)),
            Ok(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("unexpected disconnect: {reason}")
            }
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(registered && joined);
    for (direction, expected) in [
        (WireDirection::Sent, "CAP LS 302"),
        (WireDirection::Sent, "PASS [redacted]"),
        (
            WireDirection::Received,
            ":server CAP alice LS sasl=PLAIN,EXTERNAL",
        ),
        (WireDirection::Sent, "CAP REQ sasl"),
        (WireDirection::Sent, "AUTHENTICATE PLAIN"),
        (WireDirection::Received, "AUTHENTICATE +"),
        (WireDirection::Sent, "AUTHENTICATE [redacted]"),
        (WireDirection::Sent, "CAP END"),
        (WireDirection::Sent, "JOIN #test"),
    ] {
        assert!(
            transcript
                .iter()
                .any(|(actual_direction, line)| *actual_direction == direction && line == expected),
            "missing {direction:?} {expected}: {transcript:?}"
        );
    }
    assert!(!format!("{transcript:?}").contains("server-secret"));
    assert!(!format!("{transcript:?}").contains("account"));
    assert!(!format!("{transcript:?}").contains("secret"));
    command_tx.try_send(Outgoing::Quit).unwrap();
    server.join().unwrap();
    worker.join().unwrap();
}

#[test]
fn sasl_failure_stops_registration() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut line = String::new();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            if line.starts_with("USER ") {
                break;
            }
        }
        socket
            .write_all(b":server CAP alice LS :sasl=PLAIN\r\n")
            .unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), "CAP REQ sasl");
        socket
            .write_all(b":server CAP alice ACK :sasl\r\n")
            .unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), "AUTHENTICATE PLAIN");
        socket.write_all(b"AUTHENTICATE +\r\n").unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        assert!(line.starts_with("AUTHENTICATE "));
        socket
            .write_all(b":server 904 alice :Authentication failed\r\n")
            .unwrap();
    });

    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false; // The private worker is tested without a certificate.
    config.sasl = Some(SaslCredentials {
        mechanism: Default::default(),
        username: "account".into(),
        password: "wrong".into(),
    });
    let (_commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut failure = None;
    while Instant::now() < deadline {
        match event_rx.try_recv() {
            Ok(Event::Connection(crate::ConnectionEvent::Refused(reason))) => {
                failure = Some(reason);
                break;
            }
            Ok(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("retryable SASL failure: {reason}")
            }
            Ok(Event::Connection(crate::ConnectionEvent::Registered { .. })) => {
                panic!("registered after SASL failure")
            }
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert_eq!(failure, Some(crate::ConnectionRefusal::SaslFailed));
    server.join().unwrap();
    worker.join().unwrap();
}

#[test]
fn welcome_before_sasl_success_stops_registration() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut line = String::new();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            if line.starts_with("USER ") {
                break;
            }
        }
        socket
            .write_all(b":server CAP alice LS :sasl=PLAIN\r\n")
            .unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), "CAP REQ sasl");
        socket
            .write_all(b":server CAP alice ACK :sasl\r\n")
            .unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), "AUTHENTICATE PLAIN");
        socket.write_all(b"AUTHENTICATE +\r\n").unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        assert!(line.starts_with("AUTHENTICATE "));
        socket.write_all(b":server 001 alice :Welcome\r\n").unwrap();
        line.clear();
        assert_eq!(lines.read_line(&mut line).unwrap(), 0);
    });

    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false; // The private worker is tested without a certificate.
    config.sasl = Some(SaslCredentials {
        mechanism: Default::default(),
        username: "account".into(),
        password: "secret".into(),
    });
    let (_commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut failure = None;
    while Instant::now() < deadline {
        match event_rx.try_recv() {
            Ok(Event::Connection(crate::ConnectionEvent::Refused(reason))) => {
                failure = Some(reason);
                break;
            }
            Ok(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("retryable SASL refusal: {reason}")
            }
            Ok(Event::Connection(crate::ConnectionEvent::Registered { .. })) => {
                panic!("registered before SASL success")
            }
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert_eq!(
        failure,
        Some("SASL authentication did not complete before registration.".into())
    );
    server.join().unwrap();
    worker.join().unwrap();
}

#[test]
fn password_mismatch_is_refused_instead_of_retryable() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut line = String::new();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            if line.starts_with("USER ") {
                break;
            }
        }
        socket
            .write_all(b":server 464 alice :Password incorrect\r\nERROR :Closing link\r\n")
            .unwrap();
    });

    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false; // The private worker is tested without a certificate.
    config.server_password = Some("wrong".into());
    let (_commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut failure = None;
    while Instant::now() < deadline {
        match event_rx.try_recv() {
            Ok(Event::Connection(crate::ConnectionEvent::Refused(reason))) => {
                failure = Some(reason);
                break;
            }
            Ok(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("retryable 464: {reason}")
            }
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert_eq!(failure, Some(crate::ConnectionRefusal::ServerPassword));
    server.join().unwrap();
    worker.join().unwrap();
}

#[test]
fn nickname_in_use_waits_for_another_nickname() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut line = String::new();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            if line.starts_with("USER ") {
                break;
            }
        }
        socket
            .write_all(b":server 433 * alice :Nickname is already in use\r\n")
            .unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), "NICK alice_");
        socket
            .write_all(b":server 001 alice_ :Welcome\r\n")
            .unwrap();
        line.clear();
        let _ = lines.read_line(&mut line);
    });

    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false; // The private worker is tested without a certificate.
    let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    config.nick_collision = NickCollision::Dialog;
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut rejected = None;
    let mut registered = None;
    while Instant::now() < deadline && registered.is_none() {
        match event_rx.try_recv() {
            Ok(Event::Connection(crate::ConnectionEvent::NicknameRejected { nickname })) => {
                rejected = Some(nickname);
                commands
                    .try_send(checked_command(IrcCommand::NICK("alice_".into())).unwrap())
                    .unwrap();
            }
            Ok(Event::Connection(crate::ConnectionEvent::Registered { nickname })) => {
                registered = Some(nickname)
            }
            Ok(Event::Connection(
                end
                @ (crate::ConnectionEvent::Disconnected(_) | crate::ConnectionEvent::Refused(_)),
            )) => panic!("disconnected after 433: {end:?}"),
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert_eq!(rejected.as_deref(), Some("alice"));
    assert_eq!(registered.as_deref(), Some("alice_"));
    commands.try_send(Outgoing::Quit).unwrap();
    server.join().unwrap();
    worker.join().unwrap();
}

#[test]
fn known_nicklen_lets_a_rejected_nickname_be_retried_once_automatically() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut line = String::new();
        loop {
            line.clear();
            lines.read_line(&mut line).unwrap();
            if line.starts_with("USER ") {
                break;
            }
        }
        socket
            .write_all(b":server 433 * alice :Nickname is already in use\r\n")
            .unwrap();
        line.clear();
        lines.read_line(&mut line).unwrap();
        assert_eq!(line.trim_end(), "NICK alice_");
        // The automatic try is used up: the next rejection goes to the user.
        socket
            .write_all(b":server 433 * alice_ :Nickname is already in use\r\n")
            .unwrap();
        line.clear();
        let _ = lines.read_line(&mut line);
    });

    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false; // The private worker is tested without a certificate.
    config.nicklen.set(9);
    let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut rejected = None;
    while Instant::now() < deadline && rejected.is_none() {
        match event_rx.try_recv() {
            Ok(Event::Connection(crate::ConnectionEvent::NicknameRejected { nickname })) => {
                rejected = Some(nickname)
            }
            Ok(Event::Connection(
                end
                @ (crate::ConnectionEvent::Disconnected(_) | crate::ConnectionEvent::Refused(_)),
            )) => panic!("disconnected after 433: {end:?}"),
            _ => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert_eq!(rejected.as_deref(), Some("alice_"));
    commands.try_send(Outgoing::Quit).unwrap();
    server.join().unwrap();
    worker.join().unwrap();
}

#[test]
fn nick_collision_candidates_follow_the_policy_and_nicklen() {
    use NickCollision::*;
    let none: &[String] = &[];
    let pick =
        |policy: NickCollision, attempt, nicklen| policy.candidate("alice", attempt, nicklen, none);
    assert_eq!(pick(Underscore, 0, Some(9)).as_deref(), Some("alice_"));
    assert_eq!(pick(Underscore, 1, Some(9)), None);
    assert_eq!(pick(Underscore, 0, None).as_deref(), Some("alice_"));
    assert_eq!(pick(Underscore, 0, Some(5)), None);
    assert_eq!(pick(Underscores, 2, Some(9)).as_deref(), Some("alice___"));
    assert_eq!(pick(Underscores, 2, Some(7)), None);
    assert_eq!(pick(Underscores, NickCollision::MAX_TRIES, Some(99)), None);
    assert_eq!(pick(Digits, 2, Some(9)).as_deref(), Some("alice3"));
    assert_eq!(pick(Dialog, 0, Some(9)), None);
    // The list is tried in order, then the dialog opens; NICKLEN still applies.
    let list = ["bob".to_owned(), "carol_long".to_owned()];
    assert_eq!(
        Alternates.candidate("alice", 0, Some(9), &list).as_deref(),
        Some("bob")
    );
    assert_eq!(
        Alternates.candidate("alice", 1, None, &list).as_deref(),
        Some("carol_long")
    );
    assert_eq!(Alternates.candidate("alice", 1, Some(9), &list), None);
    assert_eq!(Alternates.candidate("alice", 2, None, &list), None);
    assert_eq!(pick(Alternates, 0, None), None);
}

#[test]
fn nicklen_is_read_from_isupport() {
    let parse = |line: &str| advertised_nicklen(&line.parse::<IrcMessage>().unwrap());
    assert_eq!(
        parse(":s 005 me CHANTYPES=# NICKLEN=30 :are supported"),
        Some(30)
    );
    assert_eq!(parse(":s 005 me -NICKLEN :are supported"), Some(0));
    assert_eq!(parse(":s 005 me NICKLEN=x :are supported"), None);
    assert_eq!(parse(":s 005 me CHANTYPES=# :are supported"), None);
    // The trailing description is not a token, even when it reads like one.
    assert_eq!(parse(":s 005 me NICKLEN=15 :NICKLEN=1"), Some(15));
    assert_eq!(parse(":s 005 me NICKLEN=15 :see -NICKLEN"), Some(15));
    assert_eq!(parse(":s 005 me CHANTYPES=# :NICKLEN=1"), None);
}

/// Whether a client line is the query of a channel's modes sent after a join.
fn is_mode_query(line: &str) -> bool {
    line.trim_end()
        .strip_prefix("MODE ")
        .is_some_and(valid_channel)
}

/// Reads client lines from a fixture socket, skipping PINGs and the mode
/// query after each join.
fn read_client_line(reader: &mut BufReader<std::net::TcpStream>) -> String {
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if !line.starts_with("PING ") && !is_mode_query(&line) {
            break line.trim_end().to_owned();
        }
    }
}

/// What a fake server's script gets once the client has connected: the
/// socket to answer on and a buffered reader of the same connection.
struct FakeServerIo {
    socket: std::net::TcpStream,
    reader: BufReader<std::net::TcpStream>,
}

/// Binds a fake server on a free port and runs `script` on its own thread
/// after accepting the one client and arming `read_timeout` on the socket.
/// Only this set-up is shared; what the server says and checks stays in the
/// script. Returns the port and the script's thread.
fn spawn_fake_server<T: Send + 'static>(
    read_timeout: Duration,
    script: impl FnOnce(FakeServerIo) -> T + Send + 'static,
) -> (u16, thread::JoinHandle<T>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(read_timeout)).unwrap();
        let reader = BufReader::new(socket.try_clone().unwrap());
        script(FakeServerIo { socket, reader })
    });
    (port, server)
}

/// Runs one connection against a fixture until `done` sees its events,
/// then quits. Returns every event received.
fn run_fixture(config: ConnectionConfig, done: impl Fn(&[Event]) -> bool) -> Vec<Event> {
    let (command_tx, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut received = Vec::new();
    while Instant::now() < deadline && !done(&received) {
        match event_rx.try_recv() {
            Ok(event) => {
                if let Event::Connection(
                    end @ (crate::ConnectionEvent::Disconnected(_)
                    | crate::ConnectionEvent::Refused(_)),
                ) = &event
                {
                    panic!("unexpected end: {end:?}");
                }
                received.push(event);
            }
            Err(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(done(&received), "{received:?}");
    command_tx.try_send(Outgoing::Quit).unwrap();
    worker.join().unwrap();
    received
}

fn plain_config(port: u16, ircv3: Ircv3Options) -> ConnectionConfig {
    let mut config =
        ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["#test".into()]);
    config.port = port;
    config.use_tls = false;
    config.ircv3 = ircv3;
    config
}

/// The history lines streamed for `channel` (older page `request`, or the
/// latest lines), in the order they arrived.
fn streamed_history<'a>(
    events: &'a [Event],
    channel: &str,
    request: Option<u64>,
) -> Vec<&'a HistoryMessage> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::History(crate::HistoryEvent::HistoryLine {
                channel: c,
                request: r,
                message,
            }) if c == channel && *r == request => Some(message),
            _ => None,
        })
        .collect()
}

fn channel_messages(events: &[Event]) -> Vec<(String, Option<SystemTime>)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Message(crate::MessageEvent::ChannelMessage {
                text, server_time, ..
            }) => Some((text.clone(), *server_time)),
            _ => None,
        })
        .collect()
}

const TAGGED_TRAFFIC: &[u8] =
    b"@time=2011-10-19T16:40:51.620Z;msgid=Ab1 :bob!u@h PRIVMSG #test :stamped\r\n\
@time=not-a-time;msgid= :bob!u@h PRIVMSG #test :invalid\r\n\
@+typing=active;time=2011-10-19T16:40:52.000Z :bob!u@h TAGMSG #test\r\n\
@+typing=active :bob!u@h TAGMSG alice\r\n\
@time=2011-10-19T16:40:53.000Z :bob!u@h PART #test :bye\r\n\
@time=2011-10-19T16:40:54.000Z :irc.example NOTICE alice :tagged server line\r\n\
:bob!u@h PRIVMSG #test :plain\r\n";

fn history_options() -> Ircv3Options {
    Ircv3Options {
        chathistory: true,
        ..Ircv3Options::default()
    }
}

/// Answers registration for a server offering `offer`, acknowledging
/// every request, then accepts the JOIN of #test.
fn register_with(
    socket: &mut std::net::TcpStream,
    lines: &mut BufReader<std::net::TcpStream>,
    offer: &str,
    isupport: &str,
) -> Vec<String> {
    assert_eq!(read_client_line(lines), "CAP LS 302");
    let _nick = read_client_line(lines);
    let _user = read_client_line(lines);
    socket
        .write_all(format!(":srv CAP * LS :{offer}\r\n").as_bytes())
        .unwrap();
    let mut requested = Vec::new();
    loop {
        let line = read_client_line(lines);
        if line == "CAP END" {
            break;
        }
        let name = line.strip_prefix("CAP REQ ").unwrap().to_owned();
        socket
            .write_all(format!(":srv CAP * ACK :{name}\r\n").as_bytes())
            .unwrap();
        requested.push(name);
    }
    socket
            .write_all(
                format!(":srv 001 alice :Welcome\r\n:srv 005 alice {isupport} :are supported\r\n:srv 376 alice :End\r\n")
                    .as_bytes(),
            )
            .unwrap();
    if offer.contains("draft/chathistory") {
        // Once per connection, as soon as registration completes.
        assert!(read_client_line(lines).starts_with("CHATHISTORY TARGETS timestamp="),);
        socket
            .write_all(b":srv BATCH +tg draft/chathistory-targets\r\n:srv BATCH -tg\r\n")
            .unwrap();
    }
    assert_eq!(read_client_line(lines), "JOIN #test");
    socket.write_all(b":alice!u@h JOIN #test\r\n").unwrap();
    requested
}

#[test]
fn chathistory_requests_latest_lines_and_contains_over_nested_batches() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let requested = register_with(
            &mut socket,
            &mut lines,
            "batch server-time message-tags draft/chathistory draft/event-playback",
            "CHATHISTORY=20 MSGREFTYPES=msgid,timestamp",
        );
        assert_eq!(
            requested,
            ["message-tags", "server-time", "batch", "draft/chathistory"]
        );
        assert_eq!(
            read_client_line(&mut lines),
            "CHATHISTORY LATEST #test * 20"
        );
        // A live line arrives before the reply and is also in it.
        socket
            .write_all(
                b"@time=2026-09-27T23:58:31.000Z;msgid=live1 :bob!u@h PRIVMSG #test :alice: live during request\r\n\
@draft/chathistory-end :srv BATCH +r1 chathistory #test\r\n",
            )
            .unwrap();
        let mut nested = String::new();
        let mut parent = "r1".to_owned();
        for depth in 0..=16 {
            let reference = format!("nested-{depth}");
            nested.push_str(&format!(
                "@batch={parent} :srv BATCH +{reference} draft/multiline #test\r\n"
            ));
            parent = reference;
        }
        nested.push_str(&format!(
            "@batch={parent} :bob!u@h PRIVMSG #test :alice: too deep\r\n"
        ));
        for depth in (0..=16).rev() {
            let reference = format!("nested-{depth}");
            let parent = if depth == 0 {
                "r1".to_owned()
            } else {
                format!("nested-{}", depth - 1)
            };
            nested.push_str(&format!("@batch={parent} :srv BATCH -{reference}\r\n"));
        }
        socket.write_all(nested.as_bytes()).unwrap();
        socket
            .write_all(
                b"@batch=r1;time=2026-09-27T23:50:00.000Z;msgid=old1 :bob!u@h PRIVMSG #test :alice: old\r\n\
@batch=r1;time=2026-09-27T23:58:31.000Z;msgid=live1 :bob!u@h PRIVMSG #test :alice: live during request\r\n\
:srv BATCH -r1\r\n\
@time=2026-09-27T23:59:00.000Z;msgid=after1 :bob!u@h PRIVMSG #test :after\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let events = run_fixture(plain_config(port, history_options()), |events| {
        channel_messages(events).len() == 2
            && events.iter().any(|event| {
                matches!(
                    event,
                    Event::History(crate::HistoryEvent::ChannelHistory { .. })
                )
            })
    });
    server.join().unwrap();
    let requested = events
            .iter()
            .position(|e| matches!(e, Event::History(crate::HistoryEvent::HistoryRequested { channel, resumed: false }) if channel == "#test"))
            .expect("request reported");
    let joined = events
        .iter()
        .position(|e| matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. })))
        .unwrap();
    assert!(joined < requested, "the channel exists before its request");
    let history: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::History(crate::HistoryEvent::ChannelHistory {
                channel,
                incomplete: false,
            }) => Some(channel),
            _ => None,
        })
        .collect();
    assert_eq!(history.len(), 1, "the end is reported once");
    assert_eq!(history[0], "#test");
    let messages = streamed_history(&events, "#test", None);
    let end = events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::History(crate::HistoryEvent::ChannelHistory { .. })
            )
        })
        .unwrap();
    let last_line = events
        .iter()
        .rposition(|e| matches!(e, Event::History(crate::HistoryEvent::HistoryLine { .. })))
        .unwrap();
    assert!(last_line < end, "the lines come before the end");
    let lines: Vec<_> = messages
        .iter()
        .map(|m| (m.text.as_str(), m.msgid.as_deref()))
        .collect();
    assert_eq!(
        lines,
        [
            ("alice: old", Some("old1")),
            ("alice: live during request", Some("live1"))
        ]
    );
    assert!(messages.iter().all(|m| m.server_time.is_some()));
    // Reply lines never become live messages or server lines.
    let live: Vec<_> = channel_messages(&events)
        .into_iter()
        .map(|(text, _)| text)
        .collect();
    assert_eq!(live, ["alice: live during request", "after"]);
    assert!(!events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) if line.contains("BATCH") || line.contains("old"))));
}

fn sending_options() -> Ircv3Options {
    Ircv3Options {
        confirmed_sending: true,
        ..Ircv3Options::default()
    }
}

#[test]
fn labeled_messages_are_confirmed_by_their_echo_batch_and_errors() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let requested = register_with(
            &mut socket,
            &mut lines,
            "echo-message labeled-response batch message-tags server-time",
            "NETWORK=t",
        );
        assert_eq!(
            requested,
            [
                "message-tags",
                "server-time",
                "batch",
                "echo-message",
                "labeled-response"
            ]
        );
        let label = |line: &str| -> String {
            let tag = line.strip_prefix("@label=").expect("labeled").to_owned();
            tag.split_once(' ').unwrap().0.to_owned()
        };
        // 1: echoed with a rewritten text and the server's id and time.
        let first = read_client_line(&mut lines);
        assert!(first.ends_with("PRIVMSG #test :hello  world"), "{first}");
        let l1 = label(&first);
        assert!(l1.len() <= 64);
        // 2: a multi-message labeled response (batch), 3: an error.
        let second = read_client_line(&mut lines);
        let third = read_client_line(&mut lines);
        let (l2, l3) = (label(&second), label(&third));
        assert!(l1 != l2 && l2 != l3 && l1 != l3, "labels are distinct");
        // Another client's message as us: no label, not a confirmation.
        socket
            .write_all(
                format!(
                    "@time=2026-09-28T10:00:00.000Z :alice!u@h PRIVMSG #test :from my phone\r\n\
@label={l1};msgid=m1;time=2026-09-28T10:00:01.000Z :alice!u@h PRIVMSG #test :hello world\r\n\
@label={l2} :srv BATCH +b labeled-response\r\n\
@batch=b;msgid=m2;time=2026-09-28T10:00:02.000Z :alice!u@h PRIVMSG bob :second\r\n\
:srv BATCH -b\r\n\
@label={l3} :srv 404 alice #closed :Cannot send to channel\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let mut connection = Connection::connect(plain_config(port, sending_options())).unwrap();
    wait_for(&mut connection, |e| {
        matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. }))
    });
    connection
        .send_message("#test", "hello  world", false)
        .unwrap();
    connection
        .send_private_message("bob", "second", false)
        .unwrap();
    connection.send_message("#test", "third", false).unwrap();
    let mut accepted = Vec::new();
    let mut settled = Vec::new();
    let mut live = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && settled.len() < 3 {
        match connection.try_recv() {
            Some(Event::Message(crate::MessageEvent::OutgoingAccepted { local_id, .. })) => {
                accepted.push(local_id)
            }
            Some(Event::Message(crate::MessageEvent::OutgoingConfirmed {
                local_id,
                text,
                msgid,
                server_time,
                ..
            })) => {
                assert!(server_time.is_some());
                settled.push(format!("{local_id} ok {text:?} {msgid:?}"));
            }
            Some(Event::Message(crate::MessageEvent::OutgoingFailed { local_id, reason })) => {
                settled.push(format!("{local_id} failed {reason}"))
            }
            Some(Event::Message(crate::MessageEvent::ChannelMessage { text, .. })) => {
                live.push(text)
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
    connection.disconnect().unwrap();
    server.join().unwrap();
    assert_eq!(accepted, [Some(1), Some(2), Some(3)]);
    assert_eq!(
        settled,
        [
            "1 ok Some(\"hello world\") Some(\"m1\")",
            "2 ok None Some(\"m2\")",
            "3 failed Cannot send to channel"
        ]
    );
    // Only the other client's line is a live message; no duplicates.
    assert_eq!(live, ["from my phone"]);
}

#[test]
fn a_label_does_not_count_against_the_512_byte_message_limit() {
    // The longest one-word text that still fits once the server has added
    // our prefix and the colon (`PRIVMSG #test ` is 14 bytes, CRLF 2) is
    // sent with a label as well. The `@label=...` tag has a limit of its own.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (expected_tx, expected_rx) = std_mpsc::channel::<String>();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        register_with(
            &mut socket,
            &mut lines,
            "echo-message labeled-response batch message-tags server-time",
            "NETWORK=t",
        );
        let sent = read_client_line(&mut lines);
        let (tags, message) = sent.split_once(' ').expect("labeled");
        assert!(tags.starts_with("@label="), "{tags}");
        // The whole text arrives, in a message within its own limit
        // (a single word is sent without the colon).
        let expected = expected_rx.recv().unwrap();
        assert!(message.ends_with(&expected), "{message}");
        assert!(message.len() + 2 <= 512, "{} bytes", message.len() + 2);
        let _ = read_client_line(&mut lines);
    });
    let mut connection = Connection::connect(plain_config(port, sending_options())).unwrap();
    wait_for(&mut connection, |e| {
        matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. }))
    });
    let prefix = relay::published(&connection.relay_prefix);
    let text = "x".repeat(512 - prefix - 16 - 1);
    expected_tx.send(text.clone()).unwrap();
    assert!(
        connection
            .send_message("#test", &format!("{text}x"), false)
            .is_err(),
        "one byte more does not fit"
    );
    connection.send_message("#test", &text, false).unwrap();
    let event = wait_for(&mut connection, |e| {
        matches!(
            e,
            Event::Message(crate::MessageEvent::OutgoingAccepted { .. })
                | Event::Diagnostic(crate::DiagnosticEvent::ServerLine(_))
        )
    });
    assert!(
        matches!(
            event,
            Event::Message(crate::MessageEvent::OutgoingAccepted {
                local_id: Some(1),
                ..
            })
        ),
        "a message that fits without a label is sent with one: {event:?}"
    );
    connection.disconnect().unwrap();
    server.join().unwrap();

    // One byte more does not fit, with or without a label.
    assert!(
        validate_wire(&format!("PRIVMSG #test {}\r\n", "x".repeat(497)), "UTF-8").is_err(),
        "the message part stays limited to 512 bytes"
    );
}

#[test]
fn tagged_messages_have_separate_limits_for_tags_and_message() {
    let tagged = |label: &str, text: &str| {
        echo::with_label(
            IrcMessage::from(IrcCommand::PRIVMSG("#test".into(), text.into())),
            Some(label.into()),
        )
    };
    // A text of one word is sent without the colon, so 496 bytes fill
    // the 512 bytes and 497 do not.
    assert!(validate_tagged_wire(&tagged("c1", &"x".repeat(496)), "UTF-8").is_ok());
    // The message part is limited as before, tags aside.
    assert!(validate_tagged_wire(&tagged("c1", &"x".repeat(497)), "UTF-8").is_err());
    // The tags are limited on their own: 4094 bytes without `@` and the
    // space, so a value of 4094 - "label=".len() fits and one more does not.
    let fits = "l".repeat(4094 - "label=".len());
    assert!(validate_tagged_wire(&tagged(&fits, "hi"), "UTF-8").is_ok());
    let too_long = "l".repeat(4094 - "label=".len() + 1);
    assert!(
        validate_tagged_wire(&tagged(&too_long, "hi"), "UTF-8")
            .unwrap_err()
            .contains("tags")
    );
    // A character the encoding cannot hold is still refused.
    assert!(validate_tagged_wire(&tagged("c1", "🙂"), "ISO-2022-JP").is_err());
}

#[test]
fn withdrawing_labeled_response_keeps_echo_message_and_settles_pending_messages() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let requested = register_with(
            &mut socket,
            &mut lines,
            "echo-message labeled-response batch message-tags server-time",
            "NETWORK=t",
        );
        assert!(requested.contains(&"labeled-response".to_owned()));
        // Sent with a label, as labeled-response was on.
        let first = read_client_line(&mut lines);
        assert!(first.starts_with("@label="), "{first}");
        // The server withdraws labeled-response but keeps echo-message.
        // Its echo of the pending message comes without a label.
        socket
            .write_all(
                b":srv CAP alice DEL :labeled-response\r\n\
@msgid=m1;time=2026-09-28T10:00:01.000Z :alice!u@h PRIVMSG #test :still delivered\r\n",
            )
            .unwrap();
        // A message sent now goes out without a label.
        let second = read_client_line(&mut lines);
        assert_eq!(second, "PRIVMSG #test later");
        socket
            .write_all(b"@msgid=m2 :alice!u@h PRIVMSG #test :later\r\n")
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let mut connection = Connection::connect(plain_config(port, sending_options())).unwrap();
    wait_for(&mut connection, |e| {
        matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. }))
    });
    connection
        .send_message("#test", "still delivered", false)
        .unwrap();
    let mut seen = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut sent_second = false;
    while Instant::now() < deadline {
        match connection.try_recv() {
            Some(Event::Message(crate::MessageEvent::OutgoingConfirmed {
                local_id,
                msgid,
                ..
            })) => {
                seen.push(format!("confirmed {local_id} {msgid:?}"));
                if !sent_second {
                    sent_second = true;
                    connection.send_message("#test", "later", false).unwrap();
                } else {
                    break;
                }
            }
            Some(Event::Message(crate::MessageEvent::OutgoingFailed { local_id, .. })) => {
                seen.push(format!("failed {local_id}"));
            }
            Some(Event::Message(crate::MessageEvent::ChannelMessage { text, .. })) => {
                seen.push(format!("line {text}"))
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
    connection.disconnect().unwrap();
    server.join().unwrap();
    // Each message is confirmed once; no echo is shown as another line.
    assert_eq!(
        seen,
        [
            "confirmed 1 Some(\"m1\")".to_owned(),
            "confirmed 2 Some(\"m2\")".to_owned()
        ]
    );
}

#[test]
fn without_labels_an_identical_echo_confirms_and_without_echo_nothing_is_tracked() {
    // echo-message only: no label tag on the wire, FIFO by text.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        let requested = register_with(&mut socket, &mut lines, "echo-message", "NETWORK=t");
        assert_eq!(requested, ["echo-message"]);
        // No label tag: labeled-response was not negotiated. The matching
        // historical playback must leave the pending send for the live echo.
        assert_eq!(read_client_line(&mut lines), "PRIVMSG #test hi");
        socket
            .write_all(
                b":srv BATCH +p znc.in/playback #test\r\n\
@batch=p;msgid=old :alice!u@h PRIVMSG #test :hi\r\n\
:srv BATCH -p\r\n\
@msgid=e1 :alice!u@h PRIVMSG #test :hi\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let mut connection = Connection::connect(plain_config(port, sending_options())).unwrap();
    wait_for(&mut connection, |e| {
        matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. }))
    });
    connection.send_message("#test", "hi", false).unwrap();
    let event = wait_for(&mut connection, |e| {
        matches!(
            e,
            Event::Message(crate::MessageEvent::OutgoingConfirmed { .. })
        )
    });
    assert!(matches!(
        event,
        Event::Message(crate::MessageEvent::OutgoingConfirmed { local_id: 1, text: None, msgid: Some(ref id), .. }) if id == "e1"
    ));
    connection.disconnect().unwrap();
    server.join().unwrap();

    // A server without echo-message: the local line is all there is.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        let requested = register_with(&mut socket, &mut lines, "batch", "NETWORK=t");
        assert!(requested.is_empty());
        assert_eq!(read_client_line(&mut lines), "PRIVMSG #test hi");
        let _ = read_client_line(&mut lines);
    });
    let mut connection = Connection::connect(plain_config(port, sending_options())).unwrap();
    wait_for(&mut connection, |e| {
        matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. }))
    });
    connection.send_message("#test", "hi", false).unwrap();
    let event = wait_for(&mut connection, |e| {
        matches!(
            e,
            Event::Message(crate::MessageEvent::OutgoingAccepted { .. })
        )
    });
    assert!(matches!(
        event,
        Event::Message(crate::MessageEvent::OutgoingAccepted { local_id: None, .. })
    ));
    connection.disconnect().unwrap();
    server.join().unwrap();
}

#[test]
fn user_accounts_follow_joins_account_changes_and_one_whox_query() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let requested = register_with(
            &mut socket,
            &mut lines,
            "account-notify extended-join",
            "WHOX",
        );
        assert_eq!(requested, ["account-notify", "extended-join"]);
        socket
            .write_all(b":srv 353 alice = #test :alice bob carol\r\n:srv 366 alice #test :End\r\n")
            .unwrap();
        // Members present before us: one WHOX query, its reply consumed.
        assert_eq!(read_client_line(&mut lines), "WHO #test %tnar,1");
        socket
            .write_all(
                b":srv 354 alice 1 bob bob-acct :Bob Builder\r\n\
:srv 354 alice 1 carol 0 :Carol\r\n\
:srv 315 alice #test :End of /WHO list\r\n\
:dave!u@h JOIN #test dave-acct :Dave D\r\n\
:bob!u@h ACCOUNT *\r\n\
:carol!u@h ACCOUNT carol-acct\r\n\
:carol!u@h NICK carla\r\n\
:dave!u@h QUIT :bye\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let options = Ircv3Options {
        accounts: true,
        ..Ircv3Options::default()
    };
    let events = run_fixture(plain_config(port, options), |events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Roster(crate::RosterEvent::UserAccountForgotten { nickname }) if nickname == "dave"))
    });
    server.join().unwrap();
    let tracked: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            Event::Roster(crate::RosterEvent::UserAccount {
                nickname,
                account,
                realname,
            }) => Some(format!(
                "{nickname} {} {}",
                account.as_deref().unwrap_or("-"),
                realname.as_deref().unwrap_or("-")
            )),
            Event::Roster(crate::RosterEvent::UserAccountForgotten { nickname }) => {
                Some(format!("{nickname} gone"))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        tracked,
        [
            "bob bob-acct Bob Builder",
            "carol - Carol",
            "dave dave-acct Dave D",
            "bob - Bob Builder",
            "carol carol-acct Carol",
            "carol gone",
            "carla carol-acct Carol",
            "dave gone",
        ]
    );
    // The WHOX reply and account lines are not server lines.
    assert!(!events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) if line.contains("354") || line.contains("Bob Builder"))));
}

#[test]
fn a_whox_reply_that_arrives_after_a_user_left_does_not_bring_them_back() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(
            &mut socket,
            &mut lines,
            "account-notify extended-join",
            "WHOX=ct",
        );
        // The query goes out on our join; bob leaves before its answer,
        // and the member list (NAMES) is not even published yet.
        assert_eq!(read_client_line(&mut lines), "WHO #test %tnar,1");
        socket
            .write_all(
                b":bob!u@h PART #test\r\n\
:srv 354 alice 1 bob bob-acct :Bob Builder\r\n\
:srv 354 alice 1 carol carol-acct :Carol\r\n\
:srv 315 alice #test :End of /WHO list\r\n\
:srv 353 alice = #test :alice carol\r\n:srv 366 alice #test :End\r\n\
:carol!u@h PRIVMSG #test :done\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let options = Ircv3Options {
        accounts: true,
        ..Ircv3Options::default()
    };
    let events = run_fixture(plain_config(port, options), |events| {
        channel_messages(events).len() == 1
    });
    server.join().unwrap();
    let tracked: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            Event::Roster(crate::RosterEvent::UserAccount {
                nickname, account, ..
            }) => Some(format!("{nickname} {}", account.as_deref().unwrap_or("-"))),
            Event::Roster(crate::RosterEvent::UserAccountForgotten { nickname }) => {
                Some(format!("{nickname} gone"))
            }
            _ => None,
        })
        .collect();
    // Only carol is recorded; bob, who left first, is not resurrected.
    assert_eq!(tracked, ["carol carol-acct"]);
}

#[test]
fn user_accounts_are_not_tracked_unless_asked_for() {
    let (port, server) = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut lines = BufReader::new(socket.try_clone().unwrap());
            // Nothing to negotiate: registration goes without CAP.
            assert_eq!(read_client_line(&mut lines), "CAP END");
            let _ = (read_client_line(&mut lines), read_client_line(&mut lines));
            socket
                    .write_all(b":srv 001 alice :Welcome\r\n:srv 005 alice WHOX :ok\r\n:srv 376 alice :End\r\n")
                    .unwrap();
            assert_eq!(read_client_line(&mut lines), "JOIN #test");
            socket
                    .write_all(b":alice!u@h JOIN #test\r\n:bob!u@h JOIN #test b :B\r\n:bob!u@h PRIVMSG #test :hi\r\n")
                    .unwrap();
            // No WHO follows: the next line is the QUIT.
            assert!(read_client_line(&mut lines).starts_with("QUIT"));
        });
        (port, server)
    };
    let events = run_fixture(plain_config(port, Ircv3Options::default()), |events| {
        channel_messages(events).len() == 1
    });
    server.join().unwrap();
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::Roster(crate::RosterEvent::UserAccount { .. })
            | Event::Roster(crate::RosterEvent::UserAccountForgotten { .. })
    )));
}

#[test]
fn targets_discover_direct_messages_and_their_latest_lines_follow() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        // Registration by hand: the TARGETS reply is not empty here.
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        let _ = (read_client_line(&mut lines), read_client_line(&mut lines));
        socket
            .write_all(b":srv CAP * LS :batch server-time message-tags draft/chathistory\r\n")
            .unwrap();
        loop {
            let line = read_client_line(&mut lines);
            if line == "CAP END" {
                break;
            }
            let name = line.strip_prefix("CAP REQ ").unwrap();
            socket
                .write_all(format!(":srv CAP * ACK :{name}\r\n").as_bytes())
                .unwrap();
        }
        socket
            .write_all(b":srv 001 alice :Welcome\r\n:srv 376 alice :End\r\n")
            .unwrap();
        let asked = read_client_line(&mut lines);
        assert!(
            asked.starts_with("CHATHISTORY TARGETS timestamp=")
                && asked.ends_with(" 16")
                && asked.matches("timestamp=").count() == 2,
            "{asked}"
        );
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv BATCH +t draft/chathistory-targets\r\n\
@batch=t :srv CHATHISTORY TARGETS #test 2026-09-27T23:59:00.000Z\r\n\
@batch=t :srv CHATHISTORY TARGETS Bob 2026-09-27T23:58:00.000Z\r\n\
@batch=t :srv CHATHISTORY TARGETS bob 2026-09-27T23:57:00.000Z\r\n\
:srv BATCH -t\r\n",
            )
            .unwrap();
        // The channel asks on join; the direct message follows, one at a time.
        assert_eq!(
            read_client_line(&mut lines),
            "CHATHISTORY LATEST #test * 50"
        );
        socket
            .write_all(b":srv BATCH +c chathistory #test\r\n:srv BATCH -c\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "CHATHISTORY LATEST Bob * 50");
        socket
            .write_all(
                b":srv BATCH +d chathistory Bob\r\n\
@batch=d;time=2026-09-27T23:57:00.000Z;msgid=d1 :Bob!u@h PRIVMSG alice :did you get this?\r\n\
@batch=d;time=2026-09-27T23:58:00.000Z;msgid=d2 :alice!u@h PRIVMSG Bob :not yet\r\n\
:srv BATCH -d\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let mut config = plain_config(port, history_options());
    config.history_targets_since = Some(SystemTime::now() - Duration::from_secs(3600));
    let events = run_fixture(config, |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::History(crate::HistoryEvent::ChannelHistory { channel, .. }) if channel == "Bob"))
    });
    server.join().unwrap();
    let requested: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::History(crate::HistoryEvent::HistoryRequested { channel, resumed }) => {
                Some((channel.as_str(), *resumed))
            }
            _ => None,
        })
        .collect();
    assert_eq!(requested, [("#test", false), ("Bob", false)]);
    let dm = streamed_history(&events, "Bob", None);
    let lines: Vec<_> = dm
        .iter()
        .map(|m| (m.sender.as_str(), m.text.as_str(), m.msgid.as_deref()))
        .collect();
    assert_eq!(
        lines,
        [
            ("Bob", "did you get this?", Some("d1")),
            ("alice", "not yet", Some("d2"))
        ]
    );
    // Discovery is history, not live traffic.
    assert!(!events.iter().any(|event| matches!(
        event,
        Event::Message(crate::MessageEvent::PrivateMessage { .. })
            | Event::Message(crate::MessageEvent::OwnPrivateMessage { .. })
    )));
    assert!(!events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) if line.contains("TARGETS") || line.contains("BATCH") || line.contains("Bob"))));
}

/// Like [`run_fixture`], but `step` may queue commands as events arrive;
/// it returns `true` once everything expected has been received.
fn run_fixture_driven(
    config: ConnectionConfig,
    mut step: impl FnMut(&[Event], &mpsc::Sender<Outgoing>) -> bool,
) -> Vec<Event> {
    let (command_tx, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut received = Vec::new();
    let mut done = false;
    while Instant::now() < deadline && !done {
        match event_rx.try_recv() {
            Ok(event) => {
                if let Event::Connection(
                    end @ (crate::ConnectionEvent::Disconnected(_)
                    | crate::ConnectionEvent::Refused(_)),
                ) = &event
                {
                    panic!("unexpected end: {end:?}");
                }
                received.push(event);
                done = step(&received, &command_tx);
            }
            Err(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
    assert!(done, "{received:?}");
    command_tx.try_send(Outgoing::Quit).unwrap();
    worker.join().unwrap();
    received
}

fn older_request(request: u64, msgid: &str) -> Outgoing {
    Outgoing::OlderHistory {
        channel: "#test".into(),
        request,
        reference: MessageReference {
            msgid: Some(msgid.into()),
            time: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_790_550_000)),
        },
        limit: 100,
    }
}

#[test]
fn older_history_asks_before_the_oldest_message_and_reports_the_page_once() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(
            &mut socket,
            &mut lines,
            "batch server-time message-tags draft/chathistory",
            "CHATHISTORY=20 MSGREFTYPES=msgid,timestamp",
        );
        assert_eq!(
            read_client_line(&mut lines),
            "CHATHISTORY LATEST #test * 20"
        );
        socket
            .write_all(
                b":srv BATCH +r chathistory #test
@batch=r;time=2026-09-27T23:50:00.000Z;msgid=m5 :bob!u@h PRIVMSG #test :five
:srv BATCH -r
",
            )
            .unwrap();
        assert_eq!(
            read_client_line(&mut lines),
            "CHATHISTORY BEFORE #test msgid=m5 20"
        );
        // A live line arrives while the page is on its way.
        socket
                .write_all(
                    b"@time=2026-09-27T23:59:00.000Z;msgid=live :carol!u@h PRIVMSG #test :live meanwhile
@draft/chathistory-end :srv BATCH +o chathistory #test
@batch=o;time=2026-09-27T23:40:00.000Z;msgid=m3 :bob!u@h PRIVMSG #test :three
@batch=o;time=2026-09-27T23:45:00.000Z;msgid=m4 :bob!u@h NOTICE #test :four
:srv BATCH -o
",
                )
                .unwrap();
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let mut asked = false;
    let events = run_fixture_driven(plain_config(port, history_options()), |events, commands| {
        if !asked
            && events.iter().any(|e| {
                matches!(
                    e,
                    Event::History(crate::HistoryEvent::ChannelHistory { .. })
                )
            })
        {
            asked = true;
            commands.try_send(older_request(42, "m5")).unwrap();
        }
        channel_messages(events).len() == 1
            && events.iter().any(|e| {
                matches!(
                    e,
                    Event::History(crate::HistoryEvent::OlderChannelHistory { .. })
                )
            })
    });
    server.join().unwrap();
    let available = events
        .iter()
        .position(|e| {
            matches!(
                e,
                Event::History(crate::HistoryEvent::HistoryAvailable(true))
            )
        })
        .expect("availability reported");
    let joined = events
        .iter()
        .position(|e| matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. })))
        .unwrap();
    assert!(available < joined);
    let pages: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::History(crate::HistoryEvent::OlderChannelHistory {
                channel,
                request,
                status,
            }) => Some((channel, *request, *status)),
            _ => None,
        })
        .collect();
    assert_eq!(pages.len(), 1);
    let (channel, request, status) = &pages[0];
    assert_eq!((channel.as_str(), *request), ("#test", 42));
    assert_eq!(*status, OlderHistoryStatus::Beginning);
    let messages = streamed_history(&events, "#test", Some(42));
    let lines: Vec<_> = messages
        .iter()
        .map(|m| (m.text.as_str(), m.notice, m.msgid.as_deref()))
        .collect();
    assert_eq!(
        lines,
        [("three", false, Some("m3")), ("four", true, Some("m4"))]
    );
    // The live line stayed live; the page never did; no second reservation.
    assert_eq!(
        channel_messages(&events)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        ["live meanwhile"]
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(
                e,
                Event::History(crate::HistoryEvent::HistoryRequested { .. })
            ))
            .count(),
        1
    );
}

#[test]
fn older_history_fails_at_once_without_chathistory() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(&mut socket, &mut lines, "batch server-time", "CHANTYPES=#");
        // Nothing is asked of the server: the next line is QUIT.
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let mut asked = false;
    let events = run_fixture_driven(plain_config(port, history_options()), |events, commands| {
        if !asked
            && events
                .iter()
                .any(|e| matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. })))
        {
            asked = true;
            commands.try_send(older_request(7, "m1")).unwrap();
        }
        events.iter().any(|e| {
            matches!(
                e,
                Event::History(crate::HistoryEvent::OlderChannelHistory { .. })
            )
        })
    });
    server.join().unwrap();
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::History(crate::HistoryEvent::HistoryAvailable(_))))
    );
    assert!(events.iter().any(|e| matches!(
        e,
        Event::History(crate::HistoryEvent::OlderChannelHistory {
            request: 7,
            status: OlderHistoryStatus::Failed,
            ..
        })
    )));
    assert!(streamed_history(&events, "#test", Some(7)).is_empty());
}

#[test]
fn a_reconnect_asks_only_for_the_lines_after_the_cut() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(
            &mut socket,
            &mut lines,
            "batch server-time message-tags draft/chathistory",
            "CHATHISTORY=2 MSGREFTYPES=msgid,timestamp",
        );
        assert_eq!(
            read_client_line(&mut lines),
            "CHATHISTORY LATEST #test msgid=m5 2"
        );
        // Live traffic after our JOIN, then the missed lines (the
        // server repeats the live one), and exactly as many as asked.
        socket
            .write_all(
                b"@time=2026-09-28T00:10:00.000Z;msgid=m8 :bob!u@h PRIVMSG #test :live
:srv BATCH +r chathistory #test
@batch=r;time=2026-09-28T00:05:00.000Z;msgid=m7 :bob!u@h PRIVMSG #test :missed
@batch=r;time=2026-09-28T00:10:00.000Z;msgid=m8 :bob!u@h PRIVMSG #test :live
:srv BATCH -r
",
            )
            .unwrap();
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let mut config = plain_config(port, history_options());
    config.resume_history = vec![HistoryResume {
        channel: "#TEST".into(),
        after: MessageReference {
            msgid: Some("m5".into()),
            time: None,
        },
    }];
    let events = run_fixture(config, |events| {
        events.iter().any(|event| {
            matches!(
                event,
                Event::History(crate::HistoryEvent::ChannelHistory { .. })
            )
        })
    });
    server.join().unwrap();
    assert!(events.iter().any(|event| matches!(event,
            Event::History(crate::HistoryEvent::HistoryRequested { channel, resumed: true }) if channel == "#test")));
    let Some(Event::History(crate::HistoryEvent::ChannelHistory { incomplete, .. })) =
        events.iter().find(|event| {
            matches!(
                event,
                Event::History(crate::HistoryEvent::ChannelHistory { .. })
            )
        })
    else {
        unreachable!()
    };
    let texts: Vec<_> = streamed_history(&events, "#test", None)
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(texts, ["missed", "live"]);
    assert!(
        *incomplete,
        "as many lines as asked for: more may be missing"
    );
    assert_eq!(
        channel_messages(&events)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        ["live"]
    );
}

#[test]
fn chathistory_is_not_requested_from_servers_without_it() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let requested = register_with(
            &mut socket,
            &mut lines,
            "batch server-time message-tags",
            "CHANTYPES=#",
        );
        assert!(requested.is_empty(), "{requested:?}");
        socket
            .write_all(b":bob!u@h PRIVMSG #test :hello\r\n")
            .unwrap();
        // The next thing the client sends is its QUIT, not a request.
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let events = run_fixture(plain_config(port, history_options()), |events| {
        channel_messages(events).len() == 1
    });
    server.join().unwrap();
    assert!(!events.iter().any(|event| matches!(
        event,
        Event::History(crate::HistoryEvent::HistoryRequested { .. })
            | Event::History(crate::HistoryEvent::ChannelHistory { .. })
    )));
}

#[test]
fn a_reply_cut_off_by_a_disconnect_keeps_the_lines_shown() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(&mut socket, &mut lines, "batch draft/chathistory", "");
        assert_eq!(
            read_client_line(&mut lines),
            "CHATHISTORY LATEST #test * 50"
        );
        socket
            .write_all(
                b":srv BATCH +r chathistory #test\r\n@batch=r :bob!u@h PRIVMSG #test :partial\r\n",
            )
            .unwrap();
        drop(socket);
    });
    let (_command_tx, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let config = plain_config(port, history_options());
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let mut events = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match event_rx.try_recv() {
            Ok(event) => {
                let end = matches!(
                    event,
                    Event::Connection(crate::ConnectionEvent::Disconnected(_))
                );
                events.push(event);
                if end {
                    break;
                }
            }
            Err(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
    worker.join().unwrap();
    server.join().unwrap();
    assert!(
        matches!(
            events.last(),
            Some(Event::Connection(crate::ConnectionEvent::Disconnected(_)))
        ),
        "{events:?}"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        Event::History(crate::HistoryEvent::HistoryRequested { .. })
    )));
    // The line that arrived was shown; the reply never ended, so no end is
    // reported, and the line never became live traffic.
    let texts: Vec<_> = streamed_history(&events, "#test", None)
        .iter()
        .map(|m| m.text.as_str())
        .collect();
    assert_eq!(texts, ["partial"]);
    assert!(!events.iter().any(|event| matches!(
        event,
        Event::History(crate::HistoryEvent::ChannelHistory { .. })
            | Event::Message(crate::MessageEvent::ChannelMessage { .. })
    )));
}

#[test]
fn disabled_ircv3_sends_plain_cap_end_and_ignores_tags() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let initial: Vec<String> = (0..3).map(|_| read_client_line(&mut lines)).collect();
        assert_eq!(initial[0], "CAP END", "no CAP LS when nothing is enabled");
        assert!(!initial.iter().any(|line| line.contains("CAP REQ")));
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n").unwrap();
        socket.write_all(TAGGED_TRAFFIC).unwrap();
        let _ = read_client_line(&mut lines);
    });
    let events = run_fixture(plain_config(port, Ircv3Options::default()), |events| {
        channel_messages(events).len() == 3
    });
    server.join().unwrap();
    let messages = channel_messages(&events);
    assert!(
        messages.iter().all(|(_, time)| time.is_none()),
        "{messages:?}"
    );
    assert_tagmsg_invisible(&events);
}

fn assert_tagmsg_invisible(events: &[Event]) {
    for event in events {
        match event {
            Event::Diagnostic(crate::DiagnosticEvent::Wire { .. })
            | Event::Diagnostic(crate::DiagnosticEvent::Diagnostic { .. }) => {}
            other => assert!(
                !format!("{other:?}").contains("TAGMSG")
                    && !format!("{other:?}").contains("typing"),
                "TAGMSG leaked into {other:?}"
            ),
        }
    }
    assert!(events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::Wire { direction: WireDirection::Received, line, .. }) if line.contains("TAGMSG"))));
}

#[test]
fn server_time_is_negotiated_per_connection_and_reset_on_reconnect() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        // First connection: server-time offered across continuation lines.
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        let initial: Vec<String> = (0..3).map(|_| read_client_line(&mut lines)).collect();
        assert_eq!(initial[0], "CAP LS 302");
        socket
                .write_all(b":server CAP * LS * :multi-prefix sasl=PLAIN\r\n:server CAP * LS :server-time message-tags\r\n")
                .unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP REQ server-time");
        socket
            .write_all(b":server CAP * ACK :server-time\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP END");
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n").unwrap();
        socket.write_all(TAGGED_TRAFFIC).unwrap();
        let _ = read_client_line(&mut lines);
        drop(socket);

        // Reconnect: a server without CAP that still sends time tags.
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        socket
            .write_all(b":server 421 * CAP :Unknown command\r\n")
            .unwrap();
        let _nick = read_client_line(&mut lines);
        let _user = read_client_line(&mut lines);
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n").unwrap();
        socket.write_all(TAGGED_TRAFFIC).unwrap();
        let _ = read_client_line(&mut lines);
    });
    let options = Ircv3Options {
        message_tags: false,
        server_time: true,
        batch: false,
        metadata: false,
        peer_avatars: false,
        chathistory: false,
        confirmed_sending: false,
        accounts: false,
    };
    let events = run_fixture(plain_config(port, options), |events| {
        channel_messages(events).len() == 3
    });
    let stamp = |millis: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_millis(millis));
    assert_eq!(
        channel_messages(&events),
        [
            ("stamped".to_owned(), stamp(1_319_042_451_620)),
            ("invalid".to_owned(), None),
            ("plain".to_owned(), None),
        ]
    );
    // An old timestamp alone does not make a live line replayed history.
    assert!(events.iter().any(|event| matches!(event,
            Event::Message(crate::MessageEvent::ChannelMessage { text, replayed: false, server_time: Some(_), .. })
                if text == "stamped")));
    // The message ID travels with the event; an empty one is absent.
    assert!(events.iter().any(|event| matches!(event,
            Event::Message(crate::MessageEvent::ChannelMessage { text, msgid: Some(id), .. }) if text == "stamped" && id == "Ab1")));
    assert!(events.iter().any(|event| matches!(event,
            Event::Message(crate::MessageEvent::ChannelMessage { text, msgid: None, .. }) if text == "invalid")));
    assert!(events.iter().any(|event| matches!(event,
            Event::Roster(crate::RosterEvent::ChannelActivity { kind: ChannelActivityKind::Left { .. }, server_time, .. })
                if *server_time == stamp(1_319_042_453_000))));
    assert!(events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) if line == ":irc.example NOTICE alice :tagged server line")));
    assert_tagmsg_invisible(&events);

    let events = run_fixture(plain_config(port, options), |events| {
        channel_messages(events).len() == 3
    });
    server.join().unwrap();
    assert!(
        channel_messages(&events)
            .iter()
            .all(|(_, time)| time.is_none()),
        "a new connection does not inherit the previous negotiation"
    );
}

#[test]
fn legacy_encoding_keeps_server_time_and_skips_message_tags() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // Encoded with the line ending so the encoder returns to ASCII.
    let body = encode_strict("日本語の本文\r\n", "iso-2022-jp")
        .unwrap()
        .into_owned();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        socket
            .write_all(b":server CAP * LS :message-tags server-time\r\n")
            .unwrap();
        let requests: Vec<String> = (0..3).map(|_| read_client_line(&mut lines)).collect();
        assert!(
            requests.contains(&"CAP REQ server-time".to_owned()),
            "{requests:?}"
        );
        assert!(
            !requests.iter().any(|line| line.contains("message-tags")),
            "{requests:?}"
        );
        socket
            .write_all(b":server CAP * ACK :server-time\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP END");
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n").unwrap();
        let mut line =
            b"@time=2011-10-19T16:40:51.620Z;msgid=abc :bob!u@h PRIVMSG #test :".to_vec();
        line.extend_from_slice(&body);
        socket.write_all(&line).unwrap();
        let _ = read_client_line(&mut lines);
    });
    let mut config = plain_config(
        port,
        Ircv3Options {
            message_tags: true,
            server_time: true,
            batch: false,
            metadata: false,
            peer_avatars: false,
            chathistory: false,
            confirmed_sending: false,
            accounts: false,
        },
    );
    config.encoding = "ISO-2022-JP".into();
    let events = run_fixture(config, |events| channel_messages(events).len() == 1);
    server.join().unwrap();
    assert_eq!(
        channel_messages(&events),
        [(
            "日本語の本文".to_owned(),
            Some(SystemTime::UNIX_EPOCH + Duration::from_millis(1_319_042_451_620))
        )]
    );
    assert!(events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::Diagnostic { message, .. }) if message.contains("Message tags are not requested"))));
}

/// Channel message texts with their replayed flags, in arrival order.
fn replay_flags(events: &[Event]) -> Vec<(String, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Message(crate::MessageEvent::ChannelMessage { text, replayed, .. }) => {
                Some((text.clone(), *replayed))
            }
            _ => None,
        })
        .collect()
}

fn batch_server_lines(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line))
                if line.contains("BATCH") =>
            {
                Some(line.clone())
            }
            _ => None,
        })
        .collect()
}

const BATCH_TRAFFIC: &[u8] = b":srv BATCH +H1 chathistory #test\r\n\
@batch=H1;time=2011-10-19T16:40:51.620Z :bob!u@h PRIVMSG #test :alice: old\r\n\
:bob!u@h PRIVMSG #test :alice: live between\r\n\
@batch=H1 :srv BATCH +n1 example.com/nested\r\n\
@batch=n1 :bob!u@h PRIVMSG #test :alice: nested old\r\n\
:srv BATCH +u1 example.com/unknown\r\n\
@batch=u1 :bob!u@h PRIVMSG #test :alice: unknown type\r\n\
@batch=h1 :bob!u@h PRIVMSG #test :alice: other case\r\n\
@batch=H1 :srv BATCH -n1\r\n\
:srv BATCH -u1\r\n\
:srv BATCH -H1\r\n\
@batch=H1 :bob!u@h PRIVMSG #test :alice: after end\r\n";

#[test]
fn negotiated_batch_marks_history_until_it_is_withdrawn() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        socket
            .write_all(b":srv CAP * LS :batch server-time message-tags draft/chathistory\r\n")
            .unwrap();
        let requests: Vec<String> = (0..3).map(|_| read_client_line(&mut lines)).collect();
        assert!(
            requests.contains(&"CAP REQ batch".to_owned()),
            "{requests:?}"
        );
        assert!(
            requests
                .iter()
                .all(|line| !line.starts_with("CAP REQ") || line == "CAP REQ batch"),
            "only the opted-in capability is requested: {requests:?}"
        );
        socket.write_all(b":srv CAP * ACK :batch\r\n").unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP END");
        socket
            .write_all(b":srv 001 alice :Welcome\r\n:srv 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n").unwrap();
        socket.write_all(BATCH_TRAFFIC).unwrap();
        for index in 0..65 {
            socket
                .write_all(format!(":srv BATCH +overflow-{index} chathistory #test\r\n").as_bytes())
                .unwrap();
        }
        socket
            .write_all(b"@batch=overflow-0 :bob!u@h PRIVMSG #test :alice: evicted old\r\n")
            .unwrap();
        // Withdrawing batch forgets a history batch left open.
        socket
            .write_all(
                b":srv BATCH +h2 chathistory #test\r\n\
@batch=h2 :bob!u@h PRIVMSG #test :alice: before del\r\n\
:srv CAP alice DEL :batch\r\n\
@batch=h2 :bob!u@h PRIVMSG #test :alice: after del\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
        drop(socket);

        // Reconnect: batch is no longer offered; the old reference is
        // meaningless on the new connection.
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        socket.write_all(b":srv CAP * LS :server-time\r\n").unwrap();
        let requests: Vec<String> = (0..3).map(|_| read_client_line(&mut lines)).collect();
        assert!(requests.contains(&"CAP END".to_owned()), "{requests:?}");
        assert!(!requests.iter().any(|line| line.starts_with("CAP REQ")));
        socket
            .write_all(b":srv 001 alice :Welcome\r\n:srv 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
                .write_all(b":alice!u@h JOIN #test\r\n@batch=h2 :bob!u@h PRIVMSG #test :alice: stale reference\r\n")
                .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let options = Ircv3Options {
        batch: true,
        ..Ircv3Options::default()
    };
    let events = run_fixture(plain_config(port, options), |events| {
        replay_flags(events).len() == 9
    });
    let owned = |pairs: &[(&str, bool)]| -> Vec<(String, bool)> {
        pairs
            .iter()
            .map(|(text, replayed)| ((*text).to_owned(), *replayed))
            .collect()
    };
    assert_eq!(
        replay_flags(&events),
        owned(&[
            ("alice: old", true),
            ("alice: live between", false),
            ("alice: nested old", true),
            ("alice: unknown type", false),
            ("alice: other case", false),
            ("alice: after end", false),
            ("alice: evicted old", true),
            ("alice: before del", true),
            ("alice: after del", false),
        ])
    );
    // server-time was not requested, so its tag is ignored.
    assert!(
        channel_messages(&events)
            .iter()
            .all(|(_, time)| time.is_none())
    );
    // Negotiated framing stays out of the server log but in the transcript.
    let before_del = events
        .iter()
        .position(|event| matches!(event, Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) if line.contains("DEL")))
        .unwrap_or(events.len());
    assert!(batch_server_lines(&events[..before_del]).is_empty());
    assert!(events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::Wire { direction: WireDirection::Received, line, .. }) if line.contains("BATCH +H1"))));

    let events = run_fixture(plain_config(port, options), |events| {
        replay_flags(events).len() == 1
    });
    server.join().unwrap();
    assert_eq!(
        replay_flags(&events),
        owned(&[("alice: stale reference", false)])
    );
}

#[test]
fn unsolicited_history_batches_keep_their_compatibility_handling() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let initial: Vec<String> = (0..3).map(|_| read_client_line(&mut lines)).collect();
        assert_eq!(initial[0], "CAP END", "batch off: nothing is negotiated");
        socket
            .write_all(b":srv 001 alice :Welcome\r\n:srv 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket.write_all(b":alice!u@h JOIN #test\r\n").unwrap();
        socket.write_all(BATCH_TRAFFIC).unwrap();
        let _ = read_client_line(&mut lines);
    });
    let events = run_fixture(plain_config(port, Ircv3Options::default()), |events| {
        replay_flags(events).len() == 6
    });
    server.join().unwrap();
    // Same classification as before the option existed.
    assert_eq!(
        replay_flags(&events),
        [
            ("alice: old", true),
            ("alice: live between", false),
            ("alice: nested old", true),
            ("alice: unknown type", false),
            ("alice: other case", false),
            ("alice: after end", false),
        ]
        .map(|(text, replayed)| (text.to_owned(), replayed))
    );
    // Unsolicited framing lines still reach the server log as before.
    assert_eq!(
        batch_server_lines(&events),
        [
            ":srv BATCH +H1 CHATHISTORY #test",
            ":srv BATCH +n1 EXAMPLE.COM/NESTED",
            ":srv BATCH +u1 EXAMPLE.COM/UNKNOWN",
            ":srv BATCH -n1",
            ":srv BATCH -u1",
            ":srv BATCH -H1",
        ]
    );
}

fn avatar_events(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Metadata(crate::MetadataEvent::UserAvatar { nickname, url })
            | Event::Metadata(crate::MetadataEvent::PeerAvatar { nickname, url }) => {
                Some(format!("{nickname}={}", url.as_deref().unwrap_or("-")))
            }
            Event::Metadata(crate::MetadataEvent::AvatarMoved { from, to }) => {
                Some(format!("{from}->{to}"))
            }
            Event::Metadata(crate::MetadataEvent::AvatarsReset) => Some("reset".into()),
            _ => None,
        })
        .collect()
}

#[test]
fn metadata_avatars_follow_subscription_updates_and_withdrawal() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        socket
            .write_all(b":srv CAP * LS :batch draft/metadata-2=max-subs=10 metadata-notify\r\n")
            .unwrap();
        let requests: Vec<String> = (0..3).map(|_| read_client_line(&mut lines)).collect();
        assert!(
            requests.contains(&"CAP REQ batch".to_owned()),
            "{requests:?}"
        );
        assert!(
            !requests.iter().any(|line| line.contains("metadata")),
            "metadata waits for batch: {requests:?}"
        );
        socket.write_all(b":srv CAP * ACK :batch\r\n").unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP REQ draft/metadata-2");
        socket
            .write_all(b":srv CAP * ACK :draft/metadata-2\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP END");
        // Our own metadata arrives in the registration burst.
        socket
            .write_all(
                b":srv 001 alice :Welcome\r\n\
:srv BATCH +r metadata alice\r\n\
@batch=r :srv METADATA alice avatar * :https://example.com/me.png\r\n\
:srv BATCH -r\r\n\
:srv 376 alice :End\r\n",
            )
            .unwrap();
        // The subscription goes out at 001, before the configured JOIN.
        assert_eq!(read_client_line(&mut lines), "METADATA * SUB avatar");
        assert_eq!(read_client_line(&mut lines), "METADATA * GET avatar");
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":srv 770 alice avatar\r\n\
:alice!u@h JOIN #test\r\n\
:srv 353 alice = #test :alice bob @carol\r\n\
:srv 366 alice #test :End\r\n\
:srv BATCH +m metadata #test\r\n\
@batch=m :srv METADATA bob avatar * :https://example.com/bob/{size}\r\n\
@batch=m :srv METADATA carol display-name * :Carol\r\n\
@batch=m :srv METADATA #test avatar * :https://example.com/room.png\r\n\
:srv BATCH -m\r\n\
:srv 774 alice #test 1\r\n",
            )
            .unwrap();
        // After the server's delay the client asks once.
        assert_eq!(read_client_line(&mut lines), "METADATA #test SYNC");
        socket
            .write_all(
                b":srv BATCH +s metadata #test\r\n\
@batch=s :srv METADATA carol avatar * :https://example.com/c.png\r\n\
:srv BATCH -s\r\n\
:bob!u@h METADATA bob avatar * :https://example.com/bob2.png\r\n\
:bob!u@h NICK bobby\r\n\
:carol!u@h PART #test :bye\r\n\
:bobby!u@h QUIT :gone\r\n\
:srv CAP alice DEL :batch\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP REQ -draft/metadata-2");
        socket
            .write_all(
                b":srv CAP alice ACK :-draft/metadata-2\r\n\
:srv METADATA dave avatar * :https://example.com/late.png\r\n\
:dave!u@h PRIVMSG #test :after\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let options = Ircv3Options {
        batch: true,
        metadata: true,
        ..Ircv3Options::default()
    };
    let events = run_fixture(plain_config(port, options), |events| {
        channel_messages(events).len() == 1
    });
    server.join().unwrap();
    assert_eq!(
        avatar_events(&events),
        [
            "alice=https://example.com/me.png",
            "bob=https://example.com/bob/{size}",
            "carol=https://example.com/c.png",
            "bob=https://example.com/bob2.png",
            "bob->bobby",
            "carol=-",
            "bobby=-",
            "reset",
        ]
    );
    // Metadata is neither chat nor server log; only the transcript has it.
    assert_eq!(channel_messages(&events).len(), 1);
    let reset = events
        .iter()
        .position(|event| matches!(event, Event::Metadata(crate::MetadataEvent::AvatarsReset)))
        .unwrap();
    for event in &events[..reset] {
        if let Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) = event {
            assert!(
                !line.contains("METADATA") && !line.contains(" 770 ") && !line.contains(" 774 "),
                "{line}"
            );
        }
    }
    // After withdrawal a METADATA line is ordinary server traffic again.
    assert!(events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) if line.contains("late.png"))));
}

#[test]
fn kvirc_peer_avatars_are_exchanged_by_url_only() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // The peer's lines are what KVIrc 5.2 sends (see peer_avatar.rs).
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        // No capability is needed.
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        let user = read_client_line(&mut lines);
        assert!(user.starts_with("USER alice 0 * "), "{user:?}");
        assert!(user.ends_with("\u{3}4\u{f}CayenChat"), "{user:?}");
        socket
            .write_all(b":srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        // NAMES has no realname: nobody is asked about until they speak,
        // and whoever queries us is queried in return (no lookup first).
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice kv @bob carol\r\n\
:srv.example 366 alice #test :End\r\n\
:kv!u@h PRIVMSG alice :\x01AVATAR\x01\r\n\
:kv!u@h PRIVMSG #test :hello\r\n",
            )
            .unwrap();
        let mut sent = [read_client_line(&mut lines), read_client_line(&mut lines)];
        sent.sort();
        assert_eq!(
            sent,
            [
                "NOTICE kv :\u{1}AVATAR https://example.com/alice.png\u{1}".to_owned(),
                "PRIVMSG kv \u{1}AVATAR\u{1}".to_owned(),
            ]
        );
        socket
            .write_all(
                b":kv!u@h NOTICE alice :\x01AVATAR https://example.com/kv.png M\x01\r\n\
:bob!u@h NOTICE #test :\x01AVATAR bob.png 20480\x01\r\n\
:carol!u@h NOTICE alice :\x01AVATAR\x01\r\n\
:bob!u@h PRIVMSG #test :after\r\n",
            )
            .unwrap();
        // A file offer is never fetched by DCC.
        let next = read_client_line(&mut lines);
        assert!(
            !next.contains("DCC") && !next.contains("bob.png"),
            "{next:?}"
        );
    });
    let mut config = plain_config(
        port,
        Ircv3Options {
            peer_avatars: true,
            ..Ircv3Options::default()
        },
    );
    config.shared_avatar = Some("https://example.com/alice.png".into());
    let events = run_fixture(config, |events| {
        channel_messages(events).len() == 2 && !avatar_events(events).is_empty()
    });
    server.join().unwrap();
    // A file offer or an empty answer is reported as "no picture": the
    // application keeps names, so it must hear that a picture is gone.
    assert_eq!(
        avatar_events(&events),
        ["kv=https://example.com/kv.png", "bob=-", "carol=-"]
    );
    assert_eq!(
        channel_messages(&events)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        ["hello", "after"]
    );
    // Protocol traffic is neither chat nor server log.
    for event in &events {
        match event {
            Event::Message(crate::MessageEvent::PrivateMessage { text, .. }) => {
                panic!("private row: {text:?}")
            }
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line))
            | Event::Diagnostic(crate::DiagnosticEvent::CtcpLine(line)) => assert!(
                !line.contains("AVATAR") && !line.contains(" 352 ") && !line.contains(" 315 "),
                "{line}"
            ),
            _ => {}
        }
    }
}

#[test]
fn a_reconnect_gives_a_remembered_mask_its_picture_and_asks_once() {
    let cache = PeerAvatarCache::default();
    let config = |port: u16| {
        let mut config = plain_config(
            port,
            Ircv3Options {
                peer_avatars: true,
                ..Ircv3Options::default()
            },
        );
        config.peer_avatar_cache = cache.clone();
        config
    };
    // The first connection: kv speaks, is looked up, queried and answers.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        read_client_line(&mut lines);
        socket
            .write_all(b":srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice kv\r\n\
:srv.example 366 alice #test :End\r\n\
:kv!~kv@host1.example.org PRIVMSG #test :hello\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "WHO kv");
        socket
            .write_all(
                b":srv.example 352 alice #test ~kv host1.example.org srv.example kv H :0 \x034\x0fKv\r\n\
:srv.example 315 alice kv :End of /WHO list.\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "PRIVMSG kv \u{1}AVATAR\u{1}");
        socket
            .write_all(
                b":kv!~kv@host1.example.org NOTICE alice :\x01AVATAR https://example.com/kv.png M\x01\r\n",
            )
            .unwrap();
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let events = run_fixture(config(port), |events| !avatar_events(events).is_empty());
    server.join().unwrap();
    assert_eq!(avatar_events(&events), ["kv=https://example.com/kv.png"]);
    assert_eq!(cache.len(), 1);
    // The second connection: the same user returns from another host of the
    // same domain. The picture is there at once, without a WHO, and one
    // query still goes out so his later change reaches us (#612).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        read_client_line(&mut lines);
        socket
            .write_all(b":srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice\r\n\
:srv.example 366 alice #test :End\r\n\
:KV!kv@host9.example.org JOIN #test\r\n\
:KV!kv@host9.example.org PRIVMSG #test :back\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "PRIVMSG KV \x01AVATAR\x01");
        socket
            .write_all(
                b":KV!kv@host9.example.org NOTICE alice :\x01AVATAR https://example.com/kv2.png M\x01\r\n",
            )
            .unwrap();
        let next = read_client_line(&mut lines);
        assert!(next.starts_with("QUIT"), "asked again: {next:?}");
    });
    let events = run_fixture(config(port), |events| {
        avatar_events(events).len() == 2 && !channel_messages(events).is_empty()
    });
    server.join().unwrap();
    assert_eq!(
        avatar_events(&events),
        [
            "KV=https://example.com/kv.png",
            "KV=https://example.com/kv2.png"
        ]
    );
}

#[test]
fn ircnet_who_reply_with_server_id_leads_to_an_avatar_query() {
    let (port, server) = spawn_fake_server(Duration::from_secs(10), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        read_client_line(&mut lines);
        socket
            .write_all(
                b":srv.example 042 alice 392LAGUR7 :your unique ID\r\n\
:srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice kv\r\n\
:srv.example 366 alice #test :End\r\n\
:kv!u@h PRIVMSG #test :hello\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "WHO kv");
        socket
            .write_all(
                b":srv.example 352 alice * ~kv host srv.example kv H :0 392L \\x034\\x03Kv\r\n\
:srv.example 315 alice kv :End of /WHO list.\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "PRIVMSG kv \u{1}AVATAR\u{1}");
        socket
            .write_all(b":kv!u@h NOTICE alice :\x01AVATAR https://example.com/kv.png M\x01\r\n")
            .unwrap();
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let config = plain_config(
        port,
        Ircv3Options {
            peer_avatars: true,
            ..Ircv3Options::default()
        },
    );
    let events = run_fixture(config, |events| !avatar_events(events).is_empty());
    server.join().unwrap();
    assert_eq!(avatar_events(&events), ["kv=https://example.com/kv.png"]);
}

#[test]
fn a_who_reply_after_a_reconnect_restores_the_picture_and_asks_once() {
    let cache = PeerAvatarCache::default();
    let config = |port: u16| {
        let mut config = plain_config(
            port,
            Ircv3Options {
                peer_avatars: true,
                ..Ircv3Options::default()
            },
        );
        config.peer_avatar_cache = cache.clone();
        config
    };
    // The first connection: kv is queried and answers.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        read_client_line(&mut lines);
        socket
            .write_all(b":srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice kv\r\n\
:srv.example 366 alice #test :End\r\n\
:kv!~kv@host1.example.org PRIVMSG #test :hello\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "WHO kv");
        socket
            .write_all(
                b":srv.example 352 alice #test ~kv host1.example.org srv.example kv H :0 \x034\x0fKv\r\n\
:srv.example 315 alice kv :End of /WHO list.\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "PRIVMSG kv \u{1}AVATAR\u{1}");
        socket
            .write_all(
                b":kv!~kv@host1.example.org NOTICE alice :\x01AVATAR https://example.com/kv.png M\x01\r\n",
            )
            .unwrap();
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let events = run_fixture(config(port), |events| !avatar_events(events).is_empty());
    server.join().unwrap();
    assert_eq!(avatar_events(&events), ["kv=https://example.com/kv.png"]);
    // The second connection: kv is already in the channel and only a WHO
    // reply (someone else's, marked) tells his mask. The picture comes back
    // at once and he is asked once (#612).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        read_client_line(&mut lines);
        socket
            .write_all(b":srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice kv\r\n\
:srv.example 366 alice #test :End\r\n\
:srv.example 352 alice #test ~kv host9.example.org srv.example kv H :0 \x034\x0fKv\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "PRIVMSG kv \x01AVATAR\x01");
        socket
            .write_all(
                b":kv!~kv@host9.example.org NOTICE alice :\x01AVATAR https://example.com/kv2.png M\x01\r\n",
            )
            .unwrap();
        let next = read_client_line(&mut lines);
        assert!(next.starts_with("QUIT"), "{next:?}");
    });
    let events = run_fixture(config(port), |events| avatar_events(events).len() == 2);
    server.join().unwrap();
    assert_eq!(
        avatar_events(&events),
        [
            "kv=https://example.com/kv.png",
            "kv=https://example.com/kv2.png"
        ]
    );
}

#[test]
fn remembered_pictures_follow_the_servers_casemapping() {
    let cache = PeerAvatarCache::default();
    let config = |port: u16| {
        let mut config = plain_config(
            port,
            Ircv3Options {
                peer_avatars: true,
                ..Ircv3Options::default()
            },
        );
        config.peer_avatar_cache = cache.clone();
        config
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        read_client_line(&mut lines);
        socket
            .write_all(
                b":srv.example 005 alice CASEMAPPING=ascii :are supported\r\n\
:srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice bo[b\r\n\
:srv.example 366 alice #test :End\r\n\
:bo[b!~u@host1.example.org PRIVMSG #test :hello\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "WHO bo[b");
        socket
            .write_all(
                b":srv.example 352 alice #test ~u host1.example.org srv.example bo[b H :0 \x034\x0fBob\r\n\
:srv.example 315 alice bo[b :End of /WHO list.\r\n",
            )
            .unwrap();
        assert_eq!(
            read_client_line(&mut lines),
            "PRIVMSG bo[b \u{1}AVATAR\u{1}"
        );
        socket
            .write_all(
                b":bo[b!~u@host1.example.org NOTICE alice :\x01AVATAR https://example.com/b.png M\x01\r\n",
            )
            .unwrap();
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let events = run_fixture(config(port), |events| !avatar_events(events).is_empty());
    server.join().unwrap();
    assert_eq!(avatar_events(&events), ["bo[b=https://example.com/b.png"]);
    // Under ASCII `bo{b` is another person, so the same user and host do
    // not restore the picture: he is looked up.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // The WHO follows the message after the probe interval; the client may
    // quit only once the server has read it.
    let who_seen = Arc::new(AtomicBool::new(false));
    let server_who_seen = Arc::clone(&who_seen);
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        read_client_line(&mut lines);
        socket
            .write_all(
                b":srv.example 005 alice CASEMAPPING=ascii :are supported\r\n\
:srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice\r\n\
:srv.example 366 alice #test :End\r\n\
:bo{b!~u@host9.example.org JOIN #test\r\n\
:bo{b!~u@host9.example.org PRIVMSG #test :hello\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "WHO bo{b");
        server_who_seen.store(true, Ordering::SeqCst);
        assert!(read_client_line(&mut lines).starts_with("QUIT"));
    });
    let events = run_fixture(config(port), |events| {
        !channel_messages(events).is_empty() && who_seen.load(Ordering::SeqCst)
    });
    server.join().unwrap();
    assert!(
        avatar_events(&events).is_empty(),
        "{:?}",
        avatar_events(&events)
    );
}

#[test]
fn ctcp_requests_are_answered_privately_and_shown_readably() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        read_client_line(&mut lines);
        socket
            .write_all(b":srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice bob carol\r\n\
:srv.example 366 alice #test :End\r\n\
:bob!u@h PRIVMSG alice :\x01VERSION\x01\r\n\
:carol!u@h PRIVMSG #test :\x01TIME\x01\r\n\
:bob!u@h PRIVMSG alice :\x01PING 1727490000\x01\r\n\
:bob!u@h PRIVMSG #test :\x01ACTION waves\x01\r\n\
:bob!u@h PRIVMSG #test :hello\r\n",
            )
            .unwrap();
        assert_eq!(
            read_client_line(&mut lines),
            concat!(
                "NOTICE bob :\u{1}VERSION CayenChat ",
                env!("CARGO_PKG_VERSION"),
                "\u{1}"
            )
        );
        assert_eq!(
            read_client_line(&mut lines),
            "NOTICE bob :\u{1}PING 1727490000\u{1}"
        );
        // The channel request is not answered.
        let next = read_client_line(&mut lines);
        assert!(next.is_empty() || next.starts_with("QUIT"), "{next:?}");
    });
    let config = plain_config(port, Ircv3Options::default());
    let events = run_fixture(config, |events| channel_messages(events).len() == 2);
    server.join().unwrap();
    assert_eq!(
        channel_messages(&events)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        ["\u{1}ACTION waves\u{1}", "hello"]
    );
    let shown: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Diagnostic(crate::DiagnosticEvent::CtcpLine(line)) => Some(line.as_str()),
            Event::Message(crate::MessageEvent::PrivateMessage { text, .. }) => {
                panic!("private row: {text:?}")
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        shown,
        [
            "CTCP VERSION request from bob",
            "CTCP TIME request from carol to #test (not answered)",
            "CTCP PING request from bob",
        ]
    );
}

#[test]
fn peer_avatars_off_leaves_ctcp_avatar_unanswered() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        assert_eq!(read_client_line(&mut lines), "CAP END");
        assert_eq!(read_client_line(&mut lines), "NICK alice");
        // No mark, even with a URL configured.
        let user = read_client_line(&mut lines);
        assert!(user.ends_with(" CayenChat"), "{user:?}");
        socket
            .write_all(b":srv.example 001 alice :Welcome\r\n:srv.example 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
:srv.example 353 alice = #test :alice kv\r\n\
:srv.example 366 alice #test :End\r\n\
:kv!u@h PRIVMSG alice :\x01AVATAR\x01\r\n\
:kv!u@h PRIVMSG #test :hello\r\n",
            )
            .unwrap();
        // Nothing is answered or looked up.
        let next = read_client_line(&mut lines);
        assert!(next.is_empty() || next.starts_with("QUIT"), "{next:?}");
    });
    let mut config = plain_config(port, Ircv3Options::default());
    config.shared_avatar = Some("https://example.com/alice.png".into());
    let events = run_fixture(config, |events| channel_messages(events).len() == 1);
    server.join().unwrap();
    assert!(avatar_events(&events).is_empty());
    assert!(events.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::CtcpLine(line)) if line == "CTCP AVATAR request from kv (not answered)")));
}

#[test]
fn the_configured_realname_is_registered_with_the_avatar_mark_only_on_the_wire() {
    let mut config = plain_config(6667, Ircv3Options::default());
    assert_eq!(
        config.wire_realname(),
        "CayenChat",
        "unset keeps the default"
    );
    config.realname = "   ".into();
    assert_eq!(config.wire_realname(), "CayenChat", "blank is unset");
    config.realname = " Alice Liddell ".into();
    assert_eq!(config.wire_realname(), "Alice Liddell");
    config.ircv3.peer_avatars = true;
    config.shared_avatar = Some("https://example.com/a.png".into());
    assert_eq!(config.wire_realname(), "\u{3}4\u{f}Alice Liddell");
    assert_eq!(
        config.realname, " Alice Liddell ",
        "the setting stays clean"
    );
    assert_eq!(
        peer_avatar::without_mark(&config.wire_realname()),
        "Alice Liddell"
    );
    assert!(config.validate().is_ok());
    config.encoding = "ISO-2022-JP".into();
    assert!(
        !config.advertises_avatar(),
        "SI does not survive ISO-2022-JP"
    );
    assert_eq!(
        config.wire_realname(),
        "\u{2}\u{16}\u{16}\u{2}Alice Liddell",
        "the invisible mark instead"
    );
    config.shared_avatar = None;
    assert_eq!(config.wire_realname(), "Alice Liddell");
    assert!(config.validate().is_ok());
    config.realname = "\\x034\\x03Alice".into();
    assert_eq!(config.wire_realname(), "\\x034\\x03Alice", "sent as typed");
    config.shared_avatar = Some("https://example.com/a.png".into());
    config.encoding = "UTF-8".into();
    config.realname = "a\r\nQUIT".into();
    assert!(config.validate().is_err());
    assert!(
        Connection::connect(config)
            .err()
            .is_some_and(|error| error.contains("line breaks"))
    );
}

/// Serves registration with the capabilities in `offer`, then runs
/// `script` and quits. Returns the client's USER line.
fn setname_server(
    offer: &'static str,
    script: impl FnOnce(&mut dyn FnMut(&str), &mut BufReader<std::net::TcpStream>) + Send + 'static,
) -> (u16, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        let mut send = |text: &str| socket.write_all(text.as_bytes()).unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        send(&format!(":srv CAP * LS :{offer}\r\n"));
        let registration: Vec<String> = (0..2).map(|_| read_client_line(&mut lines)).collect();
        let mut user = registration
            .iter()
            .find(|line| line.starts_with("USER "))
            .cloned();
        loop {
            let line = read_client_line(&mut lines);
            if let Some(cap) = line.strip_prefix("CAP REQ ") {
                send(&format!(":srv CAP * ACK :{cap}\r\n"));
            } else if line == "CAP END" {
                break;
            } else if line.starts_with("USER ") {
                user = Some(line);
            }
        }
        send(":srv 001 alice :Welcome\r\n");
        script(&mut send, &mut lines);
        user.expect("USER was sent")
    });
    (port, server)
}

fn wait_for(connection: &mut Connection, want: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match connection.try_recv() {
            Some(event) if want(&event) => return event,
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
    panic!("event did not arrive");
}

fn setname_options() -> Ircv3Options {
    Ircv3Options {
        server_time: true,
        ..Ircv3Options::default()
    }
}

#[test]
fn setname_changes_the_realname_and_the_server_confirms_it() {
    let (port, server) = setname_server("server-time setname", |send, lines| {
        assert_eq!(
            read_client_line(lines),
            "SETNAME :\u{3}4\u{f}Bob Builder",
            "the avatar mark of this connection is kept"
        );
        send(":alice!u@h SETNAME :\u{3}4\u{f}Bob Builder\r\n");
        // Another user's change is not ours and not shown.
        send(":bob!u@h SETNAME :Other\r\n");
        assert_eq!(read_client_line(lines), "SETNAME \u{3}4\u{f}Again");
        send(":alice!u@h SETNAME :\u{3}4\u{f}Again\r\n");
        let _ = read_client_line(lines);
    });
    let mut config = plain_config(port, setname_options());
    config.realname = "Alice".into();
    config.ircv3.peer_avatars = true;
    config.shared_avatar = Some("https://example.com/a.png".into());
    let mut connection = Connection::connect(config).unwrap();
    wait_for(&mut connection, |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
    });
    connection.set_real_name("Bob Builder").unwrap();
    assert_eq!(
        wait_for(&mut connection, |event| matches!(
            event,
            Event::Connection(crate::ConnectionEvent::RealNameChanged { .. })
        )),
        Event::Connection(crate::ConnectionEvent::RealNameChanged {
            realname: "Bob Builder".into()
        })
    );
    connection.set_real_name("Again").unwrap();
    assert_eq!(
        wait_for(&mut connection, |event| matches!(
            event,
            Event::Connection(crate::ConnectionEvent::RealNameChanged { .. })
        )),
        Event::Connection(crate::ConnectionEvent::RealNameChanged {
            realname: "Again".into()
        })
    );
    connection.disconnect().unwrap();
    assert_eq!(server.join().unwrap(), "USER alice 0 * \u{3}4\u{f}Alice");
}

#[test]
fn the_invisible_mark_is_added_only_on_iso_2022_jp_when_all_three_conditions_hold() {
    let mut config = plain_config(6667, Ircv3Options::default());
    config.realname = "Alice".into();
    config.encoding = "ISO-2022-JP".into();
    config.ircv3.peer_avatars = true;
    config.shared_avatar = Some("https://example.com/a.png".into());
    assert_eq!(config.wire_realname(), "\u{2}\u{16}\u{16}\u{2}Alice");
    assert!(config.marks_avatar_invisibly() && config.marks_avatar());
    assert!(!config.advertises_avatar());
    assert!(config.validate().is_ok());
    // The line reaches the wire with the four bytes untouched.
    let line = format!("USER alice 0 * :{}\r\n", config.wire_realname());
    let bytes = encode_strict(&line, "ISO-2022-JP").unwrap();
    assert!(
        bytes.windows(4).any(|w| w == [0x02, 0x16, 0x16, 0x02]),
        "{bytes:?}"
    );
    assert!(!bytes.contains(&0x0f) && !bytes.contains(&0x0e));
    // Each condition missing leaves the realname as it was.
    let mut off = config.clone();
    off.ircv3.peer_avatars = false;
    assert_eq!(off.wire_realname(), "Alice");
    let mut off = config.clone();
    off.shared_avatar = None;
    assert_eq!(off.wire_realname(), "Alice");
    // Typed by the user already: not doubled.
    config.realname = "\u{2}\u{16}\u{16}\u{2}Alice".into();
    assert_eq!(config.wire_realname(), "\u{2}\u{16}\u{16}\u{2}Alice");
    config.realname = "\\x034\\x03Alice".into();
    assert_eq!(config.wire_realname(), "\u{2}\u{16}\u{16}\u{2}Alice");
    // Other encodings keep KVIrc's mark.
    config.realname = "Alice".into();
    config.encoding = "UTF-8".into();
    assert_eq!(config.wire_realname(), "\u{3}4\u{f}Alice");
    assert!(!config.marks_avatar_invisibly());
}

#[test]
fn setname_on_iso_2022_jp_follows_the_invisible_mark_of_the_connection() {
    let (port, server) = setname_server("server-time setname", |send, lines| {
        assert_eq!(read_client_line(lines), "SETNAME \u{2}\u{16}\u{16}\u{2}Bob");
        send(":alice!u@h SETNAME :\u{2}\u{16}\u{16}\u{2}Bob\r\n");
        let _ = read_client_line(lines);
    });
    let mut config = plain_config(port, setname_options());
    config.realname = "Alice".into();
    config.encoding = "ISO-2022-JP".into();
    config.ircv3.peer_avatars = true;
    config.shared_avatar = Some("https://example.com/a.png".into());
    let mut connection = Connection::connect(config).unwrap();
    wait_for(&mut connection, |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
    });
    connection.set_real_name("Bob").unwrap();
    wait_for(&mut connection, |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::RealNameChanged { .. })
        )
    });
    connection.disconnect().unwrap();
    assert_eq!(
        server.join().unwrap(),
        "USER alice 0 * \u{2}\u{16}\u{16}\u{2}Alice"
    );
}

#[test]
fn setname_without_the_capability_is_reported_at_once() {
    let (port, server) = setname_server("server-time", |_, lines| {
        // Nothing may reach the server; the next line is the QUIT.
        assert!(read_client_line(lines).starts_with("QUIT"));
    });
    let mut config = plain_config(port, setname_options());
    config.realname = "Alice".into();
    let mut connection = Connection::connect(config).unwrap();
    wait_for(&mut connection, |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
    });
    connection.set_real_name("Bob").unwrap();
    assert_eq!(
        wait_for(&mut connection, |event| matches!(
            event,
            Event::Connection(crate::ConnectionEvent::RealNameFailed(_))
        )),
        Event::Connection(crate::ConnectionEvent::RealNameFailed(
            RealNameFailure::Unsupported
        ))
    );
    connection.disconnect().unwrap();
    assert_eq!(server.join().unwrap(), "USER alice 0 * Alice");
}

#[test]
fn a_rejected_setname_carries_the_servers_reason() {
    let (port, server) = setname_server("setname", |send, lines| {
        assert_eq!(read_client_line(lines), "SETNAME Bob");
        send("FAIL SETNAME INVALID_REALNAME :Real name is not valid\r\n");
        assert!(read_client_line(lines).starts_with("QUIT"));
    });
    let mut connection = Connection::connect(plain_config(port, setname_options())).unwrap();
    wait_for(&mut connection, |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
    });
    assert!(connection.set_real_name("a\nb").is_err());
    connection.set_real_name("Bob").unwrap();
    assert_eq!(
        wait_for(&mut connection, |event| matches!(
            event,
            Event::Connection(crate::ConnectionEvent::RealNameFailed(_))
        )),
        Event::Connection(crate::ConnectionEvent::RealNameFailed(
            RealNameFailure::Rejected("Real name is not valid".into())
        ))
    );
    connection.disconnect().unwrap();
    assert_eq!(server.join().unwrap(), "USER alice 0 * CayenChat");
}

#[test]
fn own_avatar_requests_and_later_joiners_follow_the_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // The server answers like Ergo 2.19 does (see spec/development.md).
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        let mut send = |text: &str| socket.write_all(text.as_bytes()).unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        send(":srv CAP * LS :batch draft/metadata-2=before-connect,max-subs=10\r\n");
        let _: Vec<String> = (0..3).map(|_| read_client_line(&mut lines)).collect();
        send(":srv CAP * ACK :batch\r\n");
        assert_eq!(read_client_line(&mut lines), "CAP REQ draft/metadata-2");
        send(":srv CAP * ACK :draft/metadata-2\r\n");
        assert_eq!(read_client_line(&mut lines), "CAP END");
        send(
            ":srv 001 alice :Welcome\r\n:srv BATCH +r metadata alice\r\n:srv BATCH -r\r\n:srv 376 alice :End\r\n",
        );
        assert_eq!(read_client_line(&mut lines), "METADATA * SUB avatar");
        assert_eq!(read_client_line(&mut lines), "METADATA * GET avatar");
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        send(
            ":srv 770 alice avatar\r\n:srv 774 * *ALL 0 :Try again later\r\n\
:srv BATCH +g metadata alice\r\n@batch=g :srv 766 alice alice avatar :Key is not set\r\n:srv BATCH -g\r\n\
:alice!u@h JOIN #test\r\n:srv 353 alice = #test :alice bob\r\n:srv 366 alice #test :End\r\n",
        );
        // Publishing, confirmed with the value the server kept.
        assert_eq!(
            read_client_line(&mut lines),
            "METADATA * SET avatar https://example.com/me.png"
        );
        send(":srv 761 alice alice avatar * :https://example.com/me.png\r\n");
        // A user who joins later is looked up after a pause; members
        // from NAMES are not.
        send(":dave!u@h JOIN #test\r\n");
        assert_eq!(read_client_line(&mut lines), "METADATA dave GET avatar");
        send(
            ":srv BATCH +d metadata dave\r\n@batch=d :srv 761 alice dave avatar * :https://example.com/d.png\r\n:srv BATCH -d\r\n",
        );
        // Removal touches only the avatar key.
        assert_eq!(read_client_line(&mut lines), "METADATA * SET avatar");
        send(":srv 766 alice alice avatar :Key deleted\r\n");
        assert_eq!(
            read_client_line(&mut lines),
            "METADATA * SET avatar https://example.com/second.png"
        );
        send("FAIL METADATA INVALID_VALUE avatar :Value is too long\r\n");
        send(":bob!u@h PRIVMSG #test :done\r\n");
        let _ = read_client_line(&mut lines);
    });
    let mut connection = Connection::connect(plain_config(
        port,
        Ircv3Options {
            batch: true,
            metadata: true,
            ..Ircv3Options::default()
        },
    ))
    .unwrap();
    // Refused on this connection until registration and the capability.
    connection
        .set_own_avatar(1, Some("https://example.com/early.png"))
        .unwrap();
    assert!(connection.set_own_avatar(9, Some("bad\r\nQUIT")).is_err());
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut seen = Vec::new();
    let mut names = false;
    let mut ready = false;
    while Instant::now() < deadline {
        let Some(event) = connection.try_recv() else {
            thread::sleep(Duration::from_millis(10));
            continue;
        };
        match &event {
            Event::Metadata(crate::MetadataEvent::MetadataReady) => ready = true,
            Event::Roster(crate::RosterEvent::Names { .. }) if ready && !names => {
                names = true;
                connection
                    .set_own_avatar(2, Some("https://example.com/me.png"))
                    .unwrap();
            }
            Event::Metadata(crate::MetadataEvent::UserAvatar { nickname, .. })
                if nickname == "dave" =>
            {
                connection.set_own_avatar(3, None).unwrap();
            }
            Event::Metadata(crate::MetadataEvent::OwnAvatar {
                request: Some(3), ..
            }) => connection
                .set_own_avatar(4, Some("https://example.com/second.png"))
                .unwrap(),
            Event::Message(crate::MessageEvent::ChannelMessage { .. }) => {
                seen.push(event);
                break;
            }
            _ => {}
        }
        seen.push(event);
    }
    connection.disconnect().unwrap();
    server.join().unwrap();
    let own: Vec<_> = seen
        .iter()
        .filter(|event| {
            matches!(
                event,
                Event::Metadata(crate::MetadataEvent::OwnAvatar { .. })
                    | Event::Metadata(crate::MetadataEvent::OwnAvatarFailed { .. })
            )
        })
        .cloned()
        .collect();
    assert_eq!(
        own,
        [
            Event::Metadata(crate::MetadataEvent::OwnAvatarFailed {
                request: 1,
                failure: AvatarRequestFailure::Unavailable
            }),
            Event::Metadata(crate::MetadataEvent::OwnAvatar {
                url: None,
                request: None
            }),
            Event::Metadata(crate::MetadataEvent::OwnAvatar {
                url: Some("https://example.com/me.png".into()),
                request: Some(2)
            }),
            Event::Metadata(crate::MetadataEvent::OwnAvatar {
                url: None,
                request: Some(3)
            }),
            Event::Metadata(crate::MetadataEvent::OwnAvatarFailed {
                request: 4,
                failure: AvatarRequestFailure::Rejected {
                    code: "INVALID_VALUE".into(),
                    description: "Value is too long".into()
                }
            }),
        ]
    );
    assert_eq!(
        avatar_events(&seen),
        [
            "alice=https://example.com/me.png",
            "dave=https://example.com/d.png",
            "alice=-",
        ]
    );
    // Metadata never becomes a chat row or a server-log line.
    assert!(!seen.iter().any(|event| matches!(event,
            Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) if line.contains("METADATA") || line.contains(" 76"))));
}

#[test]
fn metadata_without_batch_brings_batch_along_or_stays_off() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        for metadata in [false, true] {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut lines = BufReader::new(socket.try_clone().unwrap());
            let first = read_client_line(&mut lines);
            if !metadata {
                // Everything off: the plain registration of old.
                assert_eq!(first, "CAP END");
            } else {
                assert_eq!(first, "CAP LS 302");
                socket
                    .write_all(b":srv CAP * LS :batch draft/metadata-2 server-time\r\n")
                    .unwrap();
                let requests: Vec<String> = (0..4).map(|_| read_client_line(&mut lines)).collect();
                assert!(
                    requests.contains(&"CAP REQ server-time".to_owned()),
                    "{requests:?}"
                );
                assert!(
                    requests.contains(&"CAP REQ batch".to_owned()),
                    "{requests:?}"
                );
                // Batch declined: metadata is never requested alone.
                socket
                    .write_all(b":srv CAP * ACK :server-time\r\n:srv CAP * NAK :batch\r\n")
                    .unwrap();
                assert_eq!(read_client_line(&mut lines), "CAP END");
            }
            socket
                .write_all(
                    b":srv 001 alice :Welcome\r\n:srv 376 alice :End\r\n\
:srv METADATA bob avatar * :https://example.com/b.png\r\n\
:bob!u@h PRIVMSG #test :hi\r\n",
                )
                .unwrap();
            loop {
                let next = read_client_line(&mut lines);
                assert!(!next.starts_with("METADATA"), "{next}");
                if next == "JOIN #test" {
                    break;
                }
            }
            let _ = read_client_line(&mut lines);
        }
    });
    for options in [
        Ircv3Options::default(),
        // Metadata with batch off: batch is asked for as its
        // prerequisite; declined, so no metadata either.
        Ircv3Options {
            server_time: true,
            metadata: true,
            ..Ircv3Options::default()
        },
    ] {
        let events = run_fixture(plain_config(port, options), |events| {
            channel_messages(events).len() == 1
        });
        assert!(avatar_events(&events).is_empty());
    }
    server.join().unwrap();
}

#[test]
fn messages_are_limited_by_the_line_the_recipient_gets() {
    let message = |text: &str| Outgoing::Message {
        target: "#test".into(),
        conversation: None,
        text: text.into(),
        display_text: text.into(),
        notice: false,
        encoder: None,
    };
    // `PRIVMSG #test ` is 14 bytes and CRLF 2. A one-word text goes without
    // the colon, which the server adds when relaying, so it counts as a byte.
    let prefix = relay::OwnMask::default().prefix_bytes("alice", "UTF-8");
    let room = 512 - prefix - 16;
    let exact = "x".repeat(room - 1);
    assert!(validate_outgoing_relayed(&message(&exact), "UTF-8", prefix).is_ok());
    let error =
        validate_outgoing_relayed(&message(&format!("{exact}x")), "UTF-8", prefix).unwrap_err();
    assert!(error.contains("too long"), "{error}");
    // With a space the colon is on the wire already, so the limit is the same.
    let spaced = format!("x {}", "x".repeat(room - 3));
    assert_eq!(spaced.len(), room - 1);
    assert!(validate_outgoing_relayed(&message(&spaced), "UTF-8", prefix).is_ok());
    assert!(validate_outgoing_relayed(&message(&format!("{spaced}x")), "UTF-8", prefix).is_err());
    // NOTICE is a byte shorter than PRIVMSG.
    let notice = |text: &str| Outgoing::Message {
        target: "#test".into(),
        conversation: None,
        text: text.into(),
        display_text: text.into(),
        notice: true,
        encoder: None,
    };
    assert!(validate_outgoing_relayed(&notice(&"x".repeat(room)), "UTF-8", prefix).is_ok());
    assert!(validate_outgoing_relayed(&notice(&"x".repeat(room + 1)), "UTF-8", prefix).is_err());
    // Without the prefix only the command itself is limited.
    assert!(validate_outgoing(&message(&format!("{exact}x")), "UTF-8").is_ok());
    assert!(validate_outgoing(&message(&"x".repeat(495)), "UTF-8").is_ok());
    assert!(validate_outgoing(&message(&"x".repeat(496)), "UTF-8").is_err());

    // A known, shorter mask leaves more room.
    let mut mask = relay::OwnMask::default();
    mask.observe(&":alice!u@h.example JOIN #test".parse().unwrap(), "alice");
    let known = mask.prefix_bytes("alice", "UTF-8");
    assert!(known < prefix);
    let longer = "x".repeat(512 - known - 17);
    assert!(validate_outgoing_relayed(&message(&longer), "UTF-8", known).is_ok());
    assert!(validate_outgoing_relayed(&message(&longer), "UTF-8", prefix).is_err());

    // ISO-2022-JP counts the converted text: each kana takes 2 bytes plus
    // the escape sequences, fewer than UTF-8's 3.
    let kana = "あ".repeat(150);
    assert!(validate_outgoing_relayed(&message(&kana), "ISO-2022-JP", prefix).is_ok());
    assert!(validate_outgoing_relayed(&message(&kana), "UTF-8", prefix).is_err());
}

#[test]
fn a_queued_message_keeps_the_encoding_it_was_accepted_with() {
    let kana = "あ".repeat(145);
    let charsets = ChannelCharsets::new(&[ChannelEncoding {
        channel: "#test".into(),
        decode: None,
        encode: Some("Shift_JIS".into()),
        char_refs: None,
    }])
    .unwrap();
    let prefix = relay::OwnMask::default().prefix_bytes("alice", "UTF-8");
    let accepted = |encoder| Outgoing::Message {
        target: "#test".into(),
        conversation: None,
        text: kana.clone(),
        display_text: kana.clone(),
        notice: false,
        encoder,
    };
    let live = |outgoing: &Outgoing| {
        let wire = Wire {
            label: "UTF-8",
            charsets: Some(&charsets),
        };
        validate_outgoing_relayed(outgoing, wire, prefix)
    };
    // Accepted as Shift_JIS (290 bytes), then the channel goes back to the
    // server's UTF-8: the message is still judged, and written, as accepted.
    let pinned = accepted(charsets.encoder("#test"));
    charsets.set("#test", None, None, None).unwrap();
    assert!(live(&pinned).is_ok());
    // Accepted as UTF-8 (435 bytes), then Shift_JIS is set: still too long.
    charsets
        .set("#test", None, Some("Shift_JIS"), None)
        .unwrap();
    assert!(live(&accepted(None)).is_err());
}

#[test]
fn a_replayed_line_with_an_old_mask_does_not_change_the_prefix() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let long_host = "h".repeat(100);
    let host = long_host.clone();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        register_with(
            &mut socket,
            &mut lines,
            "echo-message labeled-response batch message-tags server-time",
            "NETWORK=t",
        );
        // The host we have now, then history and playback written with an
        // old, short mask of ours, then live traffic to wait for.
        socket
            .write_all(
                format!(
                    ":srv 396 alice {host} :is now your displayed host\r\n\
                     :srv BATCH +h chathistory #test\r\n\
                     @batch=h :alice!old@short PRIVMSG #test :earlier\r\n\
                     :srv BATCH -h\r\n\
                     :srv BATCH +p znc.in/playback\r\n\
                     @batch=p :alice!old@short PRIVMSG #test :played\r\n\
                     :srv BATCH -p\r\n\
                     :bob!b@c PRIVMSG #test :live\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let mut connection = Connection::connect(plain_config(port, sending_options())).unwrap();
    wait_for(&mut connection, |e| {
        matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. }))
    });
    wait_for(
        &mut connection,
        |e| matches!(e, Event::Message(crate::MessageEvent::ChannelMessage { text, .. }) if text == "live"),
    );
    let prefix = relay::published(&connection.relay_prefix);
    assert_eq!(prefix, 4 + "alice".len() + "u".len() + long_host.len());
    connection.disconnect().unwrap();
    server.join().unwrap();
}

#[test]
fn channel_keys_stay_out_of_the_transcript_and_mode_activity() {
    let parse = |line: &str| line.parse::<IrcMessage>().unwrap();
    for (line, expected) in [
        (
            ":op!u@h MODE #chan +k review-key",
            ":op!u@h MODE #chan +k [redacted]",
        ),
        (
            ":op!u@h MODE #chan +ok bob review-key",
            ":op!u@h MODE #chan +ok [redacted] [redacted]",
        ),
        (
            ":op!u@h MODE #chan -k review-key",
            ":op!u@h MODE #chan -k [redacted]",
        ),
        (
            ":srv 324 me #chan +nk review-key",
            ":srv 324 me #chan +nk [redacted]",
        ),
        (":op!u@h MODE #chan +o bob", ":op!u@h MODE #chan +o bob"),
        // A forgotten channel: the key follows a "nickname".
        ("MODE alice +k review-key", "MODE alice +k [redacted]"),
        ("MODE alice k review-key", "MODE alice k [redacted]"),
        (
            "MODE alice +s +k review-key",
            "MODE alice +s [redacted] [redacted]",
        ),
        (
            "MODE alice o k review-key",
            "MODE alice o [redacted] [redacted]",
        ),
        (
            ":srv MODE alice o k review-key",
            ":srv MODE alice o [redacted] [redacted]",
        ),
        ("MODE alice +s +cF", "MODE alice +s +cF"),
    ] {
        let server_log = without_channel_key(&parse(line)).map(|message| message.to_string());
        assert!(!server_log.is_some_and(|log| log.contains("review-key")));
        let shown = redacted_wire_line(&parse(line), false);
        assert_eq!(redacted_wire_line(&parse(line), true), shown, "{line}");
        assert_eq!(shown, expected, "{line}");
        assert!(!shown.contains("review-key"), "{line}");
    }
    let sent = IrcMessage::from(IrcCommand::Raw(
        "MODE".into(),
        vec!["#chan".into(), "+k".into(), "review-key".into()],
    ));
    assert_eq!(redacted_wire_line(&sent, false), "MODE #chan +k [redacted]");
    assert_eq!(redacted_wire_line(&sent, true), "MODE #chan +k [redacted]");
    let modes = [
        Mode::Plus(ChannelMode::Oper, Some("bob".into())),
        Mode::Plus(ChannelMode::Key, Some("review-key".into())),
    ];
    assert_eq!(mode_words(&modes), ["+ok", "[redacted]", "[redacted]"]);
}

fn modes_of(line: &str) -> Vec<Mode<ChannelMode>> {
    let message: IrcMessage = line.parse().unwrap();
    let IrcCommand::ChannelMODE(_, modes) = message.command else {
        panic!("not a channel MODE: {line}");
    };
    modes
}

#[test]
fn mode_lines_keep_the_received_structure() {
    for (line, expected) in [
        (":a!u@h MODE #c +ooo x y z", "MODE #c +ooo x y z"),
        (":a!u@h MODE #c +ov-v x y z", "MODE #c +ov-v x y z"),
        (":a!u@h MODE #c -l+o x", "MODE #c -l+o x"),
        (":a!u@h MODE #c +l 5", "MODE #c +l 5"),
        (":a!u@h MODE #c +nt", "MODE #c +nt"),
        // Keys: every argument is hidden, wherever the key sits.
        (
            ":a!u@h MODE #c +kov key x y",
            "MODE #c +kov [redacted] [redacted] [redacted]",
        ),
        (":a!u@h MODE #c -l+k key", "MODE #c -l+k [redacted]"),
        // A later mode string reaches the parser as an argument.
        (
            ":a!u@h MODE #c +o kate +k key",
            "MODE #c +o [redacted] [redacted] [redacted]",
        ),
        (
            ":a!u@h MODE #c +o +k key",
            "MODE #c +o [redacted] [redacted]",
        ),
        (
            ":a!u@h MODE #c o kate +k key",
            "MODE #c o [redacted] [redacted] [redacted]",
        ),
        (":a!u@h MODE #c o +k key", "MODE #c o [redacted] [redacted]"),
        (":a!u@h MODE #c k key", "MODE #c k [redacted]"),
        (":a!u@h MODE #c o k key", "MODE #c o [redacted] [redacted]"),
        (
            ":a!u@h MODE #c +o kate t+k key",
            "MODE #c +o [redacted] [redacted] [redacted]",
        ),
    ] {
        let message: IrcMessage = line.parse().unwrap();
        let shown = redacted_wire_line(&message, false);
        assert_eq!(shown.split_once(' ').unwrap().1, expected, "{line}");
        assert!(!shown.contains("key"), "{line}");
        let IrcCommand::ChannelMODE(_, modes) = message.command else {
            unreachable!()
        };
        assert_eq!(
            format!("MODE #c {}", mode_words(&modes).join(" ")),
            expected,
            "{line}"
        );
    }
}

#[test]
fn received_channel_keys_reach_no_event() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(&mut socket, &mut lines, "message-tags", "NETWORK=t");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
                  :op!u@h MODE #test +k review-key\r\n\
                  :op!u@h MODE #test -l+k review-key\r\n\
                  :op!u@h MODE #test +ok bob review-key\r\n\
                  :op!u@h MODE #test -k review-key\r\n\
                  :srv 324 alice #test +nk review-key\r\n\
                  :srv NOTICE alice :done\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let events = run_fixture(plain_config(port, sending_options()), |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::Message(crate::MessageEvent::PrivateMessage { text, .. }) if text == "done"))
    });
    server.join().unwrap();
    for event in &events {
        assert!(!format!("{event:?}").contains("review-key"), "{event:?}");
    }
    assert!(events.iter().any(|event| matches!(event,
        Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line)) if line == ":srv 324 alice #test +nk [redacted]")));
    assert!(events.iter().any(|event| matches!(event,
        Event::Roster(crate::RosterEvent::ChannelActivity { kind: ChannelActivityKind::ModeChanged { modes, .. }, .. })
            if modes.contains("[redacted]"))));
}

fn privileges_of(line: &str) -> Vec<String> {
    privileges_announced(line, &[])
}

/// The privileges of `line` after the server announced `isupport` tokens.
fn privileges_announced(line: &str, isupport: &[&str]) -> Vec<String> {
    let mut table = Isupport::default();
    for token in isupport {
        let announce: IrcMessage = format!(":srv 005 me {token} :are supported")
            .parse()
            .unwrap();
        table.apply(&announce);
    }
    privilege_changes(table.mode_changes(&modes_of(line)))
        .iter()
        .map(|change| {
            let sign = if change.granted { '+' } else { '-' };
            format!("{sign}{} {}", change.mode, change.target)
        })
        .collect()
}

#[test]
fn privilege_changes_pair_arguments_with_their_modes() {
    assert_eq!(privileges_of("MODE #c +o alice"), ["+o alice"]);
    assert_eq!(
        privileges_of("MODE #c +ov-v alice bob carol"),
        ["+o alice", "+v bob", "-v carol"]
    );
    // `-l` takes no argument, though the parser gives it one.
    assert_eq!(
        privileges_of("MODE #c -l+ov alice bob"),
        ["+o alice", "+v bob"]
    );
    assert_eq!(privileges_of("MODE #c +nt-o alice"), ["-o alice"]);
    // Keys, lists and limits are paired but not kept.
    assert_eq!(
        privileges_of("MODE #c +bok *!*@h alice"),
        Vec::<String>::new()
    );
    assert_eq!(
        privileges_of("MODE #c +kov key alice bob"),
        ["+o alice", "+v bob"]
    );
    assert_eq!(privileges_of("MODE #c +lo 5 alice"), ["+o alice"]);
}

#[test]
fn a_long_mode_line_yields_no_privilege_changes() {
    let line = |count: usize| format!("MODE #c +{}{}", "o".repeat(count), " a".repeat(count));
    assert_eq!(privileges_of(&line(13)).len(), 13);
    assert_eq!(privileges_of(&line(14)), Vec::<String>::new());
    // About the longest line the codec accepts.
    assert_eq!(privileges_of(&line(5000)), Vec::<String>::new());
}

#[test]
fn privilege_changes_are_dropped_when_pairing_is_uncertain() {
    // Unknown letters have an unknown argument count.
    assert_eq!(
        privileges_of("MODE #c +Xob private-mask alice *!*@h"),
        Vec::<String>::new()
    );
    // `q` is a quiet list on some servers, `h` and `a` differ per server.
    assert_eq!(
        privileges_of("MODE #c +q *!*@quiet.invalid"),
        Vec::<String>::new()
    );
    assert_eq!(
        privileges_of("MODE #c +hao alice bob carol"),
        Vec::<String>::new()
    );
    // A missing argument, a leftover one, or a sign-less string.
    assert_eq!(privileges_of("MODE #c +ov alice"), Vec::<String>::new());
    assert_eq!(privileges_of("MODE #c o alice"), Vec::<String>::new());
    assert_eq!(privileges_of("MODE #c +s"), Vec::<String>::new());
}

#[test]
fn privilege_changes_follow_the_announced_chanmodes_and_prefix() {
    assert_eq!(
        privileges_of("MODE #c +ooo a b c"),
        ["+o a", "+o b", "+o c"]
    );
    assert_eq!(
        privileges_of("MODE #c -l+o alice"),
        ["+o alice"],
        "-l takes no argument"
    );
    assert_eq!(privileges_of("MODE #c +lk-o 5 key alice"), ["-o alice"]);
    // A PREFIX with several letters makes `h`, `a` and `q` understood
    // (they take a member), though only `o` and `v` are privileges.
    let prefix = "PREFIX=(qaohv)~&@%+";
    assert_eq!(
        privileges_announced("MODE #c +hao alice bob carol", &[prefix]),
        ["+o carol"]
    );
    // CHANMODES moves letters between types: `j` is type C (argument only
    // when set), `Z` type D (none), `q` a list here.
    let chanmodes = "CHANMODES=beIq,k,lj,imnZ";
    assert_eq!(
        privileges_announced("MODE #c +qZ-l+o mask alice", &[chanmodes]),
        ["+o alice"]
    );
    // Letters outside the announced types are unknown again.
    assert_eq!(
        privileges_announced("MODE #c +Zo alice", &["CHANMODES=beI,k,l,imn"]),
        Vec::<String>::new()
    );
    // `-PREFIX` and `-CHANMODES` go back to the defaults.
    assert_eq!(
        privileges_announced("MODE #c +ho alice bob", &[prefix, "-PREFIX"]),
        Vec::<String>::new()
    );
}

#[test]
fn arguments_the_parser_table_drops_are_still_paired_by_the_announcement() {
    // `j` takes an argument by the server's CHANMODES; the parser's table
    // gives `5:1` to `o` and would drop `mark`.
    let chanmodes = "CHANMODES=beI,k,lj,imnpst";
    assert_eq!(
        privileges_announced("MODE #c +jo 5:1 mark", &[chanmodes]),
        ["+o mark"]
    );
    assert_eq!(
        mode_words(&modes_of("MODE #c +jo 5:1 mark")).join(" "),
        "+jo 5:1 mark",
        "the display keeps every received argument"
    );
    // A surplus argument rejects the whole line, with or without `Z`.
    assert_eq!(
        privileges_announced("MODE #c +Zo mark extra", &["CHANMODES=beI,k,l,imnZ"]),
        Vec::<String>::new()
    );
    assert_eq!(privileges_of("MODE #c +o bob extra"), Vec::<String>::new());
    // A `k` announced without an argument cannot be told from a nick: no
    // privilege is read, so the key never reaches the conversation log.
    assert_eq!(
        privileges_announced("MODE #c +ko dummy-key", &["CHANMODES=beI,,l,imnpstk"]),
        Vec::<String>::new()
    );
}

#[test]
fn a_history_batch_does_not_change_the_current_members_or_their_roles() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(&mut socket, &mut lines, "batch message-tags", "NETWORK=t");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
                  :srv 353 alice = #test :alice bob\r\n\
                  :srv 366 alice #test :End of /NAMES list.\r\n\
                  :srv BATCH +past znc.in/playback #test\r\n\
                  @batch=past :op!u@h MODE #test +o bob\r\n\
                  @batch=past :old!u@h JOIN #test\r\n\
                  :srv BATCH -past\r\n\
                  :op!u@h MODE #test +v bob\r\n\
                  :live!u@h JOIN #test\r\n\
                  :srv NOTICE alice :done\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let events = run_fixture(plain_config(port, sending_options()), |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::Message(crate::MessageEvent::PrivateMessage { text, .. }) if text == "done"))
    });
    server.join().unwrap();
    let joined: Vec<_> = events
        .iter()
        .flat_map(|event| match event {
            Event::Roster(crate::RosterEvent::ChannelActivity { members, .. }) => members.iter(),
            _ => [].iter(),
        })
        .filter_map(|change| match change {
            MemberChange::Joined { nickname } => Some(nickname.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(joined, ["live"], "a replayed join adds nobody");
    let roles: Vec<_> = events
        .iter()
        .flat_map(|event| match event {
            Event::Roster(crate::RosterEvent::ChannelActivity { members, .. }) => members.iter(),
            _ => [].iter(),
        })
        .filter_map(|change| match change {
            MemberChange::Role(member) => Some((member.nickname.as_str(), member.symbol)),
            _ => None,
        })
        .collect();
    assert_eq!(
        roles,
        [("bob", Some('+'))],
        "only the live mode changes a role"
    );
    let activity: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Roster(crate::RosterEvent::ChannelActivity {
                actor,
                kind: ChannelActivityKind::Joined { .. },
                replayed,
                ..
            }) if actor != "alice" => Some((actor.as_str(), *replayed)),
            _ => None,
        })
        .collect();
    assert_eq!(activity, [("old", true), ("live", false)]);
}

#[test]
fn channel_mode_in_a_history_batch_is_marked_replayed() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(&mut socket, &mut lines, "batch message-tags", "NETWORK=t");
        socket
            .write_all(
                b":alice!u@h JOIN #test\r\n\
                  :srv BATCH +past znc.in/playback #test\r\n\
                  @batch=past :op!u@h MODE #test +o old\r\n\
                  :srv BATCH -past\r\n\
                  :op!u@h MODE #test +o live\r\n\
                  :srv MODE #test +v svc\r\n\
                  :srv NOTICE alice :done\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let events = run_fixture(plain_config(port, sending_options()), |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::Message(crate::MessageEvent::PrivateMessage { text, .. }) if text == "done"))
    });
    server.join().unwrap();
    let seen: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Roster(crate::RosterEvent::ChannelActivity {
                kind: ChannelActivityKind::ModeChanged { privileges, .. },
                replayed,
                ..
            }) => Some((privileges[0].target.as_str(), *replayed)),
            _ => None,
        })
        .collect();
    assert_eq!(seen, [("old", true), ("live", false), ("svc", false)]);
}

#[test]
fn own_join_in_a_history_batch_is_only_shown_as_replayed() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(&mut socket, &mut lines, "batch message-tags", "NETWORK=t");
        socket
            .write_all(
                b":srv BATCH +past znc.in/playback #old\r\n\
                  @batch=past :alice!u@h JOIN #old\r\n\
                  :srv BATCH -past\r\n\
                  :alice!u@h JOIN #live\r\n\
                  :srv NOTICE alice :done\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let events = run_fixture(plain_config(port, sending_options()), |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::Message(crate::MessageEvent::PrivateMessage { text, .. }) if text == "done"))
    });
    server.join().unwrap();
    let seen: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Channel(crate::ChannelEvent::Joined { channel }) => {
                Some(format!("joined {channel}"))
            }
            Event::Roster(crate::RosterEvent::ChannelActivity {
                channel,
                kind: ChannelActivityKind::Joined { .. },
                replayed,
                ..
            }) => Some(format!("activity {channel} replayed={replayed}")),
            _ => None,
        })
        .collect();
    // A past own join confirms nothing and registers no channel.
    assert_eq!(
        seen,
        [
            "joined #test",
            "activity #test replayed=false",
            "activity #old replayed=true",
            "joined #live",
            "activity #live replayed=false"
        ]
    );
}

#[test]
fn own_part_and_kick_in_a_history_batch_leave_the_current_channel_alone() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(&mut socket, &mut lines, "batch message-tags", "NETWORK=t");
        socket
            .write_all(
                b":srv BATCH +past znc.in/playback #test\r\n\
                  @batch=past :alice!u@h PART #test :oldpart\r\n\
                  @batch=past :op!u@h KICK #test alice :oldkick\r\n\
                  :srv BATCH -past\r\n\
                  :srv NOTICE alice :done\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let events = run_fixture(plain_config(port, sending_options()), |events| {
        events
            .iter()
            .any(|event| matches!(event, Event::Message(crate::MessageEvent::PrivateMessage { text, .. }) if text == "done"))
    });
    server.join().unwrap();
    let seen: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            Event::Channel(
                crate::ChannelEvent::Parted { .. } | crate::ChannelEvent::OwnParted { .. },
            ) => Some("left".to_owned()),
            Event::Roster(crate::RosterEvent::ChannelActivity {
                kind: ChannelActivityKind::Left { .. } | ChannelActivityKind::Kicked { .. },
                replayed,
                ..
            }) => Some(format!("activity replayed={replayed}")),
            _ => None,
        })
        .collect();
    assert_eq!(seen, ["activity replayed=true", "activity replayed=true"]);
}

/// Messages accepted in a channel's Shift_JIS before the server announces
/// `UTF8ONLY` (the worker is busy delivering events) are never written in it.
#[test]
fn utf8_only_announced_after_acceptance_keeps_legacy_bytes_off_the_wire() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (flooded, flood_sent) = std_mpsc::channel();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        read_line_starting(&mut reader, b"USER ");
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        for index in 0..EVENT_CAPACITY * 2 {
            socket
                .write_all(format!(":server NOTICE alice :flood {index}\r\n").as_bytes())
                .unwrap();
        }
        socket
            .write_all(b":server 005 alice UTF8ONLY :are supported\r\n")
            .unwrap();
        flooded.send(()).unwrap();
        let mut sent = Vec::new();
        loop {
            let line = read_line_starting(&mut reader, b"PRIVMSG");
            if line.ends_with(b"end\r\n") {
                return sent;
            }
            sent.push(line);
        }
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    config.channel_encodings = vec![ChannelEncoding {
        channel: "#jp".into(),
        decode: None,
        encode: Some("Shift_JIS".into()),
        char_refs: None,
    }];
    let mut connection = Connection::connect(config).unwrap();
    flood_sent.recv_timeout(Duration::from_secs(10)).unwrap();
    // Events are not read, so the worker has not seen UTF8ONLY yet.
    thread::sleep(Duration::from_millis(500));
    assert!(!connection.utf8_only());
    for _ in 0..60 {
        connection.send_message("#jp", "あ", false).unwrap();
    }
    // The worker handles UTF8ONLY and the queued messages in either order:
    // what it accepted before the announcement may go out as accepted,
    // nothing after it may.
    let mut announced = false;
    let mut sent_end = false;
    let mut accepted = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert!(Instant::now() < deadline, "events did not arrive");
        match connection.try_recv() {
            Some(Event::Diagnostic(crate::DiagnosticEvent::Diagnostic { message, .. }))
                if message.contains("UTF8ONLY") =>
            {
                announced = true;
            }
            Some(Event::Message(crate::MessageEvent::OutgoingAccepted { text, .. }))
                if text == "end" =>
            {
                break;
            }
            Some(Event::Message(crate::MessageEvent::OutgoingAccepted { .. })) => {
                assert!(!announced, "accepted after UTF8ONLY");
                accepted += 1;
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(10)),
        }
        if announced && !sent_end {
            sent_end = true;
            connection.send_message("#jp", "end", false).unwrap();
        }
    }
    let sent = server.join().unwrap();
    assert_eq!(sent.len(), accepted, "{sent:?}");
    assert!(sent.iter().all(|line| line.contains(&0x82)));
}

#[test]
fn channel_keys_are_sent_with_the_join_and_475_is_told_apart() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #secret old-key");
        socket
            .write_all(b":server 475 alice #secret :Cannot join channel (+k)\r\n:server 471 alice #full :Cannot join channel (+l)\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #secret new-key");
        socket.write_all(b":alice!u@h JOIN #secret\r\n").unwrap();
    });
    let mut config =
        ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec!["#secret".into()]);
    config.port = port;
    config.use_tls = false;
    config
        .channel_keys
        .insert("#secret".into(), "old-key".into());
    assert!(!format!("{config:?}").contains("old-key"));
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut refused = Vec::new();
    let mut retried = false;
    let mut joined = false;
    while Instant::now() < deadline && !joined {
        match connection.try_recv() {
            Some(Event::Roster(crate::RosterEvent::ChannelActivity {
                channel,
                kind: ChannelActivityKind::JoinFailed { bad_key, .. },
                ..
            })) => {
                refused.push((channel, bad_key));
                if refused.len() == 2 && !retried {
                    retried = true;
                    connection.join_channel("#secret", Some("new-key")).unwrap();
                }
            }
            Some(Event::Channel(crate::ChannelEvent::Joined { channel })) => {
                joined = channel == "#secret"
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert!(joined);
    assert_eq!(
        refused,
        [("#secret".to_owned(), true), ("#full".to_owned(), false)]
    );
    server.join().unwrap();
}

#[test]
fn unusable_channel_keys_are_refused() {
    let mut config = ConnectionConfig::tls("irc.example.org".into(), "alice".into(), Vec::new());
    for key in ["", "has space", "a,b", "tab\t", ":lead", "nl\n"] {
        config.channel_keys.insert("#c".into(), key.into());
        assert!(config.validate().is_err(), "{key:?}");
    }
    config.channel_keys.insert("#c".into(), "fine:key".into());
    assert_eq!(config.validate(), Ok(()));
    assert!(!valid_channel_key("x y"));
    assert!(valid_channel_key("p@ss-w0rd"));
}

/// Events until `found` accepts one, panicking on a disconnect it did not ask for.
fn wait_for_event<T>(
    connection: &mut Connection,
    what: &str,
    mut found: impl FnMut(&Event) -> Option<T>,
) -> T {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "no {what}");
        match connection.try_recv() {
            Some(event) => {
                if let Some(value) = found(&event) {
                    return value;
                }
                if let Event::Connection(crate::ConnectionEvent::Disconnected(reason)) = event {
                    panic!("unexpected disconnect while waiting for {what}: {reason}");
                }
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn alive_check_connection(port: u16) -> Connection {
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    Connection::connect(config).unwrap()
}

/// Reads the alive check's `PING` and returns its token.
fn read_alive_token(reader: &mut BufReader<std::net::TcpStream>) -> String {
    let ping = String::from_utf8(read_line_starting(reader, b"PING ")).unwrap();
    let token = ping.trim_end().strip_prefix("PING ").unwrap();
    let token = token.strip_prefix(':').unwrap_or(token);
    assert!(token.starts_with("cayenchat-wake-"), "{ping:?}");
    token.to_owned()
}

/// Both shapes of the answer end the check: `PONG <server> :<token>` and
/// `PONG <token>`; what was held is written afterwards.
#[test]
fn a_pong_with_the_token_in_either_argument_answers_the_alive_check() {
    for with_server in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let mut reader = registered_server(listener, b"");
            let mut socket = reader.get_ref().try_clone().unwrap();
            let token = read_alive_token(&mut reader);
            let pong = if with_server {
                format!(":server PONG server :{token}\r\n")
            } else {
                format!("PONG {token}\r\n")
            };
            socket.write_all(pong.as_bytes()).unwrap();
            let sent = read_line_starting(&mut reader, b"PRIVMSG ");
            assert_eq!(sent, b"PRIVMSG #c held\r\n");
        });
        let mut connection = alive_check_connection(port);
        wait_for_event(&mut connection, "registration", |event| {
            matches!(
                event,
                Event::Connection(crate::ConnectionEvent::Registered { .. })
            )
            .then_some(())
        });
        connection.check_alive().unwrap();
        connection.send_message("#c", "held", false).unwrap();
        wait_for_event(&mut connection, "held message", |event| {
            matches!(event, Event::Message(crate::MessageEvent::OutgoingAccepted { text, .. }) if text == "held").then_some(())
        });
        server.join().unwrap();
    }
}

/// A server that answers the check keeps the connection, and what was typed
/// meanwhile is written after the answer, not before.
#[test]
fn an_answered_alive_check_keeps_the_connection_and_releases_held_commands() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (pinged, ping_seen) = std_mpsc::channel();
    let (typed, wait_typed) = std_mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        let mut socket = reader.get_ref().try_clone().unwrap();
        let token = read_alive_token(&mut reader);
        pinged.send(()).unwrap();
        wait_typed.recv().unwrap();
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut line = Vec::new();
        let held = reader.read_until(b'\n', &mut line);
        assert!(held.is_err(), "written before the answer: {line:?}");
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        socket
            .write_all(format!(":server PONG server :{token}\r\n").as_bytes())
            .unwrap();
        let sent = read_line_starting(&mut reader, b"PRIVMSG ");
        assert_eq!(sent, b"PRIVMSG #c held\r\n");
    });
    let mut connection = alive_check_connection(port);
    wait_for_event(&mut connection, "registration", |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
        .then_some(())
    });
    connection.check_alive().unwrap();
    ping_seen.recv_timeout(Duration::from_secs(5)).unwrap();
    connection.send_message("#c", "held", false).unwrap();
    typed.send(()).unwrap();
    wait_for_event(&mut connection, "held message", |event| {
        matches!(event, Event::Message(crate::MessageEvent::OutgoingAccepted { text, .. }) if text == "held").then_some(())
    });
    server.join().unwrap();
}

/// A second request during a check neither sends another PING nor extends the
/// deadline; the matching PONG answers, and a later check starts anew.
#[test]
fn alive_checks_do_not_overlap_and_only_the_matching_pong_answers() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (pinged, ping_seen) = std_mpsc::channel();
    let (again, wait_again) = std_mpsc::channel::<()>();
    let (finished, wait_finished) = std_mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        let mut socket = reader.get_ref().try_clone().unwrap();
        let first = read_alive_token(&mut reader);
        assert!(first.ends_with("-1"), "{first}");
        pinged.send(()).unwrap();
        // The duplicate request produces no second PING.
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let mut line = Vec::new();
        assert!(reader.read_until(b'\n', &mut line).is_err(), "{line:?}");
        socket.write_all(b":bob!u@h PRIVMSG alice :hi\r\n").unwrap();
        socket
            .write_all(format!("PONG server :{first}\r\n").as_bytes())
            .unwrap();
        wait_again.recv().unwrap();
        reader
            .get_ref()
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let second = read_alive_token(&mut reader);
        assert!(second.ends_with("-2"), "{second}");
        pinged.send(()).unwrap();
        socket
            .write_all(format!("PONG server :{second}\r\n").as_bytes())
            .unwrap();
        wait_finished.recv().unwrap();
    });
    let mut connection = alive_check_connection(port);
    wait_for_event(&mut connection, "registration", |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
        .then_some(())
    });
    connection
        .queue_alive_check(Duration::from_secs(2))
        .unwrap();
    connection
        .queue_alive_check(Duration::from_secs(2))
        .unwrap();
    ping_seen.recv_timeout(Duration::from_secs(5)).unwrap();
    wait_for_event(&mut connection, "private message", |event| {
        matches!(
            event,
            Event::Message(crate::MessageEvent::PrivateMessage { .. })
        )
        .then_some(())
    });
    // The 2 s deadline has passed by the time the connection is still there.
    thread::sleep(Duration::from_millis(2200));
    assert!(!connection.is_closed());
    connection
        .queue_alive_check(Duration::from_secs(2))
        .unwrap();
    again.send(()).unwrap();
    ping_seen.recv_timeout(Duration::from_secs(5)).unwrap();
    thread::sleep(Duration::from_millis(300));
    while let Some(event) = connection.try_recv() {
        assert!(
            !matches!(
                event,
                Event::Connection(crate::ConnectionEvent::Disconnected(_))
            ),
            "{event:?}"
        );
    }
    finished.send(()).unwrap();
    server.join().unwrap();
}

/// Lines that are not the PONG to our PING, a PONG with another token
/// included, do not end the check: the connection is dropped at the deadline
/// and what was held is reported instead of being written into the dead link.
#[test]
fn an_unanswered_alive_check_disconnects_and_drops_held_commands() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        let mut socket = reader.get_ref().try_clone().unwrap();
        let token = read_alive_token(&mut reader);
        socket.write_all(b":bob!u@h PRIVMSG alice :hi\r\n").unwrap();
        socket.write_all(b":server PONG server :other\r\n").unwrap();
        socket.write_all(b"PONG other\r\n").unwrap();
        // The same text from another user is not a PONG either.
        socket
            .write_all(format!(":bob!u@h PRIVMSG alice :{token}\r\n").as_bytes())
            .unwrap();
        // Nothing more is written to the client; read until it closes.
        let mut rest = Vec::new();
        while reader.read_until(b'\n', &mut rest).unwrap() > 0 {}
        assert!(
            !String::from_utf8_lossy(&rest).contains("PRIVMSG"),
            "{rest:?}"
        );
    });
    let mut connection = alive_check_connection(port);
    wait_for_event(&mut connection, "registration", |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
        .then_some(())
    });
    connection
        .queue_alive_check(Duration::from_millis(300))
        .unwrap();
    connection.send_message("#c", "lost", false).unwrap();
    let mut not_sent = false;
    let reason = loop {
        match connection.try_recv() {
            Some(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line))) => {
                not_sent |= line.contains("not sent")
            }
            Some(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => break reason,
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(10)),
        }
    };
    assert_eq!(reason, ALIVE_CHECK_FAILED);
    assert!(not_sent);
    server.join().unwrap();
}

/// A request the application accepted still gets its outcome event when the
/// hold is full, and the check keeps the connection once the server answers.
#[test]
fn a_full_hold_still_completes_avatar_and_history_requests() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (refused, wait_refused) = std_mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        let mut socket = reader.get_ref().try_clone().unwrap();
        let token = read_alive_token(&mut reader);
        wait_refused.recv().unwrap();
        socket
            .write_all(format!(":server PONG server :{token}\r\n").as_bytes())
            .unwrap();
        for _ in 0..MAX_HELD_COMMANDS {
            read_line_starting(&mut reader, b"PRIVMSG ");
        }
    });
    let mut connection = alive_check_connection(port);
    wait_for_event(&mut connection, "registration", |event| {
        matches!(
            event,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
        .then_some(())
    });
    connection.check_alive().unwrap();
    for _ in 0..MAX_HELD_COMMANDS {
        // The worker drains the queue; a momentarily full one is retried.
        while connection.send_message("#c", "held", false).is_err() {
            thread::sleep(Duration::from_millis(5));
        }
    }
    let reference = MessageReference {
        msgid: Some("m1".into()),
        time: None,
    };
    let (mut avatar, mut history) = (false, false);
    // The worker may still be taking in the messages; keep asking until
    // both requests were queued after the hold filled.
    while connection.set_own_avatar(42, None).is_err() {
        thread::sleep(Duration::from_millis(5));
    }
    while connection
        .request_older_history("#c", 43, reference.clone(), 10)
        .is_err()
    {
        thread::sleep(Duration::from_millis(5));
    }
    while !(avatar && history) {
        match wait_for_event(&mut connection, "request outcome", |event| match event {
            Event::Metadata(crate::MetadataEvent::OwnAvatarFailed { request: 42, .. }) => Some(1),
            Event::History(crate::HistoryEvent::OlderChannelHistory {
                request: 43,
                status: OlderHistoryStatus::Failed,
                ..
            }) => Some(2),
            _ => None,
        }) {
            1 => avatar = true,
            _ => history = true,
        }
    }
    refused.send(()).unwrap();
    server.join().unwrap();
    assert!(!connection.is_closed());
}

#[test]
fn sleep_sends_quit_while_the_event_queue_is_full() {
    // More lines than EVENT_CAPACITY, and the test never drains them.
    let started = Instant::now();
    let line = quit_line_after_flood(
        |_| {},
        |connection| {
            thread::sleep(Duration::from_millis(500));
            connection.sleep("Sleeping");
            assert!(connection.wait_closed(Duration::from_millis(1500)));
        },
        EVENT_CAPACITY * 4,
        Duration::ZERO,
    );
    assert_eq!(line, b"QUIT Sleeping".to_vec());
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn sleep_closes_an_unregistered_connection_while_the_event_queue_is_full() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        let mut line = String::new();
        while !line.starts_with("USER ") {
            line.clear();
            lines.read_line(&mut line).unwrap();
        }
        // Never sends 001; floods notices instead.
        for _ in 0..EVENT_CAPACITY * 4 {
            if socket.write_all(b":server NOTICE * :wait\r\n").is_err() {
                return;
            }
        }
        // The client closes without QUIT.
        socket
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let mut rest = String::new();
        let mut quit = false;
        while let Ok(n) = lines.read_line(&mut rest) {
            if n == 0 {
                break;
            }
            quit |= rest.starts_with("QUIT ");
            rest.clear();
        }
        assert!(!quit, "QUIT sent before registration");
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false;
    let connection = Connection::connect(config).unwrap();
    thread::sleep(Duration::from_millis(500));
    let started = Instant::now();
    connection.sleep("Sleeping");
    assert!(connection.wait_closed(Duration::from_millis(1500)));
    assert!(started.elapsed() < Duration::from_millis(1500));
    server.join().unwrap();
}

/// A joined channel that has only us left and no operator is parted and
/// joined again, whatever came before, and its topic and plain flags (never
/// the key) are put back, once.
#[test]
fn an_opless_channel_with_only_us_is_rejoined_once_and_restored() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(b":server 001 me :Welcome\r\n:server 376 me :End of MOTD\r\n")
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #a");
        // Someone else is in the channel.
        socket
            .write_all(
                b":me!u@h JOIN #a\r\n:server 332 me #a :the topic\r\n\
                  :server 353 me = #a :me old\r\n:server 366 me #a :End\r\n",
            )
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "MODE #a");
        socket
            .write_all(b":server 324 me #a +ntskl secret 50\r\n")
            .unwrap();
        // Nothing happens while someone else is there.
        thread::sleep(Duration::from_millis(400));
        socket.write_all(b":old!u@h PART #a\r\n").unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "PART #a");
        // The JOIN waits for the echo of our PART (#892).
        thread::sleep(Duration::from_millis(300));
        socket.write_all(b":me!u@h PART #a\r\n").unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #a");
        socket
            .write_all(
                b":me!u@h JOIN #a\r\n\
                  :server 331 me #a :No topic is set\r\n\
                  :server 353 me = #a :@me\r\n:server 366 me #a :End\r\n",
            )
            .unwrap();
        let mut sent = Vec::new();
        for _ in 0..3 {
            sent.push(lines.next().unwrap().unwrap());
        }
        sent.sort();
        assert_eq!(sent, ["MODE #a", "MODE #a +nts", "TOPIC #a :the topic"]);
        socket
            .write_all(
                b":me!u@h MODE #a +nts\r\n:me!u@h TOPIC #a :the topic\r\n\
                  :server 324 me #a +nts\r\n",
            )
            .unwrap();
        thread::sleep(Duration::from_millis(600));
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec!["#a".into()]);
    config.port = port;
    config.use_tls = false;
    config.regain_ops = true;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut statuses = Vec::new();
    while Instant::now() < deadline
        && !statuses
            .iter()
            .any(|status| matches!(status, OpRegainStatus::Regained { .. }))
    {
        match connection.try_recv() {
            Some(Event::Channel(crate::ChannelEvent::OpRegain { channel, status })) => {
                assert_eq!(channel, "#a");
                statuses.push(status);
            }
            Some(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("disconnected: {reason}")
            }
            _ => thread::sleep(Duration::from_millis(5)),
        }
    }
    assert_eq!(
        statuses,
        [
            OpRegainStatus::Rejoining,
            OpRegainStatus::Regained {
                modes: true,
                topic: true
            }
        ]
    );
    // No second attempt.
    thread::sleep(Duration::from_millis(500));
    while let Some(event) = connection.try_recv() {
        assert!(
            !matches!(event, Event::Channel(crate::ChannelEvent::OpRegain { .. })),
            "second attempt: {event:?}"
        );
    }
    server.join().unwrap();
}

/// Joins `#test` with metadata, gets a deferred synchronization (774), then
/// sees `leave`. Returns whether the client still sends `METADATA #test SYNC`.
fn sync_survives(leave: &'static str) -> bool {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        socket
            .write_all(b":srv CAP * LS :batch draft/metadata-2=max-subs=10 metadata-notify\r\n")
            .unwrap();
        for _ in 0..3 {
            read_client_line(&mut lines);
        }
        socket.write_all(b":srv CAP * ACK :batch\r\n").unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP REQ draft/metadata-2");
        socket
            .write_all(b":srv CAP * ACK :draft/metadata-2\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "CAP END");
        socket
            .write_all(b":srv 001 alice :Welcome\r\n:srv 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "METADATA * SUB avatar");
        assert_eq!(read_client_line(&mut lines), "METADATA * GET avatar");
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":srv 770 alice avatar\r\n\
:alice!u@h JOIN #test\r\n\
:srv 353 alice = #test :alice bob @carol dave\r\n\
:srv 366 alice #test :End\r\n\
:srv 774 alice #test 1\r\n",
            )
            .unwrap();
        socket.write_all(leave.as_bytes()).unwrap();
        // Read on another thread: a socket read timeout is not reliable on
        // every platform, so wait on a channel instead.
        socket.set_read_timeout(None).unwrap();
        let (line_tx, line_rx) = std::sync::mpsc::channel();
        let reader = thread::spawn(move || {
            let mut line = String::new();
            while matches!(lines.read_line(&mut line), Ok(n) if n > 0) {
                let _ = line_tx.send(line.trim_end().to_owned());
                line.clear();
            }
        });
        let deadline = Instant::now() + Duration::from_millis(2500);
        let mut synced = false;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match line_rx.recv_timeout(left) {
                Ok(line) if line == "METADATA #test SYNC" => {
                    synced = true;
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        socket
            .write_all(b":dave!u@h PRIVMSG #other :done\r\n")
            .unwrap();
        // Hold the connection until the client quits.
        reader.join().unwrap();
        synced
    });
    let options = Ircv3Options {
        batch: true,
        metadata: true,
        ..Ircv3Options::default()
    };
    run_fixture(plain_config(port, options), |events| {
        channel_messages(events)
            .iter()
            .any(|(text, _)| text == "done")
    });
    server.join().unwrap()
}

#[test]
fn metadata_sync_continues_after_another_member_leaves() {
    assert!(sync_survives(":carol!u@h PART #test :bye\r\n"));
    assert!(sync_survives(":op!u@h KICK #test carol :out\r\n"));
}

#[test]
fn metadata_sync_stops_when_we_leave_or_are_kicked() {
    assert!(!sync_survives(":alice!u@h PART #test\r\n"));
    assert!(!sync_survives(":op!u@h KICK #test ALICE :out\r\n"));
}

#[test]
fn metadata_sync_ignores_our_past_part_or_kick_in_history() {
    let past = |line: &str| {
        format!(":srv BATCH +H znc.in/playback #test\r\n@batch=H {line}:srv BATCH -H\r\n")
    };
    // Paired with the live cases above: only a live departure ends it.
    assert!(sync_survives(Box::leak(
        past(":alice!u@h PART #test\r\n").into_boxed_str()
    )));
    assert!(sync_survives(Box::leak(
        past(":op!u@h KICK #test alice :out\r\n").into_boxed_str()
    )));
}

#[test]
fn input_too_long_and_unknown_error_replies_are_reported_and_kept_in_the_log() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(
                b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n\
                  :server 417 alice :Input line was too long\r\n\
                  :server 400 alice MODE :Cannot do that\r\n\
                  :server 400 alice :No command named\r\n",
            )
            .unwrap();
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut rejected = Vec::new();
    let mut lines = Vec::new();
    while Instant::now() < deadline && rejected.len() < 3 {
        match connection.try_recv() {
            Some(Event::Diagnostic(crate::DiagnosticEvent::CommandRejected {
                code,
                command,
                reason,
            })) => rejected.push((code, command, reason)),
            Some(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line))) => lines.push(line),
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(5)),
        }
    }
    server.join().unwrap();
    assert_eq!(
        rejected,
        vec![
            (417, None, "Input line was too long".to_owned()),
            (400, Some("MODE".to_owned()), "Cannot do that".to_owned()),
            (400, None, "No command named".to_owned()),
        ]
    );
    assert!(lines.iter().any(|line| line.contains("417")));
    assert!(lines.iter().any(|line| line.contains("Cannot do that")));
}

/// Lines made without the checks of the places that send (here queued as raw
/// messages) with a CR, LF or NUL anywhere are not written by the line
/// codec, the last stop before the socket; the line after them is.
#[test]
fn a_line_with_a_line_break_or_nul_never_reaches_the_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (finished, done) = std_mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let mut reader = registered_server(listener, b"");
        let mut lines = Vec::new();
        loop {
            let mut line = Vec::new();
            assert_ne!(reader.read_until(b'\n', &mut line).unwrap(), 0, "closed");
            if line.starts_with(b"PRIVMSG #t fine") {
                // Stay connected until the client has reported everything.
                done.recv().ok();
                break lines;
            }
            lines.push(line);
        }
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), Vec::new());
    config.port = port;
    config.use_tls = false;
    let mut connection = Connection::connect(config).unwrap();
    connection.set_transcript(true);
    let tag = |key: &str| vec![irc_proto::message::Tag(key.into(), None)];
    let bad = [
        IrcMessage::from(IrcCommand::PRIVMSG("#t".into(), "a\r\nQUIT".into())),
        IrcMessage::from(IrcCommand::PRIVMSG("#t\nQUIT".into(), "a".into())),
        IrcMessage::from(IrcCommand::PRIVMSG("#t".into(), "a\0b".into())),
        IrcMessage::from(IrcCommand::PRIVMSG("#t".into(), "a\rQUIT".into())),
        IrcMessage::from(IrcCommand::Raw("X\nQUIT".into(), Vec::new())),
        IrcMessage::from(IrcCommand::Raw("X".into(), vec!["a\r\nQUIT".into()])),
        IrcMessage {
            tags: Some(tag("k\r\nQUIT")),
            ..IrcMessage::from(IrcCommand::PRIVMSG("#t".into(), "a".into()))
        },
        IrcMessage {
            prefix: Some("n\r\nQUIT".into()),
            ..IrcMessage::from(IrcCommand::PRIVMSG("#t".into(), "a".into()))
        },
    ];
    for message in bad {
        connection
            .commands
            .try_send(Outgoing::Raw(message))
            .unwrap();
    }
    connection
        .commands
        .try_send(Outgoing::Raw(IrcMessage::from(IrcCommand::PRIVMSG(
            "#t".into(),
            "fine".into(),
        ))))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut sent, mut refused, mut wires) = (false, false, Vec::new());
    while !(sent && refused) {
        assert!(
            Instant::now() < deadline,
            "no transcript of the good line or notice"
        );
        match connection.try_recv() {
            Some(Event::Diagnostic(crate::DiagnosticEvent::Wire {
                direction: WireDirection::Sent,
                line,
                ..
            })) => {
                sent |= line.contains("fine");
                wires.push(line);
            }
            Some(Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line))) => {
                refused |= line.starts_with("Send failed:") && line.contains("refused");
            }
            Some(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("unexpected disconnect: {reason}")
            }
            Some(_) => {}
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
    // Nothing of a refused line is shown, however it looks.
    assert!(
        wires.iter().all(|line| line.contains("fine")
            || line == "[refused: line break or NUL]"
            || ["CAP ", "NICK ", "USER "]
                .iter()
                .any(|verb| line.starts_with(verb))),
        "{wires:?}"
    );
    assert_eq!(
        wires
            .iter()
            .filter(|line| *line == "[refused: line break or NUL]")
            .count(),
        8
    );
    // Not even the part before the line break reaches the socket.
    finished.send(()).unwrap();
    let written = server.join().unwrap();
    assert!(written.is_empty(), "{written:?}");
}

#[test]
fn transcript_refuses_unsafe_bytes_before_trimming_or_shortening() {
    let (events, _receiver) = mpsc::channel(1);
    let transcript = Transcript {
        events: EventSender::new(events),
        started: Instant::now(),
        requested: Arc::new(AtomicBool::new(true)),
        registered: true,
    };
    let messages = [
        IrcMessage::from(IrcCommand::PRIVMSG("#t".into(), "private-secret\r".into())),
        IrcMessage::from(IrcCommand::PRIVMSG("#t".into(), "private-secret\n".into())),
        IrcMessage::from(IrcCommand::PRIVMSG(
            "#t".into(),
            "private-secret\r\n".into(),
        )),
        IrcMessage {
            tags: Some(vec![irc_proto::message::Tag(
                format!("{}\r", "k".repeat(600)),
                None,
            )]),
            ..IrcMessage::from(IrcCommand::PRIVMSG("#t".into(), "private-secret".into()))
        },
    ];
    let recorded: Vec<_> = messages
        .iter()
        .map(|message| transcript.line(message).unwrap())
        .collect();
    assert_eq!(recorded, vec!["[refused: line break or NUL]"; 4]);
    assert!(!format!("{recorded:?}").contains("private-secret"));
}

#[test]
fn transcript_keeps_long_tags_only_while_requested() {
    let (events, _receiver) = mpsc::channel(1);
    let requested = Arc::new(AtomicBool::new(false));
    let mut transcript = Transcript {
        events: EventSender::new(events),
        started: Instant::now(),
        requested: requested.clone(),
        registered: false,
    };
    let long: IrcMessage = format!("@k={} :s PRIVMSG #c :hi", "a".repeat(2000))
        .parse()
        .unwrap();
    let secret = IrcMessage {
        tags: long.tags.clone(),
        ..IrcMessage::from(IrcCommand::PASS("server-secret".into()))
    };
    // Before registration and not asked for: shortened, as before.
    let line = transcript.line(&long).unwrap();
    assert!(line.contains("tag bytes omitted]"), "{line}");
    // Asked for: whole, before and after registration.
    requested.store(true, Ordering::Relaxed);
    let line = transcript.line(&long).unwrap();
    assert!(
        line.starts_with(&format!("@k={} ", "a".repeat(2000))),
        "{line}"
    );
    transcript.registered = true;
    assert_eq!(transcript.line(&long).unwrap(), line);
    // Secrets are masked on every path.
    assert_eq!(transcript.line(&secret).unwrap(), "PASS [redacted]");
    // Registered and not asked for: nothing is formatted.
    requested.store(false, Ordering::Relaxed);
    assert_eq!(transcript.line(&long), None);
}

#[test]
fn disconnect_after_the_worker_has_ended_is_not_an_error() {
    // Nothing listens on the port, so the worker ends with a refusal.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.use_tls = false;
    config.port = port;
    let mut connection = Connection::connect(config).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && connection.try_recv().is_none() {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(connection.wait_closed(Duration::from_secs(5)));
    assert_eq!(connection.disconnect(), Ok(()));
}

/// Runs a SCRAM-SHA-256 login against a local server. The server answers
/// the proof with `server_final` computed from the real exchange unless
/// `forge` is set. Returns the refusal (if any) and everything the worker
/// reported, as debug text.
fn scram_login(forge: bool) -> (Option<crate::ConnectionRefusal>, String) {
    use crate::scram::{Hash, mock};
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut read = move || loop {
            let mut line = String::new();
            if lines.read_line(&mut line).unwrap() == 0 {
                return String::new();
            }
            if !line.starts_with("PING ") && !is_mode_query(&line) {
                return line.trim_end().to_owned();
            }
        };
        while !read().starts_with("USER ") {}
        let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        socket
            .write_all(b":server CAP alice LS * :server-time\r\n:server CAP alice LS :sasl=PLAIN,SCRAM-SHA-256\r\n")
            .unwrap();
        assert_eq!(read(), "CAP REQ sasl");
        socket
            .write_all(b":server CAP alice ACK :sasl\r\n")
            .unwrap();
        assert_eq!(read(), "AUTHENTICATE SCRAM-SHA-256");
        socket.write_all(b"AUTHENTICATE +\r\n").unwrap();
        let first = read();
        let first = base64::engine::general_purpose::STANDARD
            .decode(first.strip_prefix("AUTHENTICATE ").unwrap())
            .unwrap();
        let first = String::from_utf8(first).unwrap();
        let (server_first, client_final, server_final) =
            mock::server(Hash::Sha256, "secret", &first, 16);
        socket
            .write_all(format!("AUTHENTICATE {}\r\n", b64(server_first.as_bytes())).as_bytes())
            .unwrap();
        assert_eq!(
            read(),
            format!("AUTHENTICATE {}", b64(client_final.as_bytes()))
        );
        let server_final = if forge {
            format!("v={}", b64(&[0u8; 32]))
        } else {
            server_final
        };
        socket
            .write_all(format!("AUTHENTICATE {}\r\n", b64(server_final.as_bytes())).as_bytes())
            .unwrap();
        if forge {
            return;
        }
        assert_eq!(read(), "AUTHENTICATE +");
        socket
            .write_all(b":server 903 alice :SASL authentication successful\r\n")
            .unwrap();
        assert_eq!(read(), "CAP END");
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        assert!(read().starts_with("QUIT"));
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false; // The private worker is tested without a certificate.
    config.sasl = Some(SaslCredentials {
        mechanism: SaslMechanism::ScramSha256,
        username: "account".into(),
        password: "secret".into(),
    });
    let (command_tx, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut refusal = None;
    let mut reported = String::new();
    while Instant::now() < deadline {
        match event_rx.try_recv() {
            Ok(Event::Connection(crate::ConnectionEvent::Refused(reason))) => {
                reported.push_str(reason.reason());
                refusal = Some(reason);
                break;
            }
            Ok(Event::Connection(crate::ConnectionEvent::Registered { .. })) => break,
            Ok(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                panic!("unexpected disconnect: {reason}")
            }
            Ok(event) => reported.push_str(&format!("{event:?}\n")),
            Err(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
    if refusal.is_none() {
        command_tx.try_send(Outgoing::Quit).unwrap();
    }
    server.join().unwrap();
    worker.join().unwrap();
    (refusal, reported)
}

#[test]
fn sasl_scram_logs_in_over_a_multiline_cap_ls_and_leaks_nothing() {
    let (refusal, reported) = scram_login(false);
    assert_eq!(refusal, None, "{reported}");
    for expected in [
        "SASL SCRAM-SHA-256 is offered",
        "SASL: starting SCRAM-SHA-256",
        "server-first accepted",
        "server signature verified",
        "authentication succeeded (903)",
        "AUTHENTICATE [redacted]",
    ] {
        assert!(
            reported.contains(expected),
            "missing {expected}: {reported}"
        );
    }
    assert!(!reported.contains("secret"), "{reported}");
}

#[test]
fn sasl_scram_with_a_forged_server_signature_is_refused() {
    let (refusal, reported) = scram_login(true);
    assert_eq!(
        refusal,
        Some("The SCRAM server signature does not match.".into()),
        "{reported}"
    );
    assert!(reported.contains("Negotiation refused"), "{reported}");
}

/// What the mock server of [`ecdsa_login`] does with the exchange.
#[derive(Clone, Copy, PartialEq, Eq)]
enum EcdsaServer {
    /// Sends a 32 byte challenge and accepts the signature.
    Accepts,
    /// Sends a 32 byte challenge and answers the signature with 904.
    Refuses,
    /// Sends a second challenge after receiving the first signature.
    RepeatsChallenge,
    /// Sends 001 instead of a SASL result after receiving the signature.
    WelcomesBeforeResult,
    /// A challenge of this many bytes.
    ChallengeOf(usize),
    /// A challenge that is not base64.
    BrokenBase64,
    /// Closes the connection after the account name.
    HangsUp,
}

/// Runs an ECDSA-NIST256P-CHALLENGE login against a local server. Returns the
/// refusal (if any), everything the worker reported as debug text, and the
/// key, challenge and signature the exchange used.
fn ecdsa_login(scenario: EcdsaServer) -> (Option<crate::ConnectionRefusal>, String, Vec<String>) {
    use base64::engine::general_purpose::STANDARD;
    use p256::ecdsa::signature::hazmat::PrehashVerifier;
    let secret = crate::generate_sasl_key().unwrap();
    let public = STANDARD
        .decode(crate::sasl_public_key(&secret).unwrap())
        .unwrap();
    let challenge = [0x5au8; 32];
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        let mut read = move || loop {
            let mut line = String::new();
            if lines.read_line(&mut line).unwrap() == 0 {
                return String::new();
            }
            if !line.starts_with("PING ") && !is_mode_query(&line) {
                return line.trim_end().to_owned();
            }
        };
        while !read().starts_with("USER ") {}
        socket
            .write_all(b":server CAP alice LS :sasl=PLAIN,ECDSA-NIST256P-CHALLENGE\r\n")
            .unwrap();
        assert_eq!(read(), "CAP REQ sasl");
        socket
            .write_all(b":server CAP alice ACK :sasl\r\n")
            .unwrap();
        assert_eq!(read(), "AUTHENTICATE ECDSA-NIST256P-CHALLENGE");
        socket.write_all(b"AUTHENTICATE +\r\n").unwrap();
        assert_eq!(
            read(),
            format!("AUTHENTICATE {}", STANDARD.encode("account"))
        );
        let challenge_line = match scenario {
            EcdsaServer::HangsUp => return,
            EcdsaServer::BrokenBase64 => "AUTHENTICATE !!!notbase64!!!".to_owned(),
            EcdsaServer::ChallengeOf(0) => "AUTHENTICATE +".to_owned(),
            EcdsaServer::ChallengeOf(length) => {
                format!("AUTHENTICATE {}", STANDARD.encode(vec![1u8; length]))
            }
            EcdsaServer::Accepts
            | EcdsaServer::Refuses
            | EcdsaServer::RepeatsChallenge
            | EcdsaServer::WelcomesBeforeResult => {
                format!("AUTHENTICATE {}", STANDARD.encode(challenge))
            }
        };
        socket
            .write_all(format!("{challenge_line}\r\n").as_bytes())
            .unwrap();
        if !matches!(
            scenario,
            EcdsaServer::Accepts
                | EcdsaServer::Refuses
                | EcdsaServer::RepeatsChallenge
                | EcdsaServer::WelcomesBeforeResult
        ) {
            return;
        }
        let signature = read();
        let der = STANDARD
            .decode(signature.strip_prefix("AUTHENTICATE ").unwrap())
            .unwrap();
        let verifying = p256::ecdsa::VerifyingKey::from_sec1_bytes(&public).unwrap();
        let signature = p256::ecdsa::Signature::from_der(&der).unwrap();
        verifying.verify_prehash(&challenge, &signature).unwrap();
        if scenario == EcdsaServer::RepeatsChallenge {
            socket
                .write_all(format!("AUTHENTICATE {}\r\n", STANDARD.encode(challenge)).as_bytes())
                .unwrap();
            let second_response = read();
            let signature_count = 1 + usize::from(second_response.starts_with("AUTHENTICATE "));
            assert_eq!(
                second_response, "",
                "the second challenge must not be signed"
            );
            assert_eq!(signature_count, 1);
            return;
        }
        if scenario == EcdsaServer::WelcomesBeforeResult {
            socket.write_all(b":server 001 alice :Welcome\r\n").unwrap();
            assert!(read().is_empty(), "registration was accepted");
            return;
        }
        if scenario == EcdsaServer::Refuses {
            socket
                .write_all(b":server 904 alice :SASL authentication failed\r\n")
                .unwrap();
            return;
        }
        socket
            .write_all(b":server 903 alice :SASL authentication successful\r\n")
            .unwrap();
        assert_eq!(read(), "CAP END");
        socket
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        assert!(read().starts_with("QUIT"));
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = false; // The private worker is tested without a certificate.
    config.sasl = Some(SaslCredentials {
        mechanism: SaslMechanism::EcdsaNist256pChallenge,
        username: "account".into(),
        password: (*secret).clone(),
    });
    let (command_tx, command_rx) = mpsc::channel(COMMAND_CAPACITY);
    let (event_tx, mut event_rx) = mpsc::channel(EVENT_CAPACITY);
    let worker = thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(run(config, command_rx, event_tx));
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut refusal = None;
    let mut reported = String::new();
    while Instant::now() < deadline {
        match event_rx.try_recv() {
            Ok(Event::Connection(crate::ConnectionEvent::Refused(reason))) => {
                reported.push_str(reason.reason());
                refusal = Some(reason);
                break;
            }
            Ok(Event::Connection(crate::ConnectionEvent::Registered { .. })) => break,
            Ok(Event::Connection(crate::ConnectionEvent::Disconnected(reason))) => {
                reported.push_str(&reason);
                break;
            }
            Ok(event) => reported.push_str(&format!("{event:?}\n")),
            Err(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
    if refusal.is_none() {
        let _ = command_tx.try_send(Outgoing::Quit);
    }
    server.join().unwrap();
    worker.join().unwrap();
    let mut secrets = vec![(*secret).clone(), STANDARD.encode(challenge)];
    secrets.extend(
        (*secret)
            .as_bytes()
            .chunks(12)
            .map(|part| String::from_utf8_lossy(part).into_owned()),
    );
    (refusal, reported, secrets)
}

fn assert_no_ecdsa_secret(reported: &str, secrets: &[String]) {
    for secret in secrets {
        assert!(!reported.contains(secret.as_str()), "{reported}");
    }
}

#[test]
fn sasl_ecdsa_logs_in_with_a_verifiable_signature_and_leaks_nothing() {
    let (refusal, reported, secrets) = ecdsa_login(EcdsaServer::Accepts);
    assert_eq!(refusal, None, "{reported}");
    for expected in [
        "SASL ECDSA-NIST256P-CHALLENGE is offered",
        "SASL ECDSA: the private key was read",
        "challenge received (32 bytes)",
        "challenge signed",
        "authentication succeeded (903)",
        "AUTHENTICATE [redacted]",
    ] {
        assert!(
            reported.contains(expected),
            "missing {expected}: {reported}"
        );
    }
    assert_no_ecdsa_secret(&reported, &secrets);
}

#[test]
fn sasl_ecdsa_refusal_is_a_sasl_failure_without_leaks() {
    let (refusal, reported, secrets) = ecdsa_login(EcdsaServer::Refuses);
    assert_eq!(
        refusal,
        Some(crate::ConnectionRefusal::SaslKey),
        "{reported}"
    );
    assert!(reported.contains("refused ECDSA-NIST256P-CHALLENGE with 904"));
    assert_no_ecdsa_secret(&reported, &secrets);
}

#[test]
fn sasl_ecdsa_signs_at_most_once_per_handshake() {
    let (refusal, reported, secrets) = ecdsa_login(EcdsaServer::RepeatsChallenge);
    assert!(
        refusal.is_some_and(|reason| reason.reason().contains("Unexpected SASL challenge")),
        "{reported}"
    );
    assert_no_ecdsa_secret(&reported, &secrets);
}

#[test]
fn sasl_ecdsa_registration_before_result_is_refused_without_password_prompt() {
    let (refusal, reported, secrets) = ecdsa_login(EcdsaServer::WelcomesBeforeResult);
    let refusal = refusal.unwrap_or_else(|| panic!("no refusal: {reported}"));
    assert_eq!(
        refusal,
        "SASL authentication did not complete before registration.".into()
    );
    assert!(reported.contains("Negotiation refused"), "{reported}");
    assert_no_ecdsa_secret(&reported, &secrets);
}

#[test]
fn sasl_ecdsa_unexpected_challenges_are_refused_safely() {
    for (scenario, expected) in [
        (EcdsaServer::ChallengeOf(31), "is 31 bytes, not 32"),
        (EcdsaServer::ChallengeOf(33), "is 33 bytes, not 32"),
        (EcdsaServer::ChallengeOf(0), "is 0 bytes, not 32"),
        (EcdsaServer::BrokenBase64, "is not base64"),
    ] {
        let (refusal, reported, secrets) = ecdsa_login(scenario);
        let refusal = refusal.unwrap_or_else(|| panic!("no refusal: {reported}"));
        assert!(
            matches!(&refusal, crate::ConnectionRefusal::Other(reason) if reason.contains(expected)),
            "{refusal}: expected {expected}"
        );
        assert_no_ecdsa_secret(&reported, &secrets);
    }
}

#[test]
fn sasl_ecdsa_server_that_hangs_up_ends_the_attempt() {
    let (refusal, reported, secrets) = ecdsa_login(EcdsaServer::HangsUp);
    assert_eq!(refusal, None);
    assert!(!reported.is_empty());
    assert_no_ecdsa_secret(&reported, &secrets);
}

#[test]
fn sasl_ecdsa_with_a_missing_or_unreadable_key_never_starts() {
    let mut sasl = crate::sasl::SaslHandshake::new(SaslCredentials {
        mechanism: SaslMechanism::EcdsaNist256pChallenge,
        username: "account".into(),
        password: "not a key".into(),
    });
    let error = sasl.begin().unwrap_err();
    assert!(error.contains("missing or unreadable"), "{error}");
    let notes = sasl.take_failure_notes().join("\n");
    assert!(notes.contains("missing or unreadable"), "{notes}");
    assert!(!notes.contains("not a key"));
}

#[test]
fn link_failures_get_short_reasons_without_library_text() {
    use std::io::{Error as IoError, ErrorKind};
    let close_notify = transport::Error::Io(IoError::new(
        ErrorKind::UnexpectedEof,
        "peer closed connection without sending TLS close_notify: https://docs.rs/rustls/0.23/rustls/manual/_03_howto/index.html#unexpected-eof",
    ));
    assert_eq!(
        user_reason(&close_notify),
        "The connection to the server was lost."
    );
    assert_eq!(
        user_reason(&transport::Error::Io(IoError::from(ErrorKind::TimedOut))),
        "No response from the server."
    );
    assert_eq!(
        user_reason(&transport::Error::PingTimeout),
        "No response from the server."
    );
    // A handshake failure is an `io::Error` wrapping the rustls error.
    let certificate = IoError::new(
        ErrorKind::InvalidData,
        rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
    );
    assert_eq!(
        user_reason(&transport::Error::Io(certificate)),
        "The server's certificate could not be verified."
    );
    assert_eq!(
        user_reason(&rustls::Error::NoCertificatesPresented),
        "The server's certificate could not be verified."
    );
    // Unknown errors are not guessed at.
    let unknown = transport::Error::Io(IoError::other("failed to lookup address information"));
    assert_eq!(user_reason(&unknown), "A communication error occurred.");
    for error in [&close_notify, &unknown] {
        let reason = user_reason(error);
        assert!(
            !reason.contains("rustls") && !reason.contains("docs.rs"),
            "{reason}"
        );
    }
}

#[tokio::test]
async fn link_failure_keeps_the_technical_cause_in_diagnostics_only() {
    let (sender, mut received) = mpsc::channel(8);
    let transcript = Transcript {
        events: EventSender::new(sender),
        started: Instant::now(),
        registered: false,
        requested: Arc::new(AtomicBool::new(false)),
    };
    let error = transport::Error::Io(std::io::Error::new(
        std::io::ErrorKind::UnexpectedEof,
        "peer closed connection without sending TLS close_notify",
    ));
    let reason = transcript.failure("Transport failed", &error).await;
    assert_eq!(reason, "The connection to the server was lost.");
    let Some(Event::Diagnostic(crate::DiagnosticEvent::Diagnostic { message, .. })) =
        received.recv().await
    else {
        panic!("no diagnostic");
    };
    assert!(message.contains("close_notify"), "{message}");
}

#[tokio::test]
async fn a_refused_send_keeps_the_queue_reason_and_logs_the_cause() {
    // A full queue is a reason the user can act on, not a generic error.
    assert_eq!(
        stream_error_reason(&transport::Error::OutgoingQueueFull),
        REASON_QUEUE_FULL
    );
    assert_eq!(
        user_reason(&transport::Error::OutgoingQueueFull),
        REASON_QUEUE_FULL
    );
    let (sender, mut received) = mpsc::channel(8);
    let transcript = Transcript {
        events: EventSender::new(sender),
        started: Instant::now(),
        registered: true,
        requested: Arc::new(AtomicBool::new(false)),
    };
    let error = transport::Error::Io(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "peer closed connection without sending TLS close_notify",
    ));
    transcript.send_refused("Send failed", &error).await;
    let Some(Event::Diagnostic(crate::DiagnosticEvent::Diagnostic { message, .. })) =
        received.recv().await
    else {
        panic!("no diagnostic");
    };
    assert!(
        message.starts_with("Send failed:") && message.contains("close_notify"),
        "{message}"
    );
    assert_eq!(stream_error_reason(&error), REASON_LOST);
}

#[tokio::test]
async fn refused_sends_get_the_same_short_reasons() {
    let (sender, mut received) = mpsc::channel(8);
    let transcript = Transcript {
        events: EventSender::new(sender),
        started: Instant::now(),
        registered: true,
        requested: Arc::new(AtomicBool::new(false)),
    };
    let full = transport::Error::OutgoingQueueFull;
    let broken = transport::Error::Io(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "write failed in the vendored library",
    ));
    for (error, reason) in [(&full, REASON_QUEUE_FULL), (&broken, REASON_LOST)] {
        transcript.send_refused("Send failed", error).await;
        let Some(Event::Diagnostic(crate::DiagnosticEvent::Diagnostic { message, .. })) =
            received.recv().await
        else {
            panic!("no diagnostic");
        };
        assert!(message.starts_with("Send failed:"), "{message}");
        assert!(!reason.contains("vendored"), "{reason}");
        assert_eq!(stream_error_reason(error), reason);
    }
}

#[test]
fn private_messages_tell_nicknames_apart_by_the_connection_casemapping() {
    let message = |line: &str| line.parse::<IrcMessage>().unwrap();
    // `me{m}` writes to `me[m]` (us): one person under RFC 1459, two under
    // ASCII, where it is a message to someone else.
    let to_us = message(":bob!u@h PRIVMSG me{m} :hi");
    assert!(matches!(
        private_message(CaseMapping::Rfc1459, &to_us, "me[m]", false, None),
        Some(Event::Message(crate::MessageEvent::PrivateMessage { .. }))
    ));
    assert!(private_message(CaseMapping::Ascii, &to_us, "me[m]", false, None).is_none());
    // A line from `me{m}` to someone else is our own relayed line only when
    // `me{m}` is us.
    let from_other = message(":me{m}!u@h PRIVMSG bob :hi");
    assert!(matches!(
        private_message(CaseMapping::Rfc1459, &from_other, "me[m]", false, None),
        Some(Event::Message(
            crate::MessageEvent::OwnPrivateMessage { .. }
        ))
    ));
    assert!(private_message(CaseMapping::Ascii, &from_other, "me[m]", false, None).is_none());
}

/// `has_line_break` and the socket gate in `irc-proto` (`is_single_line`,
/// used by `LineCodec::encode`) must agree on which characters break a line.
#[test]
fn has_line_break_matches_the_codec_gate() {
    for ch in (0..=0x7f_u8)
        .map(char::from)
        .chain(['\u{85}', '\u{2028}', '\u{2029}'])
    {
        let text = format!("a{ch}b");
        assert_eq!(
            has_line_break(&text),
            !irc_proto::line::is_single_line(&text),
            "disagree on {ch:?}"
        );
    }
    assert!(!has_line_break("plain text"));
}

#[test]
fn nkf_compatible_characters_get_no_reference_and_utf8_text_stays_as_typed() {
    let text = "〜‖—−¢£¬¦¥‾";
    // Sent in ISO-2022-JP here, or only judged as it for a proxy further on:
    // none is referred to, and the text itself is not replaced.
    for (encoding, mode) in [
        ("ISO-2022-JP", CharRefMode::Auto),
        ("UTF-8", CharRefMode::Iso2022Jp),
    ] {
        let (mut connection, mut queued) = queueing_connection(encoding, true, &[]);
        connection.char_refs = mode;
        connection.send_message("#t", text, false).unwrap();
        assert_eq!(queued_texts(&mut queued), [(text.into(), text.into())]);
    }
    for encoding in ["Shift_JIS", "EUC-JP"] {
        let (connection, _queued) = queueing_connection(encoding, false, &[]);
        connection.send_message("#t", text, false).unwrap();
    }
}

#[test]
fn an_echo_of_replaced_characters_confirms_the_message() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut lines = BufReader::new(socket.try_clone().unwrap());
        register_with(&mut socket, &mut lines, "echo-message", "NETWORK=t");
        for want in [
            "PRIVMSG #test \u{1b}$B!A\u{1b}(B\\",
            "PRIVMSG #test :\u{1}ACTION \u{1b}$B!A\u{1b}(B\\\u{1}",
            // A message of its own `:` in front of SOH is not a CTCP.
            "PRIVMSG #test ::\u{1}PING \u{1b}$B!A\u{1b}(B\\\u{1}",
        ] {
            let sent = read_client_line(&mut lines);
            assert_eq!(sent, want);
            socket
                .write_all(format!("@msgid=e1 :alice!u@h {sent}\r\n").as_bytes())
                .unwrap();
        }
        let _ = read_client_line(&mut lines);
    });
    let mut config = plain_config(port, sending_options());
    config.encoding = "ISO-2022-JP".into();
    let mut connection = Connection::connect(config).unwrap();
    wait_for(&mut connection, |e| {
        matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. }))
    });
    for line in ["〜¥", "/me 〜¥", ":\u{1}PING 〜¥\u{1}"] {
        if line.starts_with('/') {
            connection.send_command(line, Some("#test")).unwrap();
        } else {
            connection.send_message("#test", line, false).unwrap();
        }
        let event = wait_for(&mut connection, |e| {
            matches!(
                e,
                Event::Message(crate::MessageEvent::OutgoingConfirmed { .. })
            )
        });
        // Nothing replaces the line as typed.
        assert!(matches!(
            event,
            Event::Message(crate::MessageEvent::OutgoingConfirmed { text: None, action: None, msgid: Some(ref id), .. })
                if id == "e1"
        ));
    }
    connection.disconnect().unwrap();
    server.join().unwrap();
}

#[test]
fn iso2022jp_passwords_and_ctcp_arguments_are_not_replaced() {
    let (connection, mut queued) = queueing_connection("ISO-2022-JP", true, &[]);
    // Refused as before, rather than sent as another character.
    for line in [
        "/msg NickServ IDENTIFY 〜",
        "/notice bob,NickServ 〜",
        "/ctcp bob PING 〜",
        "/quote PRIVMSG NickServ :IDENTIFY 〜",
    ] {
        assert!(connection.send_command(line, None).is_err(), "{line}");
    }
    assert!(queued.try_recv().is_err());

    // The automatic PING reply returns the bytes it was sent.
    let (port, server) = spawn_fake_server(Duration::from_secs(5), |mut io| {
        register_with(&mut io.socket, &mut io.reader, "", "NETWORK=t");
        // The encoder returns to ASCII at the end of its text.
        let body = "\u{1}PING a\u{1b}(J\\~\u{1}\u{1b}(B";
        io.socket
            .write_all(format!(":bob!u@h PRIVMSG alice :{body}\r\n").as_bytes())
            .unwrap();
        assert_eq!(
            read_client_line(&mut io.reader),
            format!("NOTICE bob :{body}")
        );
        assert_eq!(
            read_client_line(&mut io.reader),
            "PRIVMSG NickServ :IDENTIFY a\u{1b}(J\\~\u{1b}(B"
        );
        let _ = read_client_line(&mut io.reader);
    });
    let mut config = plain_config(port, sending_options());
    config.encoding = "ISO-2022-JP".into();
    let mut connection = Connection::connect(config).unwrap();
    wait_for(&mut connection, |e| {
        matches!(e, Event::Channel(crate::ChannelEvent::Joined { .. }))
    });
    wait_for(&mut connection, |e| {
        matches!(e, Event::Diagnostic(crate::DiagnosticEvent::CtcpLine(_)))
    });
    connection
        .send_command("/msg NickServ IDENTIFY a¥‾", None)
        .unwrap();
    wait_for(&mut connection, |e| {
        matches!(
            e,
            Event::Message(crate::MessageEvent::OutgoingAccepted { .. })
        )
    });
    connection.disconnect().unwrap();
    server.join().unwrap();
}

#[test]
fn surplus_mode_argument_keeps_renamed_role() {
    let mut roster = RosterTracker::default();
    let isupport = Isupport::default();
    let mut feed = |line: &str| {
        let message: IrcMessage = line.parse().unwrap();
        roster.apply(&message, &isupport, |nickname| nickname == "me")
    };
    feed(":me!u@h JOIN #c");
    feed(":irc 353 me = #c :@old me");
    feed(":irc 366 me #c :End of /NAMES list.");
    assert_eq!(
        feed(":old!u@h NICK renamed"),
        [(
            "#c".to_owned(),
            MemberChange::Renamed {
                from: "old".into(),
                to: "renamed".into(),
            }
        )]
    );
    // An argument the CHANMODES table does not tie to a user is no role change.
    assert!(feed(":irc MODE #c +v renamed extra").is_empty());
    // A real `-o` takes the role away.
    assert_eq!(
        feed(":irc MODE #c -o renamed"),
        [("#c".to_owned(), MemberChange::Role(member("renamed")))]
    );
}

#[test]
fn part_after_late_casemapping_keeps_the_remaining_channel_roster_live() {
    let mut roster = RosterTracker::default();
    let mut isupport = Isupport::default();
    isupport.casemapping = CaseMapping::Ascii;
    roster.rekey(isupport.casemapping);
    let mut feed = |line: &str, isupport: &Isupport| {
        let message: IrcMessage = line.parse().unwrap();
        roster.apply(&message, isupport, |nickname| nickname == "me")
    };

    feed(":me!u@h JOIN #room[", &isupport);
    feed(":irc 353 me = #room[ :alice", &isupport);
    feed(":irc 366 me #room[ :End of NAMES", &isupport);
    feed(":me!u@h JOIN #room{", &isupport);
    feed(":irc 353 me = #room{ :bob", &isupport);
    feed(":irc 366 me #room{ :End of NAMES", &isupport);
    drop(feed);
    isupport.casemapping = CaseMapping::Rfc1459;
    roster.rekey(isupport.casemapping);
    assert_eq!(roster.members.channel_names().len(), 2);
    assert_eq!(roster.members.len("#room["), Some(1));
    let mut feed = |line: &str, isupport: &Isupport| {
        let message: IrcMessage = line.parse().unwrap();
        roster.apply(&message, isupport, |nickname| nickname == "me")
    };

    assert!(feed(":me!u@h PART #room{", &isupport).is_empty());
    assert_eq!(
        feed(":alice!u@h PART #room[", &isupport),
        [(
            "#room[".to_owned(),
            MemberChange::Left {
                nickname: "alice".into()
            }
        )]
    );
    assert!(!roster.presence.in_channel("#room[", "alice"));
    assert!(!roster.presence.in_channel("#room[", "bob"));
}

#[test]
fn parting_either_rekeyed_channel_keeps_only_the_other_membership() {
    for (leave, stay, member) in [("#room[", "#room{", "bob"), ("#room{", "#room[", "alice")] {
        let mut roster = RosterTracker::default();
        let mut isupport = Isupport::default();
        isupport.casemapping = CaseMapping::Ascii;
        roster.rekey(isupport.casemapping);
        let mut feed = |line: &str| {
            let message: IrcMessage = line.parse().unwrap();
            roster.apply(&message, &isupport, |nickname| nickname == "me")
        };
        feed(&format!(":me!u@h JOIN {leave}"));
        feed(&format!(":{member}!u@h JOIN {leave}"));
        feed(&format!(":me!u@h JOIN {stay}"));
        let survivor = if member == "bob" { "alice" } else { "bob" };
        feed(&format!(":{survivor}!u@h JOIN {stay}"));
        drop(feed);

        isupport.casemapping = CaseMapping::Rfc1459;
        roster.rekey(isupport.casemapping);
        let leave_line = format!(":me!u@h PART {leave}");
        let message: IrcMessage = leave_line.parse().unwrap();
        roster.apply(&message, &isupport, |nickname| nickname == "me");
        let peer_part = format!(":{survivor}!u@h PART {stay}");
        let message: IrcMessage = peer_part.parse().unwrap();
        assert_eq!(
            roster.apply(&message, &isupport, |nickname| nickname == "me"),
            [(
                stay.to_owned(),
                MemberChange::Left {
                    nickname: survivor.to_owned()
                }
            )]
        );
        assert!(!roster.presence.in_channel(stay, survivor));
        assert!(!roster.presence.shares(member, None));
    }
}

#[test]
fn names_after_rekey_updates_the_joined_spelling_without_adding_an_alias() {
    let mut roster = RosterTracker::default();
    let mut isupport = Isupport::default();
    isupport.casemapping = CaseMapping::Ascii;
    roster.rekey(isupport.casemapping);
    let mut feed = |line: &str| {
        let message: IrcMessage = line.parse().unwrap();
        let changes = roster.apply(&message, &isupport, |nickname| nickname == "me");
        roster.names_end(&message, &isupport);
        changes
    };
    feed(":me!u@h JOIN #room[");
    feed(":irc 353 me = #room[ :alice");
    feed(":irc 366 me #room[ :End of NAMES");
    drop(feed);

    isupport.casemapping = CaseMapping::Rfc1459;
    roster.rekey(isupport.casemapping);
    let mut feed = |line: &str| {
        let message: IrcMessage = line.parse().unwrap();
        let changes = roster.apply(&message, &isupport, |nickname| nickname == "me");
        roster.names_end(&message, &isupport);
        changes
    };
    feed(":irc 353 me = #room{ :bob");
    drop(feed);
    let end: IrcMessage = ":irc 366 me #room{ :End of NAMES".parse().unwrap();
    let events = roster.names_end(&end, &isupport);
    assert_eq!(roster.members.channel_names(), ["#room["]);
    assert_eq!(roster.members.len("#room["), Some(1));
    assert!(roster.presence.in_channel("#room[", "bob"));
    assert!(!roster.presence.in_channel("#room[", "alice"));
    assert!(matches!(
        events.as_ref(),
        Some(Event::Roster(crate::RosterEvent::Names { channel, users }))
            if channel == "#room{" && users.iter().any(|member| member.nickname == "bob")
    ));
}

#[test]
fn ambiguous_part_keeps_both_rows_and_exact_part_then_folded_names_update_the_survivor() {
    let mut roster = RosterTracker::default();
    let mut isupport = Isupport::default();
    isupport.casemapping = CaseMapping::Ascii;
    roster.rekey(isupport.casemapping);
    let mut feed = |line: &str| {
        let message: IrcMessage = line.parse().unwrap();
        let changes = roster.apply(&message, &isupport, |nickname| nickname == "me");
        roster.names_end(&message, &isupport);
        changes
    };
    feed(":me!u@h JOIN #room[[");
    feed(":irc 353 me = #room[[ :alice");
    feed(":irc 366 me #room[[ :End of NAMES");
    feed(":me!u@h JOIN #room{{");
    feed(":irc 353 me = #room{{ :bob");
    feed(":irc 366 me #room{{ :End of NAMES");
    drop(feed);

    isupport.casemapping = CaseMapping::Rfc1459;
    roster.rekey(isupport.casemapping);
    let mut feed = |line: &str| {
        let message: IrcMessage = line.parse().unwrap();
        let changes = roster.apply(&message, &isupport, |nickname| nickname == "me");
        roster.names_end(&message, &isupport);
        changes
    };
    // No exact spelling and two joined candidates: nothing is released.
    assert!(feed(":me!u@h PART #ROOM[[").is_empty());
    assert!(feed(":me!u@h KICK #ROOM{{ me").is_empty());
    let mut names = roster.members.channel_names();
    names.sort();
    assert_eq!(names, ["#room[[", "#room{{"]);
    assert!(roster.presence.in_channel("#room{{", "bob"));
    assert!(roster.presence.in_channel("#room[[", "alice"));
    let mut feed = |line: &str| {
        let message: IrcMessage = line.parse().unwrap();
        let changes = roster.apply(&message, &isupport, |nickname| nickname == "me");
        roster.names_end(&message, &isupport);
        changes
    };
    // The exact spelling releases only its own row.
    feed(":me!u@h PART #room[[");
    feed(":irc 353 me = #room[{ :newpeer");
    drop(feed);
    let end: IrcMessage = ":irc 366 me #room[{ :End of NAMES".parse().unwrap();
    let events = roster.names_end(&end, &isupport);

    assert_eq!(roster.members.channel_names(), ["#room{{"]);
    assert_eq!(roster.members.len("#room{{"), Some(1));
    assert!(roster.presence.in_channel("#room{{", "newpeer"));
    assert!(!roster.presence.in_channel("#room{{", "bob"));
    assert!(!roster.presence.in_channel("#room{{", "alice"));
    assert!(matches!(
        events.as_ref(),
        Some(Event::Roster(crate::RosterEvent::Names { channel, users }))
            if channel == "#room[{" && users.iter().any(|member| member.nickname == "newpeer")
    ));
}

/// Registration with CAP and PASS, then what the server's 005 changes: the
/// rank symbols of `PREFIX` and the channel types of `CHANTYPES`. The next
/// connection starts again from the defaults.
#[test]
fn isupport_ranks_and_channel_types_apply_to_one_connection() {
    // The server's 005 waits for the check of what applies before it.
    let (checked, check) = std::sync::mpsc::channel();
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            mut reader,
        } = io;
        assert_eq!(read_client_line(&mut reader), "CAP LS 302");
        assert_eq!(read_client_line(&mut reader), "PASS secret");
        assert_eq!(read_client_line(&mut reader), "NICK alice");
        assert!(read_client_line(&mut reader).starts_with("USER "));
        socket
            .write_all(b":server CAP * LS :server-time\r\n")
            .unwrap();
        while !read_client_line(&mut reader).starts_with("CAP REQ") {}
        socket
            .write_all(b":server CAP * ACK :server-time\r\n")
            .unwrap();
        while read_client_line(&mut reader) != "CAP END" {}
        check.recv().unwrap();
        socket
            .write_all(
                b":server 001 alice :Welcome\r\n\
                  :server 005 alice PREFIX=(Yov)!@+ CHANTYPES=#+ :are supported\r\n\
                  :server 376 alice :End of MOTD\r\n",
            )
            .unwrap();
        assert_eq!(read_client_line(&mut reader), "JOIN #test");
        assert_eq!(read_client_line(&mut reader), "JOIN +plus");
        socket
            .write_all(
                b":alice!u@h JOIN +plus\r\n\
                  :server 353 alice = +plus :!@boss +carol alice\r\n\
                  :server 366 alice +plus :End of NAMES\r\n\
                  :carol!u@h PRIVMSG +plus :hi\r\n\
                  :server MODE +plus +o carol\r\n\
                  :server 005 alice PREFIX=(Yov)$@+ :are supported\r\n\
                  :server 005 alice -PREFIX :are supported\r\n",
            )
            .unwrap();
        let _ = reader.read_line(&mut String::new());
    });
    let mut config = plain_config(
        port,
        Ircv3Options {
            server_time: true,
            ..Ircv3Options::default()
        },
    );
    config.server_password = Some("secret".into());
    config.allow_plaintext_pass = true;
    let mut connection = Connection::connect(config.clone()).unwrap();
    assert!(!connection.is_channel("+plus"));
    checked.send(()).unwrap();
    wait_for(&mut connection, |e| {
        matches!(
            e,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    while !connection.is_channel("+plus") {
        assert!(Instant::now() < deadline, "CHANTYPES did not apply");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!connection.is_channel("&local"));
    connection.send_command("/join +plus", None).unwrap();
    let names = wait_for(&mut connection, |e| {
        matches!(e, Event::Roster(crate::RosterEvent::Names { .. }))
    });
    let Event::Roster(crate::RosterEvent::Names { channel, mut users }) = names else {
        unreachable!();
    };
    users.sort_by_key(|user| user.label().into_owned());
    assert_eq!(channel, "+plus");
    assert_eq!(labels(&users), ["!boss", "+carol", "alice"]);
    wait_for(
        &mut connection,
        |e| matches!(e, Event::Message(crate::MessageEvent::ChannelMessage { channel, .. }) if channel == "+plus"),
    );
    let role = wait_for(
        &mut connection,
        |e| matches!(e, Event::Roster(crate::RosterEvent::ChannelActivity { members, .. }) if !members.is_empty()),
    );
    let Event::Roster(crate::RosterEvent::ChannelActivity {
        channel, members, ..
    }) = role
    else {
        unreachable!();
    };
    assert_eq!(channel, "+plus");
    assert_eq!(members, [MemberChange::Role(member("@carol"))]);
    // A changed PREFIX lists the members again, and so does withdrawing it.
    for expected in [["$boss", "@carol", "alice"], ["@boss", "@carol", "alice"]] {
        let names = wait_for(&mut connection, |e| {
            matches!(e, Event::Roster(crate::RosterEvent::Names { .. }))
        });
        let Event::Roster(crate::RosterEvent::Names { users, .. }) = names else {
            unreachable!();
        };
        let mut users = labels(&users);
        users.sort();
        assert_eq!(users, expected);
    }
    connection.disconnect().unwrap();
    server.join().unwrap();

    let (port, server) = spawn_fake_server(Duration::from_secs(5), |io| {
        let FakeServerIo {
            mut socket,
            mut reader,
        } = io;
        while !read_client_line(&mut reader).starts_with("USER ") {}
        socket.write_all(b":server 001 alice :Welcome\r\n").unwrap();
        let _ = reader.read_line(&mut String::new());
    });
    config.port = port;
    config.server_password = None;
    config.ircv3 = Ircv3Options::default();
    let mut connection = Connection::connect(config).unwrap();
    wait_for(&mut connection, |e| {
        matches!(
            e,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
    });
    assert!(!connection.is_channel("+plus"));
    assert!(connection.is_channel("&local"));
    connection.disconnect().unwrap();
    server.join().unwrap();
}

/// The words of a command are read with the fixed rule, whatever the server
/// announced; the selected channel is one by the server's `CHANTYPES`.
#[test]
fn a_plus_word_in_a_command_is_not_a_channel() {
    let mut isupport = Isupport::default();
    isupport.apply(&":s 005 me CHANTYPES=#&!+ :are supported".parse().unwrap());
    let parse = |line: &str, selected: Option<&str>| {
        super::parse_slash_command(isupport.chantypes, line, selected).map(
            |outgoing| match outgoing {
                Outgoing::Raw(message) => message.to_string().trim_end().to_owned(),
                _ => panic!("not a raw command"),
            },
        )
    };
    for (line, selected, wire) in [
        (
            "/part +locked thanks",
            "#review",
            "PART #review :+locked thanks",
        ),
        ("/topic +1 to this", "#review", "TOPIC #review :+1 to this"),
        ("/mode +i", "#review", "MODE #review +i"),
        ("/kick +x", "#review", "KICK #review +x"),
        ("/part bye", "+review", "PART +review bye"),
        ("/topic", "+review", "TOPIC +review"),
        ("/mode +m", "+review", "MODE +review +m"),
        ("/kick bob", "+review", "KICK +review bob"),
        ("/invite bob", "+review", "INVITE bob +review"),
        ("/part #other bye", "+review", "PART #other bye"),
        ("/quote MODE +i", "#review", "MODE +i"),
    ] {
        assert_eq!(parse(line, Some(selected)).as_deref(), Ok(wire), "{line}");
    }
    assert!(parse("/part +locked", None).is_err());
    assert!(parse("/invite bob +locked", Some("#review")).is_err());
}

/// A `PREFIX` change that makes our role more than voice ends the pending
/// rejoin to regain operator status.
#[test]
fn a_prefix_change_that_promotes_us_cancels_the_pending_rejoin() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), |io| {
        let FakeServerIo { mut socket, reader } = io;
        let mut lines = reader.lines();
        while !lines.next().unwrap().unwrap().starts_with("USER ") {}
        socket
            .write_all(
                b":server 001 me :Welcome\r\n:server 005 me PREFIX=(ovY)@+% :are supported\r\n\
                  :server 376 me :End of MOTD\r\n",
            )
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "JOIN #a");
        // Alone, with a role below voice: a rejoin is now pending, and the
        // new PREFIX follows before it is due.
        socket
            .write_all(
                b":me!u@h JOIN #a\r\n:server 353 me = #a :%me\r\n:server 366 me #a :End\r\n\
                  :server 005 me PREFIX=(oYv)@%+ :are supported\r\n",
            )
            .unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "MODE #a");
        // A rejoin also waits for the channel's modes.
        socket.write_all(b":server 324 me #a +nt\r\n").unwrap();
        thread::sleep(Duration::from_millis(600));
        socket.write_all(b"PING :still\r\n").unwrap();
        let next = lines.next().unwrap().unwrap();
        assert!(next.starts_with("PONG"), "{next}");
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "me".into(), vec!["#a".into()]);
    config.port = port;
    config.use_tls = false;
    config.regain_ops = true;
    let mut connection = Connection::connect(config).unwrap();
    for expected in ["%me", "%me"] {
        let names = wait_for(&mut connection, |e| {
            matches!(e, Event::Roster(crate::RosterEvent::Names { .. }))
        });
        let Event::Roster(crate::RosterEvent::Names { users, .. }) = names else {
            unreachable!();
        };
        assert_eq!(labels(&users), [expected]);
    }
    server.join().unwrap();
}

// The order a connection is closed in, over TCP and TLS (#1465).

/// The server end of a fake connection, plain or TLS with the upload
/// fixture's certificate, which no client trusts.
trait ServerStream: std::io::Read + Write {
    fn close(&mut self);
}

impl ServerStream for std::net::TcpStream {
    fn close(&mut self) {
        self.shutdown(std::net::Shutdown::Write).unwrap();
    }
}

impl ServerStream for rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream> {
    fn close(&mut self) {
        self.conn.send_close_notify();
        self.flush().unwrap();
        self.sock.shutdown(std::net::Shutdown::Write).unwrap();
    }
}

fn tls_server(socket: std::net::TcpStream) -> Box<dyn ServerStream> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from(
            include_bytes!("../../upload/src/testdata/filehost-leaf.der").to_vec(),
        )],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
            include_bytes!("../../upload/src/testdata/filehost-leaf.key.der").to_vec(),
        )),
    )
    .unwrap();
    let connection = rustls::ServerConnection::new(Arc::new(config)).unwrap();
    Box::new(rustls::StreamOwned::new(connection, socket))
}

fn read_until_command(server: &mut BufReader<Box<dyn ServerStream>>, command: &str) -> String {
    loop {
        let mut line = String::new();
        assert_ne!(server.read_line(&mut line).unwrap(), 0, "no {command}");
        if line.starts_with(command) {
            break line.trim_end().to_owned();
        }
    }
}

/// Starts a server that registers the client and hands it to `script`, and
/// returns the registered connection with the script's thread.
fn registered_with<T: Send + 'static>(
    tls: bool,
    script: impl FnOnce(BufReader<Box<dyn ServerStream>>) -> T + Send + 'static,
) -> (Connection, thread::JoinHandle<T>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let stream = if tls {
            tls_server(socket)
        } else {
            Box::new(socket) as Box<dyn ServerStream>
        };
        let mut server = BufReader::new(stream);
        read_until_command(&mut server, "USER ");
        server
            .get_mut()
            .write_all(b":server 001 alice :Welcome\r\n:server 376 alice :End of MOTD\r\n")
            .unwrap();
        server.get_mut().flush().unwrap();
        script(server)
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    config.use_tls = tls;
    config.verify_tls_certificates = false;
    let mut connection = Connection::connect(config).unwrap();
    wait_for(&mut connection, |e| {
        matches!(
            e,
            Event::Connection(crate::ConnectionEvent::Registered { .. })
        )
    });
    (connection, server)
}

#[test]
fn quit_closes_the_write_side_and_then_reads_the_server_to_its_end() {
    for tls in [false, true] {
        let (half_closed, client_half_closed) = std_mpsc::channel();
        let (go_on, server_may_close) = std_mpsc::channel::<()>();
        let (mut connection, server) = registered_with(tls, move |mut server| {
            let quit = read_until_command(&mut server, "QUIT ");
            // End of file while we have not closed anything: the client shut
            // its side down (with TLS, by close_notify; a bare FIN would be
            // an error here).
            let mut rest = Vec::new();
            std::io::Read::read_to_end(&mut server, &mut rest).unwrap();
            half_closed.send(()).unwrap();
            server_may_close.recv().unwrap();
            // The client still reads.
            server
                .get_mut()
                .write_all(b"ERROR :Closing Link\r\n")
                .unwrap();
            server.get_mut().close();
            (quit, rest)
        });
        connection.disconnect().unwrap();
        client_half_closed
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(
            !connection.wait_closed(Duration::from_millis(100)),
            "tls={tls}: dropped the link before the server closed it"
        );
        go_on.send(()).unwrap();
        wait_for(&mut connection, |e| {
            matches!(e, Event::Connection(crate::ConnectionEvent::Closed(_)))
        });
        assert!(connection.wait_closed(Duration::from_secs(5)));
        let (quit, rest) = server.join().unwrap();
        assert_eq!(quit, "QUIT :Leaving CayenChat", "tls={tls}");
        assert!(rest.is_empty(), "tls={tls}: {rest:?}");
    }
}

#[test]
fn a_server_that_closes_the_link_ends_the_connection() {
    for tls in [false, true] {
        let (mut connection, server) = registered_with(tls, |mut server| server.get_mut().close());
        let ended = wait_for(&mut connection, |e| {
            matches!(
                e,
                Event::Connection(crate::ConnectionEvent::Disconnected(_))
            )
        });
        assert_eq!(
            ended,
            Event::Connection(crate::ConnectionEvent::Disconnected(
                "Server closed the connection.".into()
            )),
            "tls={tls}"
        );
        assert!(connection.wait_closed(Duration::from_secs(5)));
        server.join().unwrap();
    }
}

#[test]
fn an_untrusted_certificate_is_refused_unless_verification_is_off() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        // The handshake fails on the client's alert.
        let mut server = tls_server(socket);
        let _ = server.read(&mut [0; 1]);
    });
    let mut config = ConnectionConfig::tls("127.0.0.1".into(), "alice".into(), vec![]);
    config.port = port;
    let mut connection = Connection::connect(config).unwrap();
    let ended = wait_for(&mut connection, |e| {
        matches!(
            e,
            Event::Connection(crate::ConnectionEvent::Disconnected(_))
        )
    });
    assert_eq!(
        ended,
        Event::Connection(crate::ConnectionEvent::Disconnected(
            REASON_CERTIFICATE.into()
        ))
    );
    server.join().unwrap();
}

#[test]
fn history_lines_do_not_change_current_accounts_or_avatars() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        assert_eq!(read_client_line(&mut lines), "CAP LS 302");
        socket
            .write_all(
                b":srv CAP * LS :batch account-notify extended-join draft/metadata-2=max-subs=10 metadata-notify\r\n",
            )
            .unwrap();
        let mut requested = Vec::new();
        while !requested.iter().any(|line: &String| line == "CAP END") {
            requested.push(read_client_line(&mut lines));
            if requested
                .last()
                .is_some_and(|line| line.starts_with("CAP REQ"))
            {
                let caps = requested
                    .last()
                    .unwrap()
                    .trim_start_matches("CAP REQ ")
                    .to_owned();
                socket
                    .write_all(format!(":srv CAP * ACK :{caps}\r\n").as_bytes())
                    .unwrap();
            }
        }
        socket
            .write_all(b":srv 001 alice :Welcome\r\n:srv 376 alice :End\r\n")
            .unwrap();
        assert_eq!(read_client_line(&mut lines), "METADATA * SUB avatar");
        assert_eq!(read_client_line(&mut lines), "METADATA * GET avatar");
        assert_eq!(read_client_line(&mut lines), "JOIN #test");
        socket
            .write_all(
                b":srv 770 alice avatar\r\n\
:alice!u@h JOIN #test\r\n\
:bob!u@h JOIN #test bob-acct :Bob\r\n\
:srv 353 alice = #test :alice bob\r\n\
:srv 366 alice #test :End\r\n\
:bob!u@h METADATA bob avatar * :https://example.com/bob.png\r\n\
:srv BATCH +H znc.in/playback #test\r\n\
@batch=H :bob!u@h NICK bobby\r\n\
@batch=H :bob!u@h PART #test\r\n\
@batch=H :alice!u@h PART #test\r\n\
@batch=H :bob!u@h QUIT :old\r\n\
:srv BATCH -H\r\n\
:bob!u@h PRIVMSG #test :mid\r\n\
:bob!u@h NICK robert\r\n\
:robert!u@h PRIVMSG #test :end\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let options = Ircv3Options {
        batch: true,
        metadata: true,
        accounts: true,
        ..Ircv3Options::default()
    };
    let events = run_fixture(plain_config(port, options), |events| {
        channel_messages(events).len() == 2
    });
    server.join().unwrap();
    // The history (to bobby) and the live rename (to robert) differ, so each
    // point shows which line moved the tracking.
    let mid = events
        .iter()
        .position(|e| {
            matches!(e, Event::Message(crate::MessageEvent::ChannelMessage { text, .. }) if text == "mid")
        })
        .unwrap();
    let accounts = |events: &[Event]| -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                Event::Roster(crate::RosterEvent::UserAccount {
                    nickname, account, ..
                }) => Some(format!("{nickname} {}", account.as_deref().unwrap_or("-"))),
                Event::Roster(crate::RosterEvent::UserAccountForgotten { nickname }) => {
                    Some(format!("{nickname} gone"))
                }
                _ => None,
            })
            .collect()
    };
    // After the history: bob still has his account and picture.
    assert_eq!(accounts(&events[..mid]), ["bob bob-acct"]);
    assert_eq!(
        avatar_events(&events[..mid]),
        ["bob=https://example.com/bob.png"]
    );
    // After the live rename: both moved to robert, once.
    assert_eq!(accounts(&events[mid..]), ["bob gone", "robert bob-acct"]);
    assert_eq!(avatar_events(&events[mid..]), ["bob->robert"]);
    // The membership the other trackers read moves once as well: the live
    // NICK only, so a later live departure finds bob under the right nick.
    let renamed = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::Roster(crate::RosterEvent::ChannelActivity {
                    kind: ChannelActivityKind::NickChanged { .. },
                    members,
                    ..
                }) if !members.is_empty()
            )
        })
        .count();
    assert_eq!(renamed, 1);
}

/// Registers against a server that offers `offer`, plays `script`, answers
/// each `WHO` with a plain reply, and returns every line the client sent
/// within `window`. The connection then ends on a channel message.
fn lines_sent_after(
    offer: &'static str,
    isupport: &'static str,
    options: Ircv3Options,
    script: impl Into<String>,
    window: Duration,
) -> Vec<String> {
    let script: String = script.into();
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: lines,
        } = io;
        let mut lines = lines;
        register_with(&mut socket, &mut lines, offer, isupport);
        socket.write_all(script.as_bytes()).unwrap();
        // A socket read timeout is not reliable on every platform: read on
        // another thread and wait on a channel.
        socket.set_read_timeout(None).unwrap();
        let (line_tx, line_rx) = std::sync::mpsc::channel();
        let reader = thread::spawn(move || {
            let mut line = String::new();
            while matches!(lines.read_line(&mut line), Ok(n) if n > 0) {
                let _ = line_tx.send(line.trim_end().to_owned());
                line.clear();
            }
        });
        let deadline = Instant::now() + window;
        let mut sent = Vec::new();
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            let Ok(line) = line_rx.recv_timeout(left) else {
                break;
            };
            if let Some(nick) = line.strip_prefix("WHO ").filter(|n| !n.contains(' ')) {
                let reply = format!(
                    ":srv 352 alice * ~{nick} host srv {nick} H :0 {nick}\r\n:srv 315 alice {nick} :End\r\n"
                );
                socket.write_all(reply.as_bytes()).unwrap();
            }
            // A channel query ends at once, so the next one may go out.
            if let Some(target) = line.strip_prefix("WHO #") {
                let channel = target.split(' ').next().unwrap();
                let reply = format!(":srv 315 alice #{channel} :End\r\n");
                socket.write_all(reply.as_bytes()).unwrap();
            }
            sent.push(line);
        }
        socket
            .write_all(b":dave!u@h PRIVMSG #test :done\r\n")
            .unwrap();
        reader.join().unwrap();
        sent
    });
    run_fixture(plain_config(port, options), |events| {
        channel_messages(events)
            .iter()
            .any(|(text, _)| text == "done")
    });
    server.join().unwrap()
}

const PEER_SPEAKERS: &str = ":srv 353 alice = #test :alice tom bob\r\n\
:srv 366 alice #test :End\r\n\
:tom!u@h PRIVMSG #test :hi\r\n\
:bob!u@h PRIVMSG #test :hi\r\n";

/// Two speakers queue avatar lookups (tom first, bob after the pacing delay),
/// then `after` arrives. Returns whether `WHO bob` was sent.
fn peer_lookup_of_bob_after(after: &str) -> bool {
    let options = Ircv3Options {
        batch: true,
        peer_avatars: true,
        ..Ircv3Options::default()
    };
    lines_sent_after(
        "batch",
        "",
        options,
        format!("{PEER_SPEAKERS}{after}"),
        Duration::from_millis(3500),
    )
    .iter()
    .any(|line| line == "WHO bob")
}

#[test]
fn a_peer_lookup_survives_history_and_ends_with_the_live_departure() {
    // Control: nothing else happens, so bob is looked up.
    assert!(peer_lookup_of_bob_after(""));
    // A past rename of bob is not his rename now: he is still looked up.
    assert!(peer_lookup_of_bob_after(
        ":srv BATCH +H znc.in/playback #test\r\n\
@batch=H :bob!u@h NICK bobby\r\n\
:srv BATCH -H\r\n"
    ));
    // Our own past rename leaves us alice, so our live PART still cancels
    // the lookup, as it does without any history.
    assert!(!peer_lookup_of_bob_after(
        ":srv BATCH +H znc.in/playback #test\r\n\
@batch=H :alice!u@h NICK oldalice\r\n\
:srv BATCH -H\r\n\
:alice!u@h PART #test\r\n"
    ));
    assert!(!peer_lookup_of_bob_after(":alice!u@h PART #test\r\n"));
}

#[test]
fn a_replayed_join_starts_no_account_query_but_a_live_one_does() {
    let options = || Ircv3Options {
        batch: true,
        accounts: true,
        ..Ircv3Options::default()
    };
    let query = |script: &'static str| {
        lines_sent_after(
            "batch account-notify extended-join",
            "WHOX",
            options(),
            script,
            Duration::from_millis(600),
        )
        .iter()
        .any(|line| line.starts_with("WHO #old %tnar,"))
    };
    assert!(!query(
        ":srv BATCH +H znc.in/playback #old\r\n\
@batch=H :alice!u@h JOIN #old\r\n\
:srv BATCH -H\r\n\
:srv 353 alice = #old :alice bob\r\n\
:srv 366 alice #old :End\r\n"
    ));
    assert!(query(
        ":alice!u@h JOIN #old\r\n\
:srv 353 alice = #old :alice bob\r\n\
:srv 366 alice #old :End\r\n"
    ));
}

#[test]
fn history_nick_and_quit_keep_their_activity_without_changing_who_is_here() {
    let (port, server) = spawn_fake_server(Duration::from_secs(5), move |io| {
        let FakeServerIo {
            mut socket,
            reader: mut lines,
        } = io;
        register_with(&mut socket, &mut lines, "batch", "CHANTYPES=#");
        // History renames us and bob, and bob quits; then the live KICK
        // of "alice" only counts as ours if we are still alice.
        socket
            .write_all(
                b":srv 353 alice = #test :alice bob\r\n\
:srv 366 alice #test :End\r\n\
:srv BATCH +H znc.in/playback #test\r\n\
@batch=H :alice!u@h NICK oldalice\r\n\
@batch=H :bob!u@h NICK bobby\r\n\
@batch=H :bob!u@h QUIT :old\r\n\
:srv BATCH -H\r\n\
:bob!u@h KICK #test alice\r\n",
            )
            .unwrap();
        let _ = read_client_line(&mut lines);
    });
    let options = Ircv3Options {
        batch: true,
        ..Ircv3Options::default()
    };
    let events = run_fixture(plain_config(port, options), |events| {
        events
            .iter()
            .any(|e| matches!(e, Event::Channel(crate::ChannelEvent::Parted { .. })))
    });
    server.join().unwrap();
    let kinds: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Event::Roster(crate::RosterEvent::ChannelActivity {
                kind: ChannelActivityKind::NickChanged { to },
                ..
            }) => Some(format!("nick->{to}")),
            Event::Roster(crate::RosterEvent::ChannelActivity {
                kind: ChannelActivityKind::Quit { .. },
                ..
            }) => Some("quit".to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["nick->oldalice", "nick->bobby", "quit"]);
    // The past lines change nobody's membership or nick.
    assert!(!events.iter().any(|e| matches!(
        e,
        Event::Roster(crate::RosterEvent::ChannelActivity { members, .. })
            if !members.is_empty()
    ) || matches!(
        e,
        Event::Connection(crate::ConnectionEvent::NickChanged { .. })
    )));
}

/// Lines held during an alive check for a user who then renames or quits are
/// not sent to the later holder of the name; others keep their order, and
/// without a rename everything goes out after the answer.
#[test]
fn held_lines_for_a_user_who_left_are_not_sent_after_the_alive_check() {
    for (leave, expected) in [
        (Some(&b":bob!u@h NICK carol\r\n"[..]), &["#control end"][..]),
        (Some(&b":bob!u@h QUIT :bye\r\n"[..]), &["#control end"][..]),
        (
            None,
            &["bob one", "bob two", "bob solo", "#control end"][..],
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (pinged, ping_seen) = std_mpsc::channel();
        let (typed, wait_typed) = std_mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let mut reader = registered_server(listener, b"");
            let mut socket = reader.get_ref().try_clone().unwrap();
            let token = read_alive_token(&mut reader);
            pinged.send(()).unwrap();
            wait_typed.recv().unwrap();
            if let Some(line) = leave {
                socket.write_all(line).unwrap();
                socket.write_all(b":dave!u2@h2 NICK bob\r\n").unwrap();
            }
            socket
                .write_all(format!(":server PONG server :{token}\r\n").as_bytes())
                .unwrap();
            let mut sent = Vec::new();
            loop {
                let line = String::from_utf8(read_line_starting(&mut reader, b"PRIVMSG ")).unwrap();
                let line = line.trim_end().strip_prefix("PRIVMSG ").unwrap().to_owned();
                let done = line.ends_with("end");
                sent.push(line);
                if done {
                    return sent;
                }
            }
        });
        let mut connection = alive_check_connection(port);
        wait_for_event(&mut connection, "registration", |event| {
            matches!(
                event,
                Event::Connection(crate::ConnectionEvent::Registered { .. })
            )
            .then_some(())
        });
        connection.check_alive().unwrap();
        ping_seen.recv_timeout(Duration::from_secs(5)).unwrap();
        let lines = ["one".to_owned(), "two".to_owned()];
        connection
            .send_lines_for("bob", &lines, false, true, Some(ConversationId(42)))
            .unwrap();
        connection
            .send_private_message("bob", "solo", false)
            .unwrap();
        connection.send_message("#control", "end", false).unwrap();
        typed.send(()).unwrap();
        if leave.is_some() {
            wait_for_event(&mut connection, "the notice of dropped lines", |event| {
                matches!(
                    event,
                    Event::Diagnostic(crate::DiagnosticEvent::ServerLine(line))
                        if line.starts_with("3 waiting line(s) not sent")
                )
                .then_some(())
            });
        }
        assert_eq!(server.join().unwrap(), expected);
    }
}

#[test]
fn join_keys_behind_a_wrong_argument_boundary_stay_hidden() {
    for (line, expected) in [
        ("JOIN #chan", "JOIN #chan"),
        ("JOIN #chan dummy", "JOIN #chan [redacted]"),
        ("JOIN #a,#b dummy,dummy", "JOIN #a,#b [redacted]"),
        ("JOIN #chan\u{3000}dummy", "JOIN [redacted]"),
        ("JOIN #chan\tdummy", "JOIN [redacted]"),
        ("JOIN #chan\u{a0}dummy", "JOIN [redacted]"),
        ("join #a,#b\u{3000}dummy", "JOIN [redacted]"),
        ("JOIN #a\u{3000}dummy other", "JOIN [redacted]"),
        ("JOIN :#chan dummy", "JOIN [redacted]"),
        (":me!u@h JOIN :#chan\u{3000}dummy", "JOIN [redacted]"),
        ("JOIN #a, #b dummy, dummy", "JOIN [redacted]"),
    ] {
        let message: IrcMessage = line.parse().unwrap();
        for full_tags in [false, true] {
            assert_eq!(redacted_wire_line(&message, full_tags), expected, "{line}");
        }
    }
}

/// Past the parser's parameter limit the rest of a line stays in one
/// parameter: the mode string, a nickname or even the channel then holds the
/// later words.
#[test]
fn channel_keys_among_many_spaces_stay_hidden() {
    let pad = " ".repeat(16);
    for line in [
        format!("MODE #c +o{pad}kate +k dummy"),
        format!("MODE #c{pad}+o kate +k dummy"),
        format!("MODE #c{pad}+o kate t+k dummy"),
        format!("MODE #c{pad}o kate +k dummy"),
        format!("MODE #c{pad}t+k dummy"),
        format!("MODE{pad}#c +o kate +k dummy"),
        format!(":srv 324 me #c +o{pad}kate t+k dummy"),
        format!(":srv 324 me #c{pad}+nk dummy"),
    ] {
        let message: IrcMessage = line.parse().unwrap();
        for full_tags in [false, true] {
            let shown = redacted_wire_line(&message, full_tags);
            assert!(!shown.contains("dummy"), "{line}: {shown}");
        }
        let shown = without_channel_key(&message).unwrap().to_string();
        assert!(!shown.contains("dummy"), "{line}: {shown}");
        if let IrcCommand::ChannelMODE(_, modes) = &message.command {
            let words = mode_words(modes).join(" ");
            assert!(!words.contains("dummy"), "{line}: {words}");
            let changes = Isupport::default().mode_changes(modes);
            let privileges = privilege_changes(changes);
            assert!(
                privileges
                    .iter()
                    .all(|change| !change.target.contains("dummy")),
                "{line}"
            );
        }
    }
    // Without a key, spaces alone hide nothing.
    let message: IrcMessage = format!("MODE #c +ov{pad}kate bob").parse().unwrap();
    assert!(redacted_wire_line(&message, false).contains("kate bob"));
}

/// A separator other than a space joins a service's name to the words after it
/// (or to the command), so the line is read as any whitespace splits it.
#[test]
fn joined_service_logins_stay_hidden() {
    for separator in ["\u{3000}", "\t", "\u{a0}"] {
        for (line, expected) in [
            ("PRIVMSG NickServ_identify dummy", "PRIVMSG [redacted]"),
            ("NOTICE NickServ_identify dummy", "NOTICE [redacted]"),
            ("SQUERY NickServ_identify dummy", "SQUERY [redacted]"),
            ("PRIVMSG _NickServ :identify dummy", "PRIVMSG [redacted]"),
            ("PRIVMSG NickServ_identify_dummy", "PRIVMSG [redacted]"),
            ("PRIVMSG_NickServ identify dummy", "PRIVMSG [redacted]"),
            // The service is still recognised, with the password joined to it.
            (
                "PRIVMSG NickServ@services.example_REGISTER_dummy a@example.org",
                "PRIVMSG [redacted]",
            ),
            (
                "PRIVMSG NickServ,bob_REGISTER_dummy a@example.org",
                "PRIVMSG [redacted]",
            ),
            (
                "NOTICE NickServ@services.example_identify_dummy :",
                "NOTICE [redacted]",
            ),
            // A `:` apart from the service's name, and a broken list.
            ("PRIVMSG :_NickServ identify dummy", "PRIVMSG [redacted]"),
            ("PRIVMSG : NickServ identify dummy", "PRIVMSG [redacted]"),
            ("PRIVMSG bob,_NickServ identify dummy", "PRIVMSG [redacted]"),
            ("NS_identify dummy", "NS [redacted]"),
            ("IDENTIFY_dummy", "IDENTIFY [redacted]"),
            ("PASS_dummy", "PASS [redacted]"),
            ("AUTH_user dummy", "AUTH [redacted]"),
            ("AUTHENTICATE_dummy", "AUTHENTICATE [redacted]"),
            ("OPER_name dummy", "OPER [redacted]"),
        ] {
            let line = line.replace('_', separator);
            let message: IrcMessage = line.parse().unwrap();
            for full_tags in [false, true] {
                assert_eq!(
                    redacted_wire_line(&message, full_tags),
                    expected,
                    "{line:?}"
                );
            }
        }
    }
    // The `:` left out, so the password is a parameter of its own.
    let message: IrcMessage = "PRIVMSG NickServ identify dummy".parse().unwrap();
    assert_eq!(redacted_wire_line(&message, false), "PRIVMSG [redacted]");
    // Correctly written messages read as before.
    for (line, expected) in [
        (
            "PRIVMSG NickServ :identify dummy",
            "PRIVMSG NickServ :[redacted]",
        ),
        (
            "NOTICE kate,ChanServ :identify dummy",
            "NOTICE kate,ChanServ :[redacted]",
        ),
        (
            "PRIVMSG NickServ@services.example :identify dummy",
            "PRIVMSG NickServ@services.example :[redacted]",
        ),
        (
            "PRIVMSG #chan :NickServ\u{3000}identify",
            "PRIVMSG #chan NickServ\u{3000}identify",
        ),
        ("AUTHENTICATE PLAIN", "AUTHENTICATE PLAIN"),
    ] {
        let message: IrcMessage = line.parse().unwrap();
        assert_eq!(redacted_wire_line(&message, false), expected, "{line:?}");
    }
}
