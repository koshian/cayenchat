// SPDX-License-Identifier: GPL-3.0-only
//! The channel log and the combined log, each a view of its own (#1507).
//!
//! Each owns what only its log needs: the scroll positions, the rows, the
//! text selection, the hover and the jump emphasis. A change of that state
//! redraws that log alone. Both logs borrow messages directly from the
//! shared [`AppState`]. The host supplies settings and search highlights
//! once per draw. Channel row renderers share the preview and
//! avatar caches with the host and emit events for loads and user actions.
//! The host resolves each log's appearance and wallpaper once per draw
//! ([`LogStyle`]); its rows do not read them from the window.
//!
//! The window is notified for much that no log shows (menus, member selection,
//! GPUI's own notifications for hovering over the window's elements), so a
//! notification alone redraws no log:
//!
//! - Both logs observe state directly. They compare [`ChannelData`] and
//!   [`CombinedSource`] respectively. Window notifications only compare
//!   [`ChannelOptions`], without rebuilding the channel data.
//! - Everything else a row shows asks for the redraw where it changes, with
//!   [`ChatWindow::redraw_logs`] or [`ChatWindow::redraw_channel_log`]. A new
//!   input of a row needs one of the two.
//!
//! A log is leased while it builds its rows, so nothing reached from there
//! may read or update it through [`ChatWindow`]; listeners that do run later.

use super::*;
use cayenchat_app::{ChatState, ViewId};
use cayenchat_model::Message;
use cayenchat_panes::log_pane::{LogPane, LogRows, LogSource, sync_messages};

/// Keys of the list whose virtual rows are being laid out. A delayed
/// callback must never interpret an old index in a different conversation.
#[derive(Clone, Copy, PartialEq)]
struct ChannelRows {
    selection: Selection,
    revision: u64,
    status: bool,
}

struct VisibleMessage<'a> {
    id: ConversationId,
    network: NetworkId,
    index: usize,
    message: &'a Message,
    above: Option<&'a Message>,
}

enum LogRow<'a> {
    Status,
    Server(NetworkId, usize, &'a Message),
    Message(VisibleMessage<'a>),
}

impl ChannelRows {
    fn of(state: &AppState) -> Self {
        let selection = state.selection();
        let (revision, status) = match state.selected_channel() {
            Some(c) => (c.revision, Self::show_status(state.chat(), c.network)),
            None => (Self::server_revision(server_lines(state)), true),
        };
        Self {
            selection,
            revision,
            status,
        }
    }

    // Server logs only grow at the tail, dropping old entries at the limit.
    fn server_revision(lines: &[Message]) -> u64 {
        lines.last().map_or(0, |m| m.sequence)
    }

    fn show_status(chat: &ChatState, network: NetworkId) -> bool {
        chat.status(network) != Some(&ConnectionStatus::Online)
    }

    fn resolve<'a>(
        self,
        chat: &'a ChatState,
        current: Selection,
        server: &'a [Message],
        row: usize,
    ) -> Option<LogRow<'a>> {
        if self.selection != current {
            return None;
        }
        let index = row.checked_sub(usize::from(self.status));
        let Selection::Channel(id) = current else {
            if self.revision != Self::server_revision(server) {
                return None;
            }
            return match (current, index) {
                (_, None) => Some(LogRow::Status),
                (Selection::Server(network), Some(i)) => {
                    Some(LogRow::Server(network, i, server.get(i)?))
                }
                _ => None,
            };
        };
        let channel = chat.conversation(id)?;
        if channel.revision != self.revision
            || self.status != Self::show_status(chat, channel.network)
        {
            return None;
        }
        let Some(index) = index else {
            return Some(LogRow::Status);
        };
        let message = channel.messages.get(index)?;
        let above = channel.messages[..index].last();
        Some(LogRow::Message(VisibleMessage {
            id,
            network: channel.network,
            index,
            message,
            above,
        }))
    }
}

// Server diagnostics belong only to the local host.
fn server_lines(state: &AppState) -> &[Message] {
    match state.selection() {
        Selection::Server(id) => state.server_messages(id),
        _ => &[],
    }
}

/// Inputs borrowed or prepared for a single visible line. The log keeps
/// neither the message nor the host that supplied it.
struct MessageRow<'a> {
    channel: ConversationId,
    message: &'a Message,
    lead: reiwa_group::Lead,
    avatars_on: bool,
    avatar: Option<RowAvatar>,
    search: log_search::LineSearch,
    translatable: bool,
    auto_phrase: bool,
    menu_open: bool,
    i18n: &'a Localizer,
}

/// A visible slot without a URL shows the nickname's default icon.
struct RowAvatar {
    url: Option<Arc<str>>,
    request: Option<avatar_diagnostics::ImageRequest>,
}

/// Scrolling within this many messages of the top asks for an older page.
const OLDER_HISTORY_TRIGGER_ROWS: usize = 5;

/// The window state the channel log draws that tells by its value whether it
/// changed (see the module documentation).
#[derive(PartialEq)]
struct ChannelData {
    rows: ChannelRows,
    own_nickname: Option<String>,
    status: Option<ConnectionStatus>,
    name_rule: Option<names::NameRule>,
}

#[derive(Clone, Copy, Default, PartialEq)]
struct ChannelOptions {
    auto_phrase: bool,
    /// The open log menu leaves the rows without hover bubbles.
    menu_open: bool,
    wallpaper: Option<ImageId>,
}

impl ChannelData {
    fn of(state: &AppState) -> Self {
        let network = state.selected_network().map(|n| n.id);
        Self {
            rows: ChannelRows::of(state),
            own_nickname: network
                .and_then(|network| state.own_nickname(network))
                .map(str::to_owned),
            status: network.and_then(|network| state.status(network).cloned()),
            name_rule: network.map(|network| state.name_rule(network)),
        }
    }
}

/// Host inputs shared by the virtual rows of one draw. Content, translation
/// results and avatar diagnostics are read live when a row is requested.
struct ChannelDraw {
    rows: ChannelRows,
    style: LogStyle,
    i18n: Localizer,
    status: SharedString,
    highlights: log_search::Highlights,
    translation_ready: bool,
    options: ChannelOptions,
    avatars: Option<avatars::AvatarDraw>,
}

impl ChatWindow {
    /// Bind window settings here. The log can also be built directly from
    /// app state and a per-draw source of presentation inputs.
    pub(crate) fn new_channel_log(
        chat: &Entity<Self>,
        state: Entity<AppState>,
        focus: FocusHandle,
        previews: Rc<previews::PreviewRows>,
        avatars: Rc<avatars::AvatarRows>,
        cx: &mut Context<ChannelLog>,
    ) -> ChannelLog {
        cx.observe(chat, |log, chat, cx| {
            if log.options != chat.read(cx).channel_options() {
                cx.notify();
            }
        })
        .detach();
        let chat = chat.downgrade();
        ChannelLog::new(
            state,
            focus,
            previews,
            avatars,
            move |data, theme, cx| Some(chat.upgrade()?.read(cx).channel_draw(data, theme, cx)),
            cx,
        )
    }

    fn channel_options(&self) -> ChannelOptions {
        ChannelOptions {
            auto_phrase: self.auto_phrase,
            menu_open: self.log_menu.is_some(),
            wallpaper: self.wallpapers.channel_log.image_id(),
        }
    }

    fn channel_draw(&self, data: &ChannelData, theme: Theme, cx: &App) -> ChannelDraw {
        let state = self.state.read(cx);
        let status = if !data.rows.status {
            SharedString::default()
        } else if state.selected_network().is_some() {
            self.status_text(data.status.as_ref()).into()
        } else {
            format!(
                "{} — {}",
                self.i18n.text(Key::NoServers),
                self.i18n.text(Key::NoServersHint)
            )
            .into()
        };
        ChannelDraw {
            rows: data.rows,
            style: self.channel_log_style(theme, cx),
            i18n: self.i18n.clone(),
            status,
            highlights: self.log_highlights(),
            translation_ready: self.translation.ready(),
            options: self.channel_options(),
            avatars: self.avatar_draw(state),
        }
    }
}

