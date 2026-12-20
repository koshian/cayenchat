// SPDX-License-Identifier: GPL-3.0-only
use super::{LogPosition, LogSelection};
use cayenchat_model::ConversationId;

#[test]
fn log_selection_spans_partial_messages() {
    use cayenchat_app::LineKind::Message;
    let selection = LogSelection {
        source: cayenchat_app::Selection::Channel(ConversationId(1)),
        anchor: LogPosition {
            row: (Message, 2),
            byte: 3,
        },
        cursor: LogPosition {
            row: (Message, 0),
            byte: 2,
        },
    };
    assert_eq!(selection.range((Message, 0), 5), Some(2..5));
    assert_eq!(selection.range((Message, 1), 5), Some(0..5));
    assert_eq!(selection.range((Message, 2), 5), Some(0..3));
    assert_eq!(selection.range((Message, 3), 5), None);
}

#[test]
fn link_colors_apply_to_log_urls_only_and_default_to_the_old_look() {
    use crate::theme::Theme;
    use cayenchat_storage::{Appearance, DarkColors, ThemeMode};
    use gpui::{WindowAppearance, rgb};

    let light =
        |appearance: &Appearance| Theme::new(ThemeMode::Light, WindowAppearance::Light, appearance);
    let default = light(&Appearance::default());
    assert_eq!(default.panes.log_link, rgb(0x0645ad));
    assert_eq!(default.panes.log_link, default.link);
    assert_eq!(
        cayenchat_panes::log::link_background(&default.log_colors(), true, false),
        None
    );
    let tint = cayenchat_panes::log::link_background(&default.log_colors(), true, true).unwrap();
    assert_eq!(
        (tint.a, tint.r, tint.g, tint.b),
        (
            0.14,
            0x06 as f32 / 255.,
            0x45 as f32 / 255.,
            0xad as f32 / 255.
        )
    );
    assert_eq!(
        cayenchat_panes::log::link_background(&default.log_colors(), false, false),
        None
    );

    let dark = Theme::new(
        ThemeMode::Dark,
        WindowAppearance::Dark,
        &Appearance::default(),
    );
    assert_eq!(dark.panes.log_link, rgb(0x78aaff));

    let custom = Appearance {
        link_color: "#AA0000".into(),
        link_background: "#FFFF00".into(),
        dark: DarkColors {
            link_color: "#00FF00".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let theme = light(&custom);
    assert_eq!(theme.panes.log_link, rgb(0xaa0000));
    // The rest of the UI keeps its link color.
    assert_eq!(theme.link, default.link);
    assert_eq!(
        cayenchat_panes::log::link_background(&theme.log_colors(), true, false),
        Some(rgb(0xffff00))
    );
    assert_eq!(
        cayenchat_panes::log::link_background(&theme.log_colors(), true, true),
        Some(rgb(0xffff00))
    );
    assert_eq!(
        cayenchat_panes::log::link_background(&theme.log_colors(), false, false),
        None
    );
    // The dark theme reads its own values and stays automatic.
    let theme = Theme::new(ThemeMode::Dark, WindowAppearance::Dark, &custom);
    assert_eq!(theme.panes.log_link, rgb(0x00ff00));
    assert_eq!(theme.panes.log_link_background, None);
}

#[gpui::test]
fn copy_selection_takes_diagnostic_lines_with_the_server_log_in_time_order(
    cx: &mut gpui::TestAppContext,
) {
    use cayenchat_app::{Command, LineKind, Selection};
    use cayenchat_model::NetworkId;

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        super::ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update_in(cx, |chat, window, cx| {
        let network = NetworkId(1);
        chat.debug_enabled = true;
        chat.state
            .as_mut(cx)
            .dispatch(Command::SelectServer(network));
        chat.state
            .as_mut(cx)
            .append_diagnostic_message(network, "[0.1s] stage".into());
        chat.state
            .as_mut(cx)
            .append_server_message(network, "notice".into());
        chat.state
            .as_mut(cx)
            .append_diagnostic_message(network, "← :s NOTICE * :hi".into());
        let rows: Vec<_> = chat
            .state
            .read(cx)
            .server_messages(network)
            .iter()
            .map(|message| (LineKind::Message, message.sequence))
            .collect();

        let source = Selection::Server(network);
        chat.channel_log.update(cx, |log, cx| {
            log.start_selection(source, rows[0], 0, window, cx);
            let selection = log.selection.as_mut().unwrap();
            selection.cursor = LogPosition {
                row: rows[2],
                byte: 100,
            };
        });

        chat.copy_selected_log(cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        let copied = copied.expect("something was copied");
        // Lines carry a time prefix, so check order by content.
        let lines: Vec<&str> = copied.lines().collect();
        assert_eq!(lines.len(), 3, "{copied:?}");
        assert!(lines[0].ends_with("[0.1s] stage"), "{copied:?}");
        assert!(lines[1].ends_with("notice"), "{copied:?}");
        assert!(lines[2].ends_with("← :s NOTICE * :hi"), "{copied:?}");
    });
}

#[gpui::test]
fn stage_notes_of_a_lost_registered_connection_stay_with_diagnostics_off(
    cx: &mut gpui::TestAppContext,
) {
    use super::Worker;
    use cayenchat_irc_core::Event;
    use cayenchat_model::NetworkId;
    use std::time::{Duration, SystemTime};

    crate::support::install_test_globals(cx);
    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = cx.add_window_view(|window, cx| {
        super::ChatWindow::with_settings(settings.clone(), None, window, cx)
    });
    chat.update(cx, |chat, cx| {
        let network = NetworkId(1);
        assert!(!chat.debug_enabled);
        chat.state
            .as_mut(cx)
            .set_status(network, cayenchat_app::ConnectionStatus::Online);
        chat.handle_events(
            network,
            vec![
                Event::Diagnostic(cayenchat_irc_core::DiagnosticEvent::Diagnostic {
                    at: SystemTime::now(),
                    elapsed: Duration::from_secs(1),
                    message: "IRC stream failed: broken pipe".into(),
                }),
                Event::Connection(cayenchat_irc_core::ConnectionEvent::Disconnected(
                    "gone".into(),
                )),
            ],
            Worker::Running,
            cx,
        );
        let log = chat.state.read(cx).server_messages(network);
        assert!(
            log.iter()
                .any(|line| line.text.contains("IRC stream failed: broken pipe")),
            "{log:?}"
        );
        assert!(
            log.iter()
                .any(|line| line.sender == cayenchat_app::DIAGNOSTIC_SENDER
                    && line.text.contains("Disconnected")),
            "{log:?}"
        );
    });
}

#[gpui::test]
fn a_stall_report_stays_due_when_its_timer_task_starts_late(cx: &mut gpui::TestAppContext) {
    use cayenchat_model::NetworkId;
    use std::time::{Duration, Instant};

    let settings = crate::settings_with_channels("#a");
    let (chat, cx) = crate::support::window(&settings, cx);
    let network = NetworkId(1);
    let reported = |state: &cayenchat_app::AppState| {
        state
            .server_messages(network)
            .iter()
            .any(|line| line.text.contains("still waiting for the transport worker"))
    };
    // The first report, 5 s after the start, is 1 s away.
    chat.update(cx, |chat, cx| {
        let session = chat.sessions.get_mut(&network).unwrap();
        session.lifecycle.connect_anew();
        session.connection_started = Some(Instant::now() - Duration::from_secs(4));
        let watch = session.lifecycle.watch();
        chat.run_lifecycle(network, [watch], cx);
    });
    // Half of it passes before the timer's task first runs.
    std::thread::sleep(Duration::from_millis(500));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    chat.update(cx, |chat, cx| assert!(reported(chat.state.read(cx))));
}
