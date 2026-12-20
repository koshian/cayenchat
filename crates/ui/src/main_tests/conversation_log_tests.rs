// SPDX-License-Identifier: GPL-3.0-only
use super::{ChatWindow, Worker};
use cayenchat_irc_core::{CaseMapping, ChannelActivityKind, Event, PrivilegeChange};
use cayenchat_model::NetworkId;
use gpui::TestAppContext;

fn message(channel: &str, sender: &str, text: &str, replayed: bool) -> Event {
    Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
        channel: channel.into(),
        sender: sender.into(),
        text: text.into(),
        notice: false,
        server_time: None,
        msgid: None,
        account: None,
        replayed,
    })
}

/// A log root must be user-only; a temporary directory may not be (umask,
/// default ACL).
fn private_tempdir() -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    directory
}

fn logged(directory: &std::path::Path, relative: &str) -> Vec<String> {
    let text = std::fs::read_to_string(directory.join(relative)).unwrap_or_default();
    text.lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split('\t').skip(1).collect::<Vec<_>>().join("|"))
        .collect()
}

/// The day's file of `conversation` below the first server's directory.
fn day_file(conversation: &str) -> String {
    let day = jiff::Zoned::now().strftime("%Y-%m-%d");
    format!("irc.ircnet.com/{conversation}/{day}.log")
}

#[gpui::test]
fn enabled_logs_save_live_lines_only(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let directory = private_tempdir();
    let mut settings = crate::settings_with_channels("#Rust");
    settings.conversation_log.channels = true;
    settings.conversation_log.private = true;
    settings.conversation_log.directory = Some(directory.path().to_owned());
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#Rust".into(),
                }),
                message("#rust", "alice", "\u{2}hello\u{2}\tworld", false),
                message("#RUST", "bob", "\u{1}ACTION waves\u{1}", false),
                message("#rust", "carol", "replayed", true),
                message("#rust", "carol", "\u{1}VERSION\u{1}", false),
                Event::Roster(cayenchat_irc_core::RosterEvent::ChannelActivity {
                    channel: "#rust".into(),
                    actor: "dave".into(),
                    kind: ChannelActivityKind::Kicked {
                        target: "erin".into(),
                        reason: Some("spam".into()),
                        own: false,
                    },
                    server_time: None,
                    replayed: false,
                    members: Vec::new(),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::ChannelActivity {
                    channel: "#rust".into(),
                    actor: "dave".into(),
                    kind: ChannelActivityKind::ModeChanged {
                        modes: "+o frank +b *!*@example.invalid -v gina +l 5".into(),
                        privileges: vec![
                            PrivilegeChange {
                                granted: true,
                                mode: 'o',
                                target: "frank".into(),
                            },
                            PrivilegeChange {
                                granted: false,
                                mode: 'v',
                                target: "gina".into(),
                            },
                        ],
                    },
                    server_time: None,
                    replayed: false,
                    members: Vec::new(),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::ChannelActivity {
                    channel: "#rust".into(),
                    actor: "dave".into(),
                    kind: ChannelActivityKind::ModeChanged {
                        modes: "+o hank".into(),
                        privileges: vec![PrivilegeChange {
                            granted: true,
                            mode: 'o',
                            target: "hank".into(),
                        }],
                    },
                    server_time: None,
                    replayed: true,
                    members: Vec::new(),
                }),
                Event::Roster(cayenchat_irc_core::RosterEvent::ChannelActivity {
                    channel: "#rust".into(),
                    actor: "dave".into(),
                    kind: ChannelActivityKind::ModeChanged {
                        modes: "+k [redacted]".into(),
                        privileges: Vec::new(),
                    },
                    server_time: None,
                    replayed: false,
                    members: Vec::new(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::PrivateMessage {
                    sender: "Alice".into(),
                    text: "psst".into(),
                    notice: false,
                    server_time: None,
                    msgid: None,
                    account: None,
                    replayed: false,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
                    local_id: None,
                    conversation: None,
                    channel: "#rust".into(),
                    text: "from me".into(),
                    notice: false,
                    action: None,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
                    local_id: Some(7),
                    conversation: None,
                    channel: "#rust".into(),
                    text: "refused".into(),
                    notice: false,
                    action: None,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingFailed {
                    local_id: 7,
                    reason: "no".into(),
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
                    local_id: Some(8),
                    conversation: None,
                    channel: "#rust".into(),
                    text: "confirmed".into(),
                    notice: false,
                    action: None,
                }),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingConfirmed {
                    local_id: 8,
                    text: None,
                    action: None,
                    msgid: None,
                    server_time: None,
                }),
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Disconnected(
                    "Ping timeout: 240 seconds".into(),
                )),
            ],
            Worker::Running,
            cx,
        );
        chat.conversation_logs
            .finish(std::time::Duration::from_secs(5));
    });
    assert_eq!(
        logged(directory.path(), &day_file("channels/#rust")),
        [
            "msg|alice|hello world",
            "action|bob|waves",
            "kick|dave|erin spam",
            "mode|dave|+o frank",
            "mode|dave|-v gina",
            "msg|me|from me",
            "msg|me|confirmed",
            "quit|me|Ping timeout: 240 seconds",
        ]
    );
    assert_eq!(
        logged(directory.path(), &day_file("private/alice")),
        ["msg|Alice|psst"]
    );
}