/// What the combined log's rows are built from. A line added, inserted or
/// edited in the selected conversation, which it does not show, leaves this
/// as it was.
#[derive(Clone, Copy, PartialEq)]
struct CombinedSource {
    selected: Option<ConversationId>,
    /// Count and newest revision of the nonempty logs. Removing an older
    /// one leaves the maximum unchanged. A replacement with lines always
    /// advances the shared revision clock, even for a late history page.
    lines: (usize, u64),
    /// How many system lines there are and the newest one's sequence.
    system: (usize, u64),
}

impl CombinedSource {
    fn of(state: &AppState, view: ViewId) -> Self {
        let selected = state.selected_channel_in(view).map(|channel| channel.id);
        let system = state.system_messages();
        Self {
            selected,
            lines: state
                .conversations()
                .iter()
                .filter(|c| Some(c.id) != selected && !c.messages.is_empty())
                .fold((0, 0), |(count, latest), c| {
                    (count + 1, latest.max(c.revision))
                }),
            system: (
                system.len(),
                system.back().map_or(0, |(_, message)| message.sequence),
            ),
        }
    }
}

/// A click belongs to the message that was drawn, even if its list index
/// has since changed. The host owns translation jobs and the preview cache.
#[derive(Clone)]
pub(crate) enum ChannelLogEvent {
    OlderHistory(ConversationId),
    Menu {
        source: Selection,
        position: Point<Pixels>,
        sender: Option<String>,
        url: Option<String>,
        translate: Option<u64>,
    },
    ScrollToLatest(Selection),
    Translate(translation::Key),
    RemoveTranslation(translation::Key),
    PreviewsQueued,
    RetryPreview(previews::RowRef, String),
}

impl EventEmitter<avatars::Queued> for ChannelLog {}
impl EventEmitter<ChannelLogEvent> for ChannelLog {}

type DrawInputs = dyn Fn(&ChannelData, Theme, &App) -> Option<ChannelDraw>;

/// The log of the selected conversation or server.
pub(crate) struct ChannelLog {
    state: Entity<AppState>,
    pub(crate) translations: cayenchat_translate_ui::ReceivedTranslations,
    inputs: Box<DrawInputs>,
    previews: Rc<previews::PreviewRows>,
    avatars: Rc<avatars::AvatarRows>,
    focus: FocusHandle,
    /// A separate scroll position per server or channel.
    pub(crate) lists: HashMap<Selection, LogList>,
    pub(crate) selection: Option<LogSelection>,
    dragging: bool,
    /// Set by a double or triple click and cleared by every new selection:
    /// the drag that follows widens the selection by this unit from the
    /// range that click selected (its two ends).
    unit: Option<(select_unit::SelectUnit, LogPosition, LogPosition)>,
    /// The row whose URL the pointer is over; it shows a hand.
    pub(crate) url_hover: Option<(ConversationId, usize)>,
    /// The line a jump just chose and when, drawn emphasized while
    /// `reveal_strength` has anything left.
    pub(crate) reveal_flash: Option<(ConversationId, u64, Instant)>,
    // The inputs of the last list sync. In Reiwa mode a sender's name
    // mapping also affects whether consecutive messages share a heading.
    synced: Option<(ChannelRows, Option<names::NameRule>)>,
    _state_changed: Subscription,
    phrase_joins: PhraseJoins,
    /// Whether the last draw included the jump button.
    #[cfg(test)]
    pub(crate) latest_button_drawn: bool,
    /// What the last draw showed.
    drawn: Option<ChannelData>,
    options: ChannelOptions,
    #[cfg(test)]
    pub(crate) renders: usize,
}

impl ChannelLog {
    pub(crate) fn on_action(
        log: WeakEntity<Self>,
        action: ChannelLogEvent,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        move |_, _, cx| {
            let _ = log.update(cx, |_, cx| cx.emit(action.clone()));
            cx.stop_propagation();
        }
    }

    /// `focus` is the focus of the log's frame, which a selection takes.
    fn new(
        state: Entity<AppState>,
        focus: FocusHandle,
        previews: Rc<previews::PreviewRows>,
        avatars: Rc<avatars::AvatarRows>,
        inputs: impl Fn(&ChannelData, Theme, &App) -> Option<ChannelDraw> + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            _state_changed: cx.observe(&state, |log, state, cx| {
                if log.drawn.as_ref() != Some(&ChannelData::of(state.read(cx))) {
                    cx.notify();
                }
            }),
            state,
            translations: Default::default(),
            inputs: Box::new(inputs),
            previews,
            avatars,
            focus,
            lists: HashMap::new(),
            selection: None,
            dragging: false,
            unit: None,
            url_hover: None,
            reveal_flash: None,
            synced: None,
            phrase_joins: Default::default(),
            #[cfg(test)]
            latest_button_drawn: false,
            drawn: None,
            options: ChannelOptions::default(),
            #[cfg(test)]
            renders: 0,
        }
    }

    /// Called only for a user scroll, after GPUI releases the borrowed list.
    pub(crate) fn scrolled(
        &self,
        id: ConversationId,
        first_visible: usize,
        cx: &mut Context<Self>,
    ) {
        if self.lists.get(&Selection::Channel(id)).is_some_and(|list| {
            list.message_rows_above(first_visible) <= OLDER_HISTORY_TRIGGER_ROWS
        }) {
            cx.emit(ChannelLogEvent::OlderHistory(id));
        }
    }

    /// Synchronize before layout or an immediate jump, including when the
    /// host is still processing the command and cannot be borrowed again.
    pub(crate) fn sync(&mut self, reiwa_mode: bool, cx: &App) {
        let state = self.state.read(cx);
        let rows = ChannelRows::of(state);
        let channel = state.selected_channel();
        let mapping = channel
            .filter(|_| reiwa_mode)
            .map(|c| state.name_rule(c.network));
        if self.synced == Some((rows, mapping)) && self.lists.contains_key(&rows.selection) {
            return;
        }
        let lines = channel.map_or_else(|| server_lines(state), |c| c.messages.as_slice());
        let shapes: Vec<u8> = mapping.map_or_else(Vec::new, |mapping| {
            lines
                .iter()
                .enumerate()
                .map(|(index, message)| {
                    let above = index.checked_sub(1).map(|above| &lines[above]);
                    reiwa_group::lead(above, message, mapping) as u8
                })
                .collect()
        });
        sync_messages(
            self.lists.entry(rows.selection).or_default(),
            lines,
            rows.status,
            &shapes,
        );
        self.synced = Some((rows, mapping));
    }

    /// Scrolls `source`'s log to its newest line and follows new lines again.
    pub(crate) fn scroll_to_latest(
        &mut self,
        source: Selection,
        reiwa_mode: bool,
        cx: &mut Context<Self>,
    ) {
        self.sync(reiwa_mode, cx);
        if let Some(list) = self.lists.get(&source) {
            list.scroll_to_end();
            cx.notify();
        }
    }

    pub(crate) fn scroll_to_sequence(
        &mut self,
        source: Selection,
        sequence: u64,
        reiwa_mode: bool,
        cx: &App,
    ) -> bool {
        self.sync(reiwa_mode, cx);
        let Some(list) = self.lists.get_mut(&source) else {
            return false;
        };
        list.scroll_to_sequence(sequence);
        true
    }

    /// Drops what is kept for a log that no longer exists.
    pub(crate) fn forget(&mut self, source: Selection) {
        self.lists.remove(&source);
        if self
            .selection
            .is_some_and(|selection| selection.source == source)
        {
            self.selection = None;
        }
    }

    pub(crate) fn has_selection(&self, source: Selection) -> bool {
        self.selection.is_some_and(|selection| {
            let (start, end) = selection.bounds();
            selection.source == source && start != end
        })
    }

    pub(crate) fn start_selection(
        &mut self,
        source: Selection,
        row: LineKey,
        byte: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let position = LogPosition { row, byte };
        self.selection = Some(LogSelection {
            source,
            anchor: position,
            cursor: position,
        });
        self.unit = None;
        self.dragging = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// A double or triple click: selects `range` of the line `row` (the
    /// unit around the click) and remembers the unit for the drag.
    fn start_unit_selection(
        &mut self,
        source: Selection,
        row: LineKey,
        range: std::ops::Range<usize>,
        unit: select_unit::SelectUnit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = LogPosition {
            row,
            byte: range.start,
        };
        let end = LogPosition {
            row,
            byte: range.end,
        };
        self.start_selection(source, row, range.start, window, cx);
        if let Some(selection) = self.selection.as_mut() {
            selection.cursor = end;
            self.unit = Some((unit, start, end));
        }
    }

    /// Moves the selection's moving end to `byte` of `row`. After a double or
    /// triple click, `unit_range` gives the unit around that point (as an
    /// original byte range) and the selection grows by whole units.
    fn extend_selection(
        &mut self,
        source: Selection,
        row: LineKey,
        byte: usize,
        unit_range: impl FnOnce(select_unit::SelectUnit) -> std::ops::Range<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.dragging
            && let Some(selection) = self.selection.as_mut()
            && selection.source == source
        {
            match self.unit {
                Some((unit, first, last)) => {
                    let range = unit_range(unit);
                    let before = LogPosition {
                        row,
                        byte: range.start,
                    };
                    if before < first {
                        selection.anchor = last;
                        selection.cursor = before;
                    } else {
                        selection.anchor = first;
                        selection.cursor = LogPosition {
                            row,
                            byte: range.end,
                        };
                    }
                }
                None => selection.cursor = LogPosition { row, byte },
            }
            cx.notify();
        }
    }

    pub(crate) fn finish_selection(&mut self) {
        self.dragging = false;
    }

    /// Scrolls conversation `id`'s log to the line `sequence` and emphasizes
    /// it for a moment.
    pub(crate) fn reveal(
        &mut self,
        id: ConversationId,
        sequence: u64,
        reiwa_mode: bool,
        cx: &mut Context<Self>,
    ) {
        self.scroll_to_sequence(Selection::Channel(id), sequence, reiwa_mode, cx);
        let started = Instant::now();
        self.reveal_flash = Some((id, sequence, started));
        cx.notify();
        // Repaint only while the emphasis fades; a later jump replaces
        // `started`, which ends this task without touching the new one.
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REVEAL_HOLD).await;
            loop {
                let Ok(more) = this.update(cx, |this, cx| {
                    if !matches!(this.reveal_flash, Some((_, _, s)) if s == started) {
                        return false;
                    }
                    let more = reveal_strength(started.elapsed()).is_some();
                    if !more {
                        this.reveal_flash = None;
                    }
                    // Only this log shows the line, and only while its
                    // conversation is selected.
                    if this
                        .drawn
                        .as_ref()
                        .is_some_and(|data| data.rows.selection == Selection::Channel(id))
                    {
                        cx.notify();
                    }
                    more
                }) else {
                    return;
                };
                if !more {
                    return;
                }
                cx.background_executor().timer(REVEAL_FRAME).await;
            }
        })
        .detach();
    }

    fn row(
        &mut self,
        draw: &ChannelDraw,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // `row` is supplied by the list's rendered range. Do not infer
        // visibility from the logical scroll anchor: while following the tail
        // that anchor is item_count, even though the list lays out many rows.
        let log = cx.weak_entity();
        let queued = self.previews.queued();
        let avatars_queued = self.avatars.queued();
        let state = self.state.read(cx);
        let Some(line) =
            draw.rows
                .resolve(state.chat(), state.selection(), server_lines(state), row)
        else {
            return div().into_any_element();
        };
        let style = &draw.style;
        let element = match line {
            LogRow::Status => div()
                .w_full()
                // Never an alternate row, so it takes the plain one's color.
                .map(|d| style.channel_plain_row(d, 0, style.slice.as_ref()))
                .when(state.selected_channel().is_some(), |d| {
                    d.text_color(style.theme.warning)
                })
                .child(draw.status.clone())
                .into_any_element(),
            LogRow::Message(line) => {
                let index = line.index;
                let input = self.message_input(draw, state, line, cx);
                self.message_row(&log, index, style, window.scale_factor(), input)
            }
            LogRow::Server(network, index, message) => {
                let search = draw.highlights.line(&message.text, message.sequence);
                self.server_row(&log, index, style, network, message, search)
            }
        };
        self.avatars.finish_rows(avatars_queued, window, cx);
        // Wake the host once when the queue becomes nonempty. Completions
        // keep draining it when all shared media slots are busy.
        if !queued && self.previews.queued() {
            cx.emit(ChannelLogEvent::PreviewsQueued);
        }
        element
    }

    fn message_input<'a>(
        &self,
        draw: &'a ChannelDraw,
        state: &AppState,
        line: VisibleMessage<'a>,
        cx: &App,
    ) -> MessageRow<'a> {
        let VisibleMessage {
            id,
            network,
            message,
            above,
            ..
        } = line;
        let mapping = state.name_rule(network);
        let lead = if draw.style.reiwa_mode && !message.activity {
            reiwa_group::lead(above, message, mapping)
        } else {
            reiwa_group::Lead::Header
        };
        self.avatars
            .record_nickname(avatars::Pane::ChannelLog, mapping, &message.sender);
        let avatar = draw
            .avatars
            .as_ref()
            .filter(|_| !message.activity && lead == reiwa_group::Lead::Header)
            .map(|avatars| {
                let url = avatars.url(state, network, &message.sender, Some(message.sequence));
                let request = url.as_deref().and_then(|url| {
                    avatars
                        .lookups
                        .read(cx)
                        .avatar_request(network, &message.sender, url, state)
                });
                RowAvatar { url, request }
            });

        MessageRow {
            channel: id,
            message,
            lead,
            avatars_on: draw.avatars.is_some(),
            avatar,
            search: draw.highlights.line(&message.text, message.sequence),
            translatable: draw.translation_ready && !message.activity,
            auto_phrase: draw.options.auto_phrase,
            menu_open: draw.options.menu_open,
            i18n: &draw.i18n,
        }
    }

    fn server_row(
        &self,
        log: &WeakEntity<Self>,
        index: usize,
        style: &LogStyle,
        network: NetworkId,
        message: &Message,
        search: log_search::LineSearch,
    ) -> AnyElement {
        let source = Selection::Server(network);
        let row = (LineKind::Message, message.sequence);
        let selected = self
            .selection
            .filter(|selection| selection.source == source)
            .and_then(|selection| selection.range(row, message.text.len()));
        let text_len = message.text.len();
        let styled = styled_log_text(
            "",
            &message.text,
            &[],
            &[],
            &[],
            &search.ranges,
            search.current,
            selected,
            &style.colors,
        );
        let layout = styled.layout().clone();
        let probe = search.probe_canvas(&layout, 0);
        let down_layout = layout.clone();
        let (down_text, move_text) = {
            let text: Rc<str> = Rc::from(message.text.as_str());
            (text.clone(), text)
        };
        let (down_log, move_log) = (log.clone(), log.clone());
        // A connection diagnostic line is drawn muted, apart
        // from the server's own notices.
        let diagnostic = message.sender == cayenchat_app::DIAGNOSTIC_SENDER;
        let menu_log = log.clone();
        let text = div()
            .debug_selector(move || format!("server-text-{index}"))
            .flex_1()
            .min_w_0()
            .when(diagnostic, |d| d.text_color(style.theme.text_secondary))
            .cursor(CursorStyle::IBeam)
            .child(styled)
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                let byte = down_layout
                    .index_for_position(event.position)
                    .unwrap_or_else(|index| index)
                    .min(text_len);
                let _ = down_log.update(cx, |log, cx| {
                    match select_unit::of_click(event.click_count) {
                        Some(unit) => {
                            let range = select_unit::range(&down_text, byte, unit);
                            log.start_unit_selection(source, row, range, unit, window, cx);
                        }
                        None => log.start_selection(source, row, byte, window, cx),
                    }
                });
            })
            .on_mouse_move(move |event, _, cx| {
                let byte = layout
                    .index_for_position(event.position)
                    .unwrap_or_else(|index| index)
                    .min(text_len);
                let _ = move_log.update(cx, |log, cx| {
                    log.extend_selection(
                        source,
                        row,
                        byte,
                        |unit| select_unit::range(&move_text, byte, unit),
                        cx,
                    );
                });
            });
        div()
            .w_full()
            .flex()
            .gap_1()
            .py(px(1.))
            .map(|d| style.channel_plain_row(d, index, style.slice.as_ref()))
            .when(style.alternate_rows && index % 2 == 1, |d| {
                channel_look::alternate_row(d, style.channel_alt, style.slice.as_ref())
            })
            .on_mouse_down(MouseButton::Right, move |event, _, cx| {
                let _ = menu_log.update(cx, |_, cx| {
                    cx.emit(ChannelLogEvent::Menu {
                        source,
                        position: event.position,
                        sender: None,
                        url: None,
                        translate: None,
                    })
                });
                cx.stop_propagation();
            })
            .child(style.time.draw(message.time))
            .child(text)
            .children(probe)
            .into_any_element()
    }

    fn message_row(
        &mut self,
        log: &WeakEntity<Self>,
        index: usize,
        style: &LogStyle,
        scale_factor: f32,
        line: MessageRow<'_>,
    ) -> AnyElement {
        let MessageRow {
            channel: selected_channel,
            message,
            lead,
            avatars_on,
            avatar,
            mut search,
            translatable,
            auto_phrase,
            menu_open,
            i18n,
        } = line;
        let theme = style.theme;
        let sequence = message.sequence;
        let urls = message.links.as_slice();
        let preview_row = previews::RowRef {
            selection: Selection::Channel(selected_channel),
            sequence,
        };
        // Channel activity lines stay text-only.
        let preview = if message.activity {
            None
        } else {
            self.previews.lookup(urls, preview_row)
        };
        let line = MessageLine::new(
            message,
            MessageFormat::Full {
                reiwa_mode: style.reiwa_mode,
                compact_urls: style.compact_urls,
                decode_char_refs: style.decode_char_refs,
            },
        );
        let selected_range = self
            .selection
            .filter(|selection| selection.source == Selection::Channel(selected_channel))
            .and_then(|selection| {
                selection.range((LineKind::Message, message.sequence), message.text.len())
            })
            .map(|range| line.body.shown_range(range));
        for range in &mut search.ranges {
            *range = line.body.shown_range(range.clone());
        }
        let styled = line.styled(
            &style.colors,
            &search.ranges,
            search.current,
            selected_range,
            Some((&mut self.phrase_joins, auto_phrase)),
        );
        let reiwa = line.reiwa;
        let prefix_len = line.prefix.len();
        let compact = Rc::new(line.body);
        let chips = line.chips;
        let urls = line.urls.into_owned();
        let originals: Vec<_> = compact
            .decoded(&message.text)
            .map(|(range, original)| (range, SharedString::from(original.to_owned())))
            .collect();
        // Every URL shows its full form on hover, shortened or not.
        let full_urls: Vec<_> = urls
            .iter()
            .map(|(range, url)| (range.clone(), SharedString::from(url.clone())))
            .collect();
        let layout = styled.layout().clone();
        // While a search jump to this line is unfinished, report where its
        // first match is painted (the layout is only valid once painted).
        let probe = search.probe_canvas(&layout, prefix_len);
        let icons = (!chips.is_empty()).then(|| {
            link_icons(
                layout.clone(),
                chips.iter().map(|chip| chip.start + prefix_len).collect(),
                style.theme.panes.log_link,
            )
        });
        let down_layout = layout.clone();
        let move_layout = layout.clone();
        let menu_layout = layout.clone();
        let click_layout = layout;
        let menu_urls = urls.clone();
        let move_urls = urls.clone();
        let down_urls = urls.clone();
        let (down_compact, move_compact) = (compact.clone(), compact.clone());
        let (down_log, move_log) = (log.clone(), log.clone());
        let over_url = self.url_hover == Some((selected_channel, index));
        let text_len = compact.text().len();
        // Only rows with decoded references pay for the bubble's texts.
        let labels = (!originals.is_empty()).then(|| {
            (
                i18n.text(Key::CharRefOrigin),
                i18n.text(Key::CopyOriginalText),
            )
        });
        // While the log menu is open the hover bubbles are left out (a
        // bubble shown already is dropped with them): they would overlap it.
        let styled = if full_urls.is_empty() && originals.is_empty() {
            styled.into_any_element()
        } else if menu_open {
            InteractiveText::new(("message-urls", index), styled).into_any_element()
        } else {
            // The full URL of any link shows on hover; clicking it
            // opens the URL. A decoded character reference shows its
            // original text, which a button copies.
            InteractiveText::new(("message-urls", index), styled)
                .hoverable_tooltip(
                    {
                        let full_urls = full_urls.clone();
                        let originals = originals.clone();
                        move |byte| {
                            let byte = byte.checked_sub(prefix_len)?;
                            let (range, _) = full_urls
                                .iter()
                                .chain(&originals)
                                .find(|(range, _)| range.contains(&byte))?;
                            Some(range.start + prefix_len..range.end + prefix_len)
                        }
                    },
                    move |range, _, cx| {
                        let start = range.start - prefix_len;
                        if let Some((_, original)) =
                            originals.iter().find(|(range, _)| range.start == start)
                        {
                            let (title, copy) = labels.clone().unwrap_or_default();
                            let original = original.clone();
                            return cx
                                .new(|_| tooltip::CharRefTooltip::new(original, title, copy))
                                .into();
                        }
                        let url = full_urls
                            .iter()
                            .find(|(url, _)| url.start == start)
                            .map(|(_, url)| url.clone())
                            .unwrap_or_default();
                        cx.new(|_| tooltip::UrlTooltip(url)).into()
                    },
                )
                .tooltip_bridge(tooltip::TOOLTIP_OFFSET.0, tooltip::TOOLTIP_OFFSET.1)
                .into_any_element()
        };
        let avatar = avatar.map(|avatar| {
            self.avatars.slot(
                avatar.request,
                avatar.url.as_deref(),
                &message.sender,
                avatars::Pane::ChannelLog,
                if reiwa {
                    avatars::SLOT * 2.
                } else {
                    avatars::SLOT
                },
                scale_factor,
                true,
            )
        });
        // One element for the whole message, so both lines of Reiwa mode
        // share the row's alternating background.
        // Only a message line names a speaker to open a conversation with;
        // activity lines (JOIN, MODE, ...) offer the rest of the menu only.
        let speaker = (!message.activity).then(|| message.sender.clone());
        let menu_log = log.clone();
        let flash = self
            .reveal_flash
            .filter(|&(id, sequence, _)| id == selected_channel && sequence == message.sequence)
            .and_then(|(_, _, started)| reveal_strength(started.elapsed()));
        // Experimental translation: the button at the right end of the row
        // while the pointer is on it, and the translation under the text.
        let key = (selected_channel, sequence);
        let row = message_row()
            .when(translatable, |d| d.group(translation::ROW_GROUP))
            .map(|d| {
                let slice = style.slice.as_ref().filter(|_| flash.is_none());
                style.channel_plain_row(d, index, slice)
            })
            .when(style.alternate_rows && index % 2 == 1, |d| {
                // The flash below is the row's own background, which a
                // picture layer would hide: the row keeps the plain color
                // while it flashes.
                let slice = style.slice.as_ref().filter(|_| flash.is_none());
                channel_look::alternate_row(d, style.channel_alt, slice)
            })
            .when_some(flash, |d, strength| {
                let row = if style.alternate_rows && index % 2 == 1 {
                    style.channel_alt
                } else {
                    theme.panes.channel_log
                };
                d.bg(reveal_background(
                    row,
                    theme.panes.channel_log,
                    theme.panes.highlight,
                    strength,
                ))
            })
            .on_mouse_down(MouseButton::Right, move |event, _, cx| {
                // On a link (not the nickname prefix) the menu offers
                // to copy it.
                let url = menu_layout
                    .index_for_position(event.position)
                    .ok()
                    .and_then(|raw| raw.checked_sub(prefix_len))
                    .and_then(|byte| {
                        menu_urls
                            .iter()
                            .find(|(range, _)| range.contains(&byte))
                            .map(|(_, url)| url.clone())
                    });
                let _ = menu_log.update(cx, |_, cx| {
                    cx.emit(ChannelLogEvent::Menu {
                        source: Selection::Channel(selected_channel),
                        position: event.position,
                        sender: speaker.clone(),
                        url,
                        translate: translatable.then_some(sequence),
                    })
                });
                cx.stop_propagation();
            });
        // Reiwa mode keeps one lead column left of the text, so it starts at
        // the same x on every line: the avatar, the time of a continuation in
        // another minute, or blank. It is as wide as a time (`StyleCtx::time`)
        // at least, which the avatar alone is not.
        let lead_width = if avatars_on {
            (avatars::SLOT * 2.).max(style.time.width())
        } else {
            style.time.width()
        };
        let row = if reiwa {
            let column = |width: f32| div().w(px(width)).flex_shrink_0();
            match lead {
                reiwa_group::Lead::Header => row.child(column(lead_width).children(avatar)),
                reiwa_group::Lead::Text => row.child(column(lead_width)),
                reiwa_group::Lead::Time => row.child(
                    column(lead_width)
                        .mt(px(2.))
                        .text_xs()
                        .when_some(style.time.font.clone(), |d, font| d.font_family(font))
                        .when_some(style.time.size, |d, size| d.text_size(size))
                        .text_color(theme.time)
                        .child(message.time.to_string()),
                ),
            }
        } else {
            row.child(style.time.draw(message.time)).children(avatar)
        };
        let body = {
            let text = message_text(index, message, styled, &style.colors, preview.is_some())
                .cursor(if over_url {
                    CursorStyle::PointingHand
                } else {
                    CursorStyle::IBeam
                })
                .children(icons)
                .children(probe)
                .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                    let source = Selection::Channel(selected_channel);
                    let row = (LineKind::Message, sequence);
                    let raw = down_layout
                        .index_for_position(event.position)
                        .unwrap_or_else(|index| index);
                    let byte = raw.saturating_sub(prefix_len).min(text_len);
                    // Units are found in the drawn text, then mapped back
                    // like the click. The nickname prefix is not text of
                    // the message, and a double click on a link opens it
                    // instead (`on_click`).
                    let unit = select_unit::of_click(event.click_count).filter(|unit| {
                        raw >= prefix_len
                            && (*unit != select_unit::SelectUnit::Word
                                || !down_urls.iter().any(|(range, _)| range.contains(&byte)))
                    });
                    let _ = down_log.update(cx, |log, cx| match unit {
                        Some(unit) => {
                            let range = select_unit::range(down_compact.text(), byte, unit);
                            let range = down_compact.original(range.start)
                                ..down_compact.original(range.end);
                            log.start_unit_selection(source, row, range, unit, window, cx);
                        }
                        None => log.start_selection(
                            source,
                            row,
                            down_compact.original(byte),
                            window,
                            cx,
                        ),
                    });
                })
                .on_mouse_move(move |event, _, cx| {
                    let position = move_layout.index_for_position(event.position);
                    let raw = position.unwrap_or_else(|index| index);
                    let byte = raw.saturating_sub(prefix_len).min(text_len);
                    let _ = move_log.update(cx, |log, cx| {
                        log.extend_selection(
                            Selection::Channel(selected_channel),
                            (LineKind::Message, sequence),
                            move_compact.original(byte),
                            |unit| {
                                let range = select_unit::range(move_compact.text(), byte, unit);
                                move_compact.original(range.start)..move_compact.original(range.end)
                            },
                            cx,
                        );
                        // Over a URL (not while selecting) the pointer is a
                        // hand: a double click opens it.
                        let hover = (event.pressed_button.is_none()
                            && position.is_ok()
                            && raw >= prefix_len
                            && move_urls.iter().any(|(range, _)| range.contains(&byte)))
                        .then_some((selected_channel, index));
                        if log.url_hover != hover {
                            log.url_hover = hover;
                            cx.notify();
                        }
                    });
                })
                .on_click(move |event, _, cx| {
                    if event.click_count() == 2 {
                        // A click on the nickname prefix is not on a link.
                        let Some(byte) = click_layout
                            .index_for_position(event.position())
                            .unwrap_or_else(|index| index)
                            .checked_sub(prefix_len)
                        else {
                            return;
                        };
                        if let Some((_, url)) = urls.iter().find(|(range, _)| range.contains(&byte))
                        {
                            cx.open_url(url);
                        }
                    }
                });
            match preview {
                None => text.into_any_element(),
                Some(preview) => div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(text)
                    .child(
                        self.previews
                            .element(preview, index, preview_row, &theme, i18n, log),
                    )
                    .into_any_element(),
            }
        };
        let body = match Self::translation_row(
            log,
            key,
            self.translations.view(key),
            index,
            theme,
            i18n,
        ) {
            Some(translation) => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(body)
                .child(translation)
                .into_any_element(),
            None => body,
        };
        let row = if reiwa && lead != reiwa_group::Lead::Header {
            row.child(body)
        } else if reiwa {
            // Line one: nickname and time; line two: the message.
            row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .text_color(theme.nickname)
                                    .child(display::neutralize_bidi(&message.sender).into_owned()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .when_some(style.time.font.clone(), |d, font| {
                                        d.font_family(font)
                                    })
                                    .when_some(style.time.size, |d, size| d.text_size(size))
                                    .text_color(theme.time)
                                    .child(message.time.to_string()),
                            ),
                    )
                    .child(body),
            )
        } else {
            row.child(body)
        };
        row.children(translatable.then(|| Self::translation_button(log, key, index, theme, i18n)))
            .into_any_element()
    }

    /// The button over the log's lower right corner that scrolls to the
    /// newest line (#546). Drawn only while the end of the log is out of
    /// view. It sits left of the scrollbar's strip and takes its own clicks,
    /// so neither the log's selection nor the focus is touched. The host
    /// decides whether the click on `source`, the log drawn, still applies.
    fn latest_button(
        log: WeakEntity<Self>,
        source: Selection,
        name: SharedString,
        theme: &Theme,
    ) -> AnyElement {
        const SIZE: f32 = 28.;
        let hover = theme.hover_strong;
        div()
            .id("scroll-to-latest")
            .debug_selector(|| "scroll-to-latest".to_owned())
            .absolute()
            .right(px(channel_look::SCROLLBAR_OVERLAP + 6.))
            .bottom(px(8.))
            .size(px(SIZE))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(SIZE / 2.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .shadow_sm()
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .occlude()
            .child(
                svg()
                    .path("icons/ui/arrow-down-to-line.svg")
                    .size(px(16.))
                    .text_color(theme.text),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(Self::on_action(
                log,
                ChannelLogEvent::ScrollToLatest(source),
            ))
            .tooltip(move |_, cx| {
                let text = toolbar::action_tooltip(&name, "scroll_to_latest", cx);
                cx.new(|_| tooltip::TextTooltip(text.into())).into()
            })
            .into_any_element()
    }
}

pub(crate) enum DesktopLog {
    Channel(Entity<ChannelLog>),
    Combined(Entity<CombinedLog>),
}

impl LogSource for DesktopLog {
    fn cache_key(&self) -> Option<gpui::EntityId> {
        Some(match self {
            Self::Channel(log) => log.entity_id(),
            Self::Combined(log) => log.entity_id(),
        })
    }

    fn observe(&self, cx: &mut Context<LogPane<Self>>) -> Option<gpui::Subscription> {
        Some(match self {
            Self::Channel(log) => cx.observe(log, |_, _, cx| cx.notify()),
            Self::Combined(log) => cx.observe(log, |_, _, cx| cx.notify()),
        })
    }

    fn prepare(&self, window: &mut Window, cx: &mut App) -> Option<LogRows> {
        match self {
            Self::Channel(log) => log.update(cx, |log, cx| log.prepare(window, cx)),
            Self::Combined(log) => Some(log.update(cx, |log, cx| log.prepare(cx))),
        }
    }
}

impl ChannelLog {
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<LogRows> {
        let theme = theme::current(cx);
        #[cfg(test)]
        {
            self.renders += 1;
        }
        self.previews.begin_draw(window);
        self.avatars
            .begin_draw(avatars::Pane::ChannelLog, window, cx);
        let data = ChannelData::of(self.state.read(cx));
        let draw = (self.inputs)(&data, theme, cx)?;
        self.sync(draw.style.reiwa_mode, cx);
        let latest_name = SharedString::from(draw.i18n.text(Key::ShortcutScrollToLatest));
        let selection = draw.rows.selection;
        self.drawn = Some(data);
        self.options = draw.options;
        let this = cx.weak_entity();
        let main = self
            .lists
            .get_mut(&selection)
            .expect("sync creates the selected list");
        let unfilled = main.unfilled_from();
        if let Selection::Channel(id) = selection {
            let log = this.clone();
            main.on_scroll(move |first_visible, cx| {
                let log = log.clone();
                cx.defer(move |cx| {
                    let _ = log.update(cx, |log, cx| log.scrolled(id, first_visible, cx));
                });
            });
        }
        let bar = log_scrollbar(
            "scrollbar-main",
            scrollbar::scrollbar("scrollbar-main", &main.state, theme.text_muted),
        );
        let state = main.state.clone();
        let behind = main.is_behind_latest();
        let latest_button =
            behind.then(|| Self::latest_button(this.clone(), selection, latest_name, &theme));
        #[cfg(test)]
        {
            self.latest_button_drawn = latest_button.is_some();
        }
        // The button follows the previous frame's layout, which changes
        // without a scroll when the window is resized or a row is measured.
        // Check once after this frame is laid out and draw again only when
        // the answer changed.
        cx.defer(move |cx| {
            let _ = this.update(cx, |log, cx| {
                let now = log
                    .lists
                    .get(&selection)
                    .is_some_and(|list| list.is_behind_latest());
                if now != behind {
                    cx.notify();
                }
            });
        });
        // The log's own background (a channel's color included), over the
        // wallpaper's picture when there is one.
        let filler = log_tail_filler(
            unfilled,
            draw.style.channel_bg,
            draw.style.slice.as_ref(),
            move |log: &Self| log.lists.get(&selection),
            cx,
        );
        let mut rows = LogRows::new(
            state,
            cx.processor(move |log, row, window, cx| log.row(&draw, row, window, cx)),
        );
        if let Some(filler) = filler {
            rows.overlay(filler);
        }
        rows.overlay(bar);
        if let Some(button) = latest_button {
            rows.overlay(button);
        }
        Some(rows)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum CombinedTarget {
    Message(ConversationId, u64),
    Server(NetworkId),
}

impl EventEmitter<CombinedTarget> for CombinedLog {}

/// The newest lines of every conversation but the one selected in this view.
pub(crate) struct CombinedLog {
    state: Entity<AppState>,
    view: ViewId,
    _state_changed: Subscription,
    pub(crate) list: LogList<CombinedKey>,
    orders: CombinedOrders,
    pub(crate) rows: Vec<CombinedRow>,
    source: Option<CombinedSource>,
    labels: HashMap<NetworkId, String>,
    style: LogStyle,
    wallpaper: Option<ImageId>,
    #[cfg(test)]
    pub(crate) renders: usize,
}

impl CombinedLog {
    pub(crate) fn new(
        state: Entity<AppState>,
        view: ViewId,
        style: LogStyle,
        cx: &mut Context<Self>,
    ) -> Self {
        let changed = cx.observe(&state, |this, state, cx| {
            // Several batches can arrive before the pane draws again.
            if this
                .source
                .is_some_and(|source| source != CombinedSource::of(state.read(cx), this.view))
            {
                this.source = None;
                cx.notify();
            }
        });
        Self {
            state,
            view,
            _state_changed: changed,
            list: LogList::new(),
            orders: CombinedOrders::default(),
            rows: Vec::new(),
            source: None,
            labels: HashMap::new(),
            style,
            wallpaper: None,
            #[cfg(test)]
            renders: 0,
        }
    }

    pub(crate) fn set_labels(
        &mut self,
        labels: HashMap<NetworkId, String>,
        cx: &mut Context<Self>,
    ) {
        if self.labels != labels {
            self.labels = labels;
            cx.notify();
        }
    }

    pub(crate) fn set_style(
        &mut self,
        style: LogStyle,
        wallpaper: Option<ImageId>,
        cx: &mut Context<Self>,
    ) {
        if self.wallpaper != wallpaper || self.style.theme != style.theme {
            cx.notify();
        }
        self.wallpaper = wallpaper;
        self.style = style;
    }

    fn prepare(&mut self, cx: &mut Context<Self>) -> LogRows {
        #[cfg(test)]
        {
            self.renders += 1;
        }
        // A draw can also precede the observer for a change in this update.
        let state = self.state.read(cx);
        let source = CombinedSource::of(state, self.view);
        if self.source != Some(source) {
            let rows = self.orders.rows(state, source.selected, COMBINED_LOG_LIMIT);
            let keys: Vec<CombinedKey> = rows.iter().map(|(key, _)| *key).collect();
            self.list.sync(0, &keys);
            self.rows = rows.into_iter().map(|(_, row)| row).collect();
            self.source = Some(source);
        }
        let filler = log_tail_filler(
            self.list.unfilled_from(),
            self.style.theme.panes.combined_log,
            self.style.slice.as_ref(),
            |log: &Self| Some(&log.list),
            cx,
        );
        let mut rows = LogRows::new(
            self.list.state.clone(),
            cx.processor(move |log, row, _, cx| {
                log.row(row, cx).unwrap_or_else(|| div().into_any_element())
            }),
        );
        if let Some(filler) = filler {
            rows.overlay(filler);
        }
        rows.overlay(log_scrollbar(
            "scrollbar-sub",
            scrollbar::scrollbar(
                "scrollbar-sub",
                &self.list.state,
                self.style.theme.text_muted,
            ),
        ));
        rows
    }

    fn row(&self, row: usize, cx: &Context<Self>) -> Option<AnyElement> {
        let state = self.state.read(cx);
        let style = &self.style;
        let label = |id| self.labels.get(&id).map_or("", String::as_str);
        let (message, target, text) = match *self.rows.get(row)? {
            CombinedRow::Line(id, index) => {
                let conversation = state.conversation(id)?;
                let message = conversation.messages.get(index)?;
                let text = combined_message_text(
                    &conversation.name,
                    label(conversation.network),
                    message,
                    style,
                );
                (message, CombinedTarget::Message(id, message.sequence), text)
            }
            CombinedRow::System(index) => {
                let (id, message) = state.system_messages().get(index)?;
                let prefix = format!("[{}] ", label(*id));
                let text = styled_log_text(
                    &prefix,
                    &message.text,
                    &[],
                    &[],
                    &[],
                    &[],
                    false,
                    None,
                    &style.colors,
                );
                (
                    message,
                    CombinedTarget::Server(*id),
                    div().text_color(style.colors.event).child(text),
                )
            }
        };
        // A history insertion or trim can move a line before the next sync.
        if self.list.key_at(row)? != combined_key(message) {
            return None;
        }
        Some(
            div()
                .id(("sub-message", row))
                .w_full()
                .flex()
                .items_start()
                .gap_1()
                .py(px(1.))
                .map(|d| style.combined_row(d, row))
                .cursor_pointer()
                .hover(|d| d.bg(style.theme.hover))
                .child(style.time.draw(message.time))
                .child(
                    text.debug_selector(move || format!("sub-text-{row}"))
                        .flex_1()
                        .min_w_0(),
                )
                .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                    if event.click_count() == 2 {
                        cx.emit(target);
                    }
                }))
                .into_any_element(),
        )
    }
}