#[gpui::test]
fn channel_log_paths_follow_resolved_channels_across_casemapping_changes(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let directory = private_tempdir();
    let mut settings = crate::settings_with_channels("#room[,#room{");
    settings.conversation_log.channels = true;
    settings.conversation_log.directory = Some(directory.path().to_owned());
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });

    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Connection(cayenchat_irc_core::ConnectionEvent::NameRule(
                    CaseMapping::Ascii.rule(),
                )),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#room[".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#room{".into(),
                }),
                Event::Connection(cayenchat_irc_core::ConnectionEvent::NameRule(
                    CaseMapping::Rfc1459.rule(),
                )),
                message("#room[", "alice", "square", false),
                Event::Channel(cayenchat_irc_core::ChannelEvent::OwnParted {
                    channel: "#room{".into(),
                    actor: "me".into(),
                    reason: None,
                    server_time: None,
                }),
            ],
            Worker::Running,
            cx,
        );
        chat.conversation_logs
            .finish(std::time::Duration::from_secs(5));
    });

    assert_eq!(
        logged(directory.path(), &day_file("channels/#room[")),
        ["msg|alice|square"]
    );
    assert_eq!(
        logged(directory.path(), &day_file("channels/#room{")),
        ["part|me|"]
    );
}

#[gpui::test]
fn an_alias_message_uses_the_joined_channels_log_path(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let directory = private_tempdir();
    let mut settings = crate::settings_with_channels("#room{");
    settings.conversation_log.channels = true;
    settings.conversation_log.directory = Some(directory.path().to_owned());
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });

    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Connection(cayenchat_irc_core::ConnectionEvent::NameRule(
                    CaseMapping::Rfc1459.rule(),
                )),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#room{".into(),
                }),
                message("#room[", "alice", "alias", false),
            ],
            Worker::Running,
            cx,
        );
        chat.conversation_logs
            .finish(std::time::Duration::from_secs(5));
    });

    assert_eq!(
        logged(directory.path(), &day_file("channels/#room{")),
        ["msg|alice|alias"]
    );
}

#[gpui::test]
fn logs_are_off_by_default(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    assert!(!settings.conversation_log.enabled());
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.read_with(cx, |chat, _| {
        assert!(chat.conversation_logs.status().is_none());
    });
}

fn install_globals(cx: &mut TestAppContext) {
    crate::support::install_test_globals(cx);
}

fn accepted(local_id: u64, channel: &str, text: &str, action: Option<&str>) -> Event {
    Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
        local_id: Some(local_id),
        conversation: None,
        channel: channel.into(),
        text: text.into(),
        notice: false,
        action: action.map(str::to_owned),
    })
}

fn confirmed(local_id: u64, text: Option<&str>, action: Option<&str>) -> Event {
    Event::Message(cayenchat_irc_core::MessageEvent::OutgoingConfirmed {
        local_id,
        text: text.map(str::to_owned),
        action: action.map(str::to_owned),
        msgid: None,
        server_time: None,
    })
}

#[gpui::test]
fn own_actions_and_rewritten_echoes_are_saved_as_the_server_has_them(cx: &mut TestAppContext) {
    install_globals(cx);
    let directory = private_tempdir();
    let mut settings = crate::settings_with_channels("#rust");
    settings.conversation_log.channels = true;
    settings.conversation_log.directory = Some(directory.path().to_owned());
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#rust".into(),
                }),
                // `/me waves` shows `* waves`; the ACTION is logged as one.
                accepted(1, "#rust", "* waves", Some("waves")),
                confirmed(1, None, Some("waves")),
                accepted(2, "#rust", "before-rewrite", None),
                confirmed(2, Some("after-rewrite"), None),
                // The server rewrote an ACTION.
                accepted(3, "#rust", "* waves", Some("waves")),
                confirmed(3, None, Some("dances")),
                // Without an echo.
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingAccepted {
                    local_id: None,
                    conversation: None,
                    channel: "#rust".into(),
                    text: "* dances".into(),
                    notice: false,
                    action: Some("dances".into()),
                }),
            ],
            Worker::Running,
            cx,
        );
        chat.conversation_logs
            .finish(std::time::Duration::from_secs(5));
    });
    assert_eq!(
        logged(directory.path(), &day_file("channels/#rust")),
        [
            "action|me|waves",
            "msg|me|after-rewrite",
            "action|me|dances",
            "action|me|dances",
        ]
    );
}