fn combined_message_text(name: &str, network: &str, message: &Message, style: &LogStyle) -> Div {
    // Long URLs and character references are drawn as in the channel log.
    let line = MessageLine::combined(
        message,
        MessageFormat::Full {
            reiwa_mode: false,
            compact_urls: style.compact_urls,
            decode_char_refs: style.decode_char_refs,
        },
        name,
        network,
    );
    let styled = line.styled(&style.colors, &[], false, None, None);
    let icons = (!line.chips.is_empty()).then(|| {
        link_icons(
            styled.layout().clone(),
            line.chips
                .iter()
                .map(|chip| chip.start + line.prefix.len())
                .collect(),
            style.theme.panes.log_link,
        )
    });
    combined_text(message, styled, &style.colors).children(icons)
}

/// On a translucent log pane the rows paint themselves and the pane paints
/// nothing under them (`log_surface`), so the part below the last row of a
/// short log would show the desktop at no opacity. This fills that part
/// with the plain row color; `unfilled` is the height the rows take
/// (`LogList::unfilled_from`). Under a wallpaper the filler shows the
/// picture's `slice` below its color, like the rows.
/// The layout it follows is the previous frame's, so one check after this
/// frame redraws the view if the answer changed; `list` finds the log's list
/// in it again.
fn log_tail_filler<T: 'static, K: Ord + Copy + 'static>(
    unfilled: Option<Pixels>,
    bg: Rgba,
    slice: Option<&channel_look::Slice>,
    list: impl Fn(&T) -> Option<&LogList<K>> + 'static,
    cx: &mut Context<T>,
) -> Option<Div> {
    if bg.a >= 1. {
        return None;
    }
    let view = cx.weak_entity();
    cx.defer(move |cx| {
        let _ = view.update(cx, |view, cx| {
            if list(view).map(|list| list.unfilled_from()) != Some(unfilled) {
                cx.notify();
            }
        });
    });
    // A short log's rows sit at the bottom of the list, `from` tall: the
    // filler is the part above them.
    unfilled.map(|rows_height| {
        let filler = div()
            .absolute()
            .left_0()
            .right_0()
            .top_0()
            .bottom(rows_height);
        channel_look::alternate_row(filler, bg, slice)
    })
}