#[gpui::test]
fn turning_a_log_off_drops_the_messages_still_waiting_for_their_echo(cx: &mut TestAppContext) {
    install_globals(cx);
    let directory = private_tempdir();
    let mut settings = crate::settings_with_channels("#rust");
    settings.conversation_log.channels = true;
    settings.conversation_log.private = true;
    settings.conversation_log.directory = Some(directory.path().to_owned());
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#rust".into(),
                }),
                accepted(1, "alice", "pending-private", None),
                accepted(2, "#rust", "pending-channel", None),
            ],
            Worker::Running,
            cx,
        );
        // Only the private log goes off; the channel log stays on.
        settings.conversation_log.private = false;
        chat.apply_conversation_log(&settings.conversation_log);
        chat.handle_events(
            NetworkId(1),
            vec![confirmed(1, None, None), confirmed(2, None, None)],
            Worker::Running,
            cx,
        );
        chat.conversation_logs
            .finish(std::time::Duration::from_secs(5));
    });
    assert_eq!(
        logged(directory.path(), &day_file("channels/#rust")),
        ["msg|me|pending-channel"]
    );
    assert!(!directory.path().join(day_file("private/alice")).exists());
}

#[gpui::test]
fn a_failure_reaches_the_server_tab_without_another_event(cx: &mut TestAppContext) {
    install_globals(cx);
    let directory = private_tempdir();
    // A file where the logger's directory must be.
    let blocked = directory.path().join("logs");
    std::fs::write(&blocked, b"").unwrap();
    let mut settings = crate::settings_with_channels("#rust");
    settings.conversation_log.channels = true;
    settings.conversation_log.directory = Some(blocked);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    cx.executor().allow_parking();
    // The writer thread fails on its own; no IRC event follows.
    for _ in 0..500 {
        cx.run_until_parked();
        let announced = chat.read_with(cx, |chat, cx| {
            chat.state
                .read(cx)
                .server_messages(NetworkId(1))
                .iter()
                .any(|message| message.text.contains("logs"))
        });
        if announced {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the failure was not announced");
}

fn timed_message(text: &str, server_time: std::time::SystemTime) -> Event {
    Event::Message(cayenchat_irc_core::MessageEvent::ChannelMessage {
        channel: "#rust".into(),
        sender: "alice".into(),
        text: text.into(),
        notice: false,
        server_time: Some(server_time),
        msgid: None,
        account: None,
        replayed: false,
    })
}

/// Every day's file of `#rust` as (file name, lines with their time).
fn day_files(directory: &std::path::Path) -> Vec<(String, Vec<String>)> {
    let folder = directory.join("irc.ircnet.com/channels/#rust");
    let mut files: Vec<_> = std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let lines = std::fs::read_to_string(&path)
                .unwrap()
                .lines()
                .filter(|line| !line.starts_with('#'))
                .map(str::to_owned)
                .collect();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                lines,
            )
        })
        .collect();
    files.sort();
    files
}