#[cfg(test)]
mod row_tests {
    use super::{
        AppState, ChannelRows, ConnectionStatus, Kind, LogRow, MessageMeta, NetworkConfig,
        NetworkId, Selection, TimelineLine, names, server_lines,
    };

    fn two_channels() -> (AppState, [super::ConversationId; 2]) {
        let network = NetworkId(1);
        let state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "test".into(),
            channels: vec!["#a".into(), "#b".into()],
            name_rule: cayenchat_irc_core::CaseMapping::Rfc1459.rule(),
        }]);
        let channels = ["#a", "#b"].map(|name| state.channel_id(network, name).unwrap());
        (state, channels)
    }

    #[gpui::test]
    fn channel_log_follows_the_selection_without_a_chat_window(cx: &mut gpui::TestAppContext) {
        use super::{ChannelDraw, ChannelLog, DesktopLog, Localizer, LogPane, LogStyle};
        use cayenchat_app::Command;
        use gpui::AppContext as _;

        crate::support::install_test_globals(cx);
        let (mut state, [a, b]) = two_channels();
        state.set_status(NetworkId(1), ConnectionStatus::Online);
        state.dispatch(Command::SelectChannel(a));
        state.append_conversation_activity(a, "first".into());
        let state = cx.new(|_| state);
        let log = cx.new(|cx| {
            let id = cx.entity_id();
            ChannelLog::new(
                state.clone(),
                cx.focus_handle(),
                crate::previews::Previews::new(false).rows,
                crate::avatars::Avatars::new(false, id, id).rows,
                |data, theme, _| {
                    Some(ChannelDraw {
                        rows: data.rows,
                        style: LogStyle::new(&Default::default(), theme),
                        i18n: Localizer::new(cayenchat_storage::Language::System),
                        status: Default::default(),
                        highlights: Default::default(),
                        translation_ready: false,
                        options: Default::default(),
                        avatars: None,
                    })
                },
                cx,
            )
        });
        cx.add_window_view(|_, cx| LogPane::new(DesktopLog::Channel(log.clone()), cx));
        cx.run_until_parked();
        let shown = |id, cx: &gpui::TestAppContext| {
            cx.read(|cx| {
                let log = log.read(cx);
                let selected = Selection::Channel(id);
                assert_eq!(log.drawn.as_ref().unwrap().rows.selection, selected);
                log.lists[&selected].state.item_count()
            })
        };
        assert_eq!(shown(a, cx), 1);
        cx.update(|cx| {
            let mut state = state.as_mut(cx);
            state.dispatch(Command::SelectChannel(b));
            state.append_conversation_activity(b, "second".into());
            state.append_conversation_activity(b, "third".into());
        });
        cx.run_until_parked();
        assert_eq!(shown(b, cx), 2);
    }

    #[gpui::test]
    fn combined_logs_exclude_each_views_selection_without_a_chat_window(
        cx: &mut gpui::TestAppContext,
    ) {
        use super::{CombinedLog, CombinedRow, DesktopLog, LogPane, LogStyle, ViewId};
        use cayenchat_app::Command;
        use gpui::AppContext as _;

        crate::support::install_test_globals(cx);
        let network = NetworkId(1);
        let (mut state, [a, b]) = two_channels();
        let other = state.open_view();
        state.dispatch(Command::SelectChannel(a));
        state.dispatch_in(other, Command::SelectChannel(b));
        state.append_conversation_activity(a, "first".into());
        let state = cx.new(|_| state);
        let pane = |view, cx: &mut gpui::TestAppContext| {
            let log = cx.new(|cx| {
                let style = LogStyle::new(&Default::default(), crate::theme::current(cx));
                CombinedLog::new(state.clone(), view, style, cx)
            });
            cx.add_window_view(|_, cx| LogPane::new(DesktopLog::Combined(log.clone()), cx));
            log
        };
        let first = pane(ViewId::PRIMARY, cx);
        let second = pane(other, cx);
        let rows = |log: &gpui::Entity<CombinedLog>, cx: &gpui::TestAppContext| {
            cx.read(|cx| log.read(cx).rows.clone())
        };
        assert!(rows(&first, cx).is_empty());
        assert_eq!(rows(&second, cx), [CombinedRow::Line(a, 0)]);
        let before = cx.read(|cx| first.read(cx).renders);
        cx.update(|cx| {
            state
                .as_mut(cx)
                .append_conversation_activity(b, "second".into())
        });
        cx.run_until_parked();
        assert!(cx.read(|cx| first.read(cx).renders) > before);
        assert_eq!(rows(&first, cx), [CombinedRow::Line(b, 0)]);
        assert_eq!(rows(&second, cx), [CombinedRow::Line(a, 0)]);
        cx.update(|cx| {
            let mut state = state.as_mut(cx);
            state.dispatch_in(other, Command::SelectChannel(a));
            state.append_system_message(network, "notice".into());
        });
        cx.run_until_parked();
        assert_eq!(
            rows(&first, cx),
            [CombinedRow::Line(b, 0), CombinedRow::System(0)]
        );
        assert_eq!(rows(&second, cx), rows(&first, cx));
    }

    #[gpui::test]
    fn combined_log_merges_changes_only_when_preparing_rows(cx: &mut gpui::TestAppContext) {
        use super::{CombinedLog, CombinedRow, LogStyle, ViewId};
        use gpui::AppContext as _;

        crate::support::install_test_globals(cx);
        let (mut state, [a, b]) = two_channels();
        state.dispatch(cayenchat_app::Command::SelectChannel(a));
        let state = cx.new(|_| state);
        let log = cx.new(|cx| {
            let style = LogStyle::new(&Default::default(), crate::theme::current(cx));
            CombinedLog::new(state.clone(), ViewId::PRIMARY, style, cx)
        });
        log.update(cx, |log, cx| {
            log.prepare(cx);
        });
        for text in ["first", "second"] {
            state.update(cx, |state, cx| {
                state.append_conversation_activity(b, text.into());
                cx.notify();
            });
            cx.run_until_parked();
            log.read_with(cx, |log, _| {
                assert!(log.source.is_none());
                assert!(log.rows.is_empty());
            });
        }
        log.update(cx, |log, cx| {
            log.prepare(cx);
            assert_eq!(log.rows, [CombinedRow::Line(b, 0), CombinedRow::Line(b, 1)]);
        });
    }

    #[gpui::test]
    fn combined_rows_draw_while_the_window_is_borrowed(cx: &mut gpui::TestAppContext) {
        let (chat, cx) = crate::support::window(&crate::settings_with_channels("#a"), cx);
        chat.update(cx, |chat, cx| {
            let network = NetworkId(1);
            chat.state.update(cx, |state, _| {
                state.dispatch(cayenchat_app::Command::SelectServer(network));
                state.append_channel_message_at(
                    network,
                    "#a",
                    "alex",
                    "live",
                    Kind::Message,
                    MessageMeta::live(),
                );
                state.append_system_message(network, "CTCP VERSION".into());
            });
            chat.combined_log.update(cx, |log, cx| {
                log.prepare(cx);
                assert_eq!(log.rows.len(), 2);
                assert!(log.row(0, cx).is_some());
                assert!(log.row(1, cx).is_some());
                // The old index no longer refers to the line at this key.
                log.rows.swap(0, 1);
                assert!(log.row(0, cx).is_none());
            });
        });
    }

    #[gpui::test]
    fn channel_log_sync_and_rows_read_live_state_while_the_window_is_borrowed(
        cx: &mut gpui::TestAppContext,
    ) {
        let (chat, cx) = crate::support::window(&crate::settings_with_channels("#a"), cx);
        chat.update_in(cx, |chat, window, cx| {
            let network = NetworkId(1);
            let id = chat.state.read(cx).channel_id(network, "#a").unwrap();
            chat.state.update(cx, |state, _| {
                state.joined_channel(network, "#a");
                state.set_status(network, ConnectionStatus::Online);
                state.dispatch(cayenchat_app::Command::SelectChannel(id));
            });
            for (row, sender) in ["alex", "bob"].into_iter().enumerate() {
                chat.state.update(cx, |state, _| {
                    state.append_channel_message_at(
                        network,
                        "#a",
                        sender,
                        "live",
                        Kind::Message,
                        MessageMeta::live(),
                    );
                });
                let state = chat.state.read(cx);
                let data = super::ChannelData::of(state);
                let draw = chat.channel_draw(&data, crate::theme::current(cx), cx);
                let mapping = state.name_rule(network);
                chat.channel_log.update(cx, |log, cx| {
                    log.sync(false, cx);
                    assert_eq!(
                        log.lists[&Selection::Channel(id)].state.item_count(),
                        row + 1
                    );
                    // The real virtual-list callback must be able to build a row
                    // without borrowing the parent again. A blank row would
                    // skip recording the sender.
                    let _ = log.row(&draw, row, window, cx);
                    assert!(log.avatars.pane_shows_nickname(
                        crate::avatars::Pane::ChannelLog,
                        mapping,
                        sender
                    ));
                });
            }
        });
    }

    #[test]
    fn delayed_rows_cannot_switch_logs_or_follow_shifted_indices() {
        let network = NetworkId(1);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "test".into(),
            channels: vec!["#a".into(), "#b".into()],
            name_rule: names::NameRule::ascii_caseless(&[]),
        }]);
        let id = state.channel_id(network, "#a").unwrap();
        let other = state.channel_id(network, "#b").unwrap();
        state.joined_channel(network, "#a");
        state.set_status(network, ConnectionStatus::Online);
        state.set_history_paging(network, true);
        let meta = |seconds| MessageMeta {
            server_time: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)),
            ..MessageMeta::live()
        };
        state.append_channel_message_at(network, "#a", "alex", "live", Kind::Message, meta(10));
        let first = ChannelRows::of(&state);
        let selected = Selection::Channel(id);
        let Some(LogRow::Message(line)) = first.resolve(state.chat(), selected, &[], 0) else {
            panic!("missing first message")
        };
        assert!(line.above.is_none());
        assert!(std::ptr::eq(
            line.message,
            &state.chat().lines(id).unwrap()[0]
        ));
        assert!(
            first
                .resolve(state.chat(), Selection::Channel(other), &[], 0)
                .is_none()
        );

        let request = state.request_older_history(id).unwrap();
        let older = TimelineLine {
            sender: "alex".into(),
            text: "older".into(),
            notice: false,
            action: false,
            attention: false,
            meta: meta(5),
        };
        assert_eq!(
            state.insert_older_history(id, request.request, vec![older], false),
            1
        );
        assert!(first.resolve(state.chat(), selected, &[], 0).is_none());
        let second = ChannelRows::of(&state);
        let Some(LogRow::Message(line)) = second.resolve(state.chat(), selected, &[], 1) else {
            panic!("missing shifted message")
        };
        assert_eq!(line.message.text, "live");
        assert_eq!(line.above.unwrap().text, "older");
        assert!(
            second
                .resolve(state.chat(), selected, &[], usize::MAX)
                .is_none()
        );

        state.set_status(network, ConnectionStatus::Connecting);
        assert!(second.resolve(state.chat(), selected, &[], 1).is_none());
        let current = ChannelRows::of(&state);
        assert!(matches!(
            current.resolve(state.chat(), selected, &[], 0),
            Some(LogRow::Status)
        ));
        state.remove_channel(id).unwrap();
        assert!(current.resolve(state.chat(), selected, &[], 1).is_none());
    }

    #[test]
    fn server_rows_require_the_same_log_tail() {
        let id = NetworkId(1);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id,
            name: "test".into(),
            channels: vec![],
            name_rule: names::NameRule::ascii_caseless(&[]),
        }]);
        state.append_server_message(id, "one".into());
        let rows = ChannelRows::of(&state);
        let selected = Selection::Server(id);
        let resolve = |state: &AppState, row| {
            rows.resolve(state.chat(), selected, server_lines(state), row)
                .is_some()
        };
        assert!(resolve(&state, 0));
        assert!(resolve(&state, 1));
        assert!(!resolve(&state, 2));
        state.append_server_message(id, "two".into());
        assert!(!resolve(&state, 1));
    }
}