#[gpui::test]
fn server_times_far_from_now_do_not_pick_the_day_file(cx: &mut TestAppContext) {
    use std::time::{Duration, SystemTime};
    install_globals(cx);
    let directory = private_tempdir();
    let mut settings = crate::settings_with_channels("#rust");
    settings.conversation_log.channels = true;
    settings.conversation_log.directory = Some(directory.path().to_owned());
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    let now = SystemTime::now();
    let day = Duration::from_secs(24 * 3600);
    let near = now - Duration::from_secs(3600);
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#rust".into(),
                }),
                timed_message("ahead", now + 2 * day),
                timed_message("behind", now - 2 * day),
                timed_message("near", near),
                // Own messages: the echo's time replaces the received one.
                accepted(1, "#rust", "own-ahead", None),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingConfirmed {
                    local_id: 1,
                    text: None,
                    action: None,
                    msgid: None,
                    server_time: Some(now + 2 * day),
                }),
                accepted(2, "#rust", "own-behind", None),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingConfirmed {
                    local_id: 2,
                    text: None,
                    action: None,
                    msgid: None,
                    server_time: Some(now - 2 * day),
                }),
                accepted(3, "#rust", "own-near", None),
                Event::Message(cayenchat_irc_core::MessageEvent::OutgoingConfirmed {
                    local_id: 3,
                    text: None,
                    action: None,
                    msgid: None,
                    server_time: Some(near),
                }),
            ],
            Worker::Running,
            cx,
        );
        chat.conversation_logs
            .finish(std::time::Duration::from_secs(5));
    });
    let files = day_files(directory.path());
    let local = |time: SystemTime, format: &str| {
        jiff::Timestamp::try_from(time)
            .unwrap()
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime(format)
            .to_string()
    };
    let near_time = local(near, "%Y-%m-%dT%H:%M:%S%.3f");
    let near_day = local(near, "%Y-%m-%d.log");
    let today = local(now, "%Y-%m-%d.log");
    // No file for the days two days away; only today's and the near time's.
    let mut expected_names = vec![near_day.clone(), today.clone()];
    expected_names.sort();
    expected_names.dedup();
    let names: Vec<_> = files.iter().map(|(name, _)| name.clone()).collect();
    assert_eq!(names, expected_names);
    let bodies = |wanted: &str| -> Vec<(String, String)> {
        files
            .iter()
            .flat_map(|(name, lines)| lines.iter().map(move |line| (name.clone(), line.clone())))
            .filter(|(_, line)| line.ends_with(wanted))
            .collect()
    };
    for text in ["ahead", "behind", "own-ahead", "own-behind"] {
        let found = bodies(&format!("\t{text}"));
        assert_eq!(found.len(), 1, "{text}");
        assert_eq!(found[0].0, today, "{text}");
    }
    for text in ["near", "own-near"] {
        let found = bodies(&format!("\t{text}"));
        assert_eq!(found.len(), 1, "{text}");
        assert_eq!(found[0].0, near_day, "{text}");
        assert!(
            found[0].1.starts_with(&near_time[..19]),
            "{text}: {}",
            found[0].1
        );
    }
}

fn activity(channel: &str, actor: &str, kind: ChannelActivityKind, replayed: bool) -> Event {
    activity_with(channel, actor, kind, replayed, Vec::new())
}

fn activity_with(
    channel: &str,
    actor: &str,
    kind: ChannelActivityKind,
    replayed: bool,
    members: Vec<cayenchat_model::MemberChange>,
) -> Event {
    Event::Roster(cayenchat_irc_core::RosterEvent::ChannelActivity {
        channel: channel.into(),
        actor: actor.into(),
        kind,
        server_time: None,
        replayed,
        members,
    })
}

/// One live join as the IRC side reports it: the activity with the change
/// it made to the member list.
fn live_join(nickname: &str) -> Event {
    activity_with(
        "#rust",
        nickname,
        ChannelActivityKind::Joined { mask: None },
        false,
        vec![cayenchat_model::MemberChange::Joined {
            nickname: nickname.into(),
        }],
    )
}

fn window_with(
    settings: cayenchat_storage::Settings,
    cx: &mut TestAppContext,
) -> (gpui::Entity<ChatWindow>, &mut gpui::VisualTestContext) {
    install_globals(cx);
    let (chat, cx) = cx.add_window_view(|window, cx| {
        ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        chat.handle_events(
            NetworkId(1),
            vec![
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Registered {
                    nickname: "me".into(),
                }),
                Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                    channel: "#rust".into(),
                }),
            ],
            Worker::Running,
            cx,
        );
    });
    (chat, cx)
}

#[gpui::test]
fn activity_facts_do_not_depend_on_log_settings_or_language(cx: &mut TestAppContext) {
    use cayenchat_storage::Language;
    let privilege = PrivilegeChange {
        granted: true,
        mode: 'o',
        target: "frank".into(),
    };
    let events = || {
        vec![
            activity(
                "#rust",
                "bob",
                ChannelActivityKind::Joined { mask: None },
                false,
            ),
            activity(
                "#rust",
                "bob",
                ChannelActivityKind::Left {
                    reason: Some("bye".into()),
                },
                false,
            ),
            activity(
                "#rust",
                "dave",
                ChannelActivityKind::ModeChanged {
                    modes: "+o frank".into(),
                    privileges: vec![privilege.clone()],
                },
                true,
            ),
            activity(
                "#rust",
                "op",
                ChannelActivityKind::Kicked {
                    target: "me".into(),
                    reason: None,
                    own: true,
                },
                false,
            ),
            activity_with(
                "#rust",
                "bob",
                ChannelActivityKind::NickChanged { to: "rob".into() },
                false,
                vec![cayenchat_model::MemberChange::Renamed {
                    from: "bob".into(),
                    to: "rob".into(),
                }],
            ),
            // Our own joining, being removed and renaming: states with no
            // words of their own.
            Event::Channel(cayenchat_irc_core::ChannelEvent::Joined {
                channel: "#rust".into(),
            }),
            Event::Channel(cayenchat_irc_core::ChannelEvent::Parted {
                channel: "#rust".into(),
            }),
            Event::Connection(cayenchat_irc_core::ConnectionEvent::NickChanged {
                nickname: "me2".into(),
            }),
            Event::Roster(cayenchat_irc_core::RosterEvent::UserQuit {
                nickname: "bob".into(),
                reason: Some("bye".into()),
            }),
            Event::Roster(cayenchat_irc_core::RosterEvent::UserNickChanged {
                from: "bob".into(),
                to: "rob".into(),
            }),
            Event::Channel(cayenchat_irc_core::ChannelEvent::OwnParted {
                channel: "#rust".into(),
                actor: "me".into(),
                reason: Some("later".into()),
                server_time: None,
            }),
        ]
    };
    let mut seen = Vec::new();
    let mut directories = Vec::new();
    for (logging, language) in [
        (false, Language::English),
        (false, Language::Japanese),
        (true, Language::English),
        (true, Language::Japanese),
    ] {
        // One directory per window: windows sharing a log directory contend
        // for its lock and notify from the log thread, which a test
        // scheduler rejects.
        directories.push(private_tempdir());
        let mut settings = crate::settings_with_channels("#rust");
        settings.language = language;
        settings.conversation_log.channels = logging;
        settings.conversation_log.directory = Some(directories.last().unwrap().path().to_owned());
        let (chat, cx) = window_with(settings, cx);
        let facts = chat.update(cx, |chat, cx| {
            events()
                .into_iter()
                .map(|event| format!("{:?}", chat.translate_event(NetworkId(1), event, cx)))
                .collect::<Vec<_>>()
        });
        seen.push(facts);
    }
    assert!(seen[0].iter().all(|fact| fact != "None"));
    assert!(
        seen.iter().all(|facts| *facts == seen[0]),
        "the facts handed on differ with the log settings or the language: {seen:#?}"
    );
}

#[gpui::test]
fn a_live_join_is_written_once_whatever_the_number_of_views(cx: &mut TestAppContext) {
    use cayenchat_app::{Command, ViewId};
    let run = |logging: bool, cx: &mut TestAppContext| {
        let directory = private_tempdir();
        let mut settings = crate::settings_with_channels("#rust");
        settings.conversation_log.channels = logging;
        settings.conversation_log.directory = Some(directory.path().to_owned());
        let (chat, cx) = window_with(settings, cx);
        let network = NetworkId(1);
        // Two views of the one state, both showing the channel.
        let views = chat.update(cx, |chat, cx| {
            let rust = chat.state.read(cx).channel_id(network, "#rust").unwrap();
            let second = chat.state.as_mut(cx).open_view();
            for view in [ViewId::PRIMARY, second] {
                chat.state
                    .as_mut(cx)
                    .dispatch_in(view, Command::SelectChannel(rust));
            }
            [ViewId::PRIMARY, second]
        });
        chat.update(cx, |chat, cx| {
            // The current list and a replayed join add no record; one live
            // join does.
            chat.handle_events(
                network,
                vec![
                    Event::Roster(cayenchat_irc_core::RosterEvent::Names {
                        channel: "#rust".into(),
                        users: vec![
                            cayenchat_model::Member::plain("alice"),
                            cayenchat_model::Member::plain("old"),
                        ],
                    }),
                    activity(
                        "#rust",
                        "old",
                        ChannelActivityKind::Joined { mask: None },
                        true,
                    ),
                ],
                Worker::Running,
                cx,
            );
        });
        chat.update(cx, |chat, cx| {
            chat.handle_events(network, vec![live_join("bob")], Worker::Running, cx);
            chat.conversation_logs
                .finish(std::time::Duration::from_secs(5));
        });
        chat.read_with(cx, |chat, cx| {
            for view in views {
                let row = chat.state.read(cx).selected_channel_in(view).unwrap();
                assert!(
                    row.members.iter().any(|member| member.nickname == "bob"),
                    "{view:?} lists bob"
                );
                assert!(
                    row.messages
                        .iter()
                        .any(|line| line.text == "bob has joined"),
                    "{view:?} shows the join"
                );
            }
        });
        logged(directory.path(), &day_file("channels/#rust"))
    };
    assert_eq!(run(true, cx), ["join|bob|"]);
    assert!(run(false, cx).is_empty());
}
