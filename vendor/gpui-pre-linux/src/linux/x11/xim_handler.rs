use std::default::Default;
use std::collections::{HashMap, VecDeque};

use x11rb::errors::{ReplyError, ReplyOrIdError};
use x11rb::protocol::{Event, xproto};
use xim::{AHashMap, Attribute, AttributeName, Client, ClientError, ClientHandler, InputStyle};

/// What an error of the XIM client means for the connection (CayenChat #1356).
#[derive(Debug, PartialEq)]
pub enum XimFailure {
    /// One message is bad: it is dropped and the connection stays. The reason
    /// is for the log and never holds what the message carried.
    Message(String),
    /// The XIM server is gone, so there is nobody to send anything to.
    ServerGone(String),
    /// The connection cannot be used, though the server may still hear us.
    Connection(String),
}

impl XimFailure {
    pub fn of(error: &ClientError) -> Self {
        match error {
            // One message: unreadable, or the server's `XIM_ERROR` about one
            // request. The detail string of the latter is the server's text and
            // the parser's reason can quote the message, so neither is kept.
            ClientError::InvalidReply => Self::Message("invalid reply".into()),
            ClientError::ReadProtocol(_) => Self::Message("unreadable message".into()),
            ClientError::XimError {
                input_method_id,
                input_context_id,
                flag,
                code,
                ..
            } => Self::Message(format!(
                "XIM_ERROR {code:?} (im {input_method_id}, ic {input_context_id}, \
                 valid {flag:?})"
            )),
            // The window of the XIM server no longer exists.
            ClientError::NoXimServer => Self::ServerGone(error.to_string()),
            ClientError::Other(source) => {
                // An error reply to one request (such as a property atom that a
                // message named and that does not exist), or a reply that does
                // not parse, is about that message. Anything else is the X11
                // connection failing.
                let one_request = matches!(
                    source.downcast_ref::<ReplyError>(),
                    Some(ReplyError::X11Error(_))
                ) || matches!(
                    source.downcast_ref::<ReplyOrIdError>(),
                    Some(ReplyOrIdError::X11Error(_))
                ) || source.is::<x11rb::errors::ParseError>();
                if one_request {
                    Self::Message("X11 request failed".into())
                } else {
                    Self::Connection(error.to_string())
                }
            }
            // `UnsupportedTransport`, and whatever the crate adds later.
            _ => Self::Connection(error.to_string()),
        }
    }
}

/// Applies an XIM error to the client's XIM state. A bad message changes
/// nothing. A lost connection takes the XIM client and handler away, tells a
/// server that is still there to drop the input context (so that no candidate
/// window stays) without waiting for replies, and forgets the composition.
///
/// Returns whether XIM was given up; the caller then unmarks the text of the
/// focused window.
pub fn handle_xim_error<C: Client>(
    error: &ClientError,
    ximc: &mut Option<C>,
    xim_handler: &mut Option<XimHandler>,
    composing: &mut bool,
    pre_edit_text: &mut Option<String>,
) -> bool {
    let (reason, server_alive) = match XimFailure::of(error) {
        XimFailure::Message(reason) => {
            // A refused `CREATE_IC` gives the connection up; the next
            // connection can create contexts for focused fields again (#1369).
            let Some(code) = xim_handler
                .as_ref()
                .and_then(|handler| handler.refused_creation(error))
            else {
                log::warn!("Dropped an XIM message: {reason}");
                return false;
            };
            log::warn!("The XIM server refused to create the input context: {code:?}");
            ("input context refused".into(), true)
        }
        XimFailure::ServerGone(reason) => (reason, false),
        XimFailure::Connection(reason) => (reason, true),
    };
    give_up(
        &reason,
        server_alive,
        ximc,
        xim_handler,
        composing,
        pre_edit_text,
    )
}

/// Gives the connection up when the server has not answered the handshake or
/// `CREATE_IC` for `XimHandler::ANSWER_TIMEOUT` (#1369), as `handle_xim_error`
/// does for a lost connection. `now` is only asked for while an answer is
/// awaited. Returns whether XIM was given up.
pub fn give_up_stalled_xim<C: Client>(
    now: impl FnOnce() -> std::time::Instant,
    ximc: &mut Option<C>,
    xim_handler: &mut Option<XimHandler>,
    composing: &mut bool,
    pre_edit_text: &mut Option<String>,
) -> bool {
    let Some(since) = xim_handler
        .as_ref()
        .and_then(|handler| handler.waiting_since)
    else {
        return false;
    };
    if now().saturating_duration_since(since) < XimHandler::ANSWER_TIMEOUT {
        return false;
    }
    log::warn!(
        "The XIM server did not answer within {} s",
        XimHandler::ANSWER_TIMEOUT.as_secs()
    );
    give_up(
        "no answer",
        true,
        ximc,
        xim_handler,
        composing,
        pre_edit_text,
    )
}

pub(crate) fn give_up<C: Client>(
    reason: &str,
    server_alive: bool,
    ximc: &mut Option<C>,
    xim_handler: &mut Option<XimHandler>,
    composing: &mut bool,
    pre_edit_text: &mut Option<String>,
) -> bool {
    let (Some(mut client), Some(handler)) = (ximc.take(), xim_handler.take()) else {
        return false;
    };
    log::error!("Giving up XIM: {reason}");
    // The connection already failed, so a send that fails adds nothing.
    if server_alive && handler.connected {
        client.reset_ic(handler.im_id, handler.ic_id).ok();
        client.destroy_ic(handler.im_id, handler.ic_id).ok();
    }
    if server_alive {
        for context in handler.contexts.values() {
            client.destroy_ic(handler.im_id, context.ic_id).ok();
        }
    }
    // Before `XIM_CONNECT_REPLY` the client may not know the server's window.
    if server_alive && handler.server_connected {
        client.disconnect().ok();
    }
    *composing = false;
    *pre_edit_text = None;
    true
}

/// When the next attempt to connect to the XIM server is allowed (CayenChat
/// #1358). A failure is followed by waiting 1 s, then 2 s, 4 s and so on, up to
/// 60 s, before the next `FocusIn` may try again; a connection whose input
/// context was created starts over.
#[derive(Debug, Default)]
pub struct XimReconnect {
    failures: u32,
    not_before: Option<std::time::Instant>,
}

impl XimReconnect {
    pub const FIRST_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
    pub const MAX_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

    /// The wait after the given number of failures in a row (at least 1).
    pub fn interval(failures: u32) -> std::time::Duration {
        let doublings = failures.saturating_sub(1).min(16);
        (Self::FIRST_INTERVAL * 2u32.pow(doublings)).min(Self::MAX_INTERVAL)
    }

    pub fn is_due(&self, now: std::time::Instant) -> bool {
        self.not_before.is_none_or(|not_before| now >= not_before)
    }

    /// Records a failure (a connection given up, or one that could not be
    /// made) and returns how long the next attempt waits.
    pub fn failed(&mut self, now: std::time::Instant) -> std::time::Duration {
        self.failures = self.failures.saturating_add(1);
        let wait = Self::interval(self.failures);
        self.not_before = Some(now + wait);
        wait
    }

    /// The input context was created: the connection works.
    pub fn succeeded(&mut self) {
        *self = Self::default();
    }
}

/// Connects again when XIM was given up (or never connected) and the wait after
/// the last failure is over. The new connection gets a new handler and
/// creates contexts for focused fields as they are needed.
///
/// Returns whether a connection was made. It is not yet open: the handshake
/// goes on with the events, like the first one at startup.
pub fn reconnect<C>(
    retry: &mut XimReconnect,
    now: std::time::Instant,
    ximc: &mut Option<C>,
    xim_handler: &mut Option<XimHandler>,
    connect: impl FnOnce() -> Result<C, ClientError>,
) -> bool {
    if ximc.is_some() || xim_handler.is_some() || !retry.is_due(now) {
        return false;
    }
    match connect() {
        Ok(client) => {
            log::info!("Connecting to the XIM server again");
            *ximc = Some(client);
            *xim_handler = Some(XimHandler::new());
            true
        }
        Err(error) => {
            // The kind only, as in `handle_xim_error`.
            let reason = XimFailure::of(&error);
            let wait = retry.failed(now);
            log::warn!(
                "Could not connect to the XIM server ({reason:?}); next try after {} s",
                wait.as_secs()
            );
            false
        }
    }
}

pub enum XimCallbackEvent {
    XimXEvent(x11rb::protocol::Event, Option<gpui::FocusId>, bool),
    XimPreeditStart(xproto::Window, gpui::FocusId),
    XimResetIcReply(xproto::Window, Option<gpui::FocusId>),
    XimPreeditEvent(
        xproto::Window,
        Option<gpui::FocusId>,
        String,
        Option<std::ops::Range<usize>>,
        Option<std::ops::Range<usize>>,
        bool,
    ),
    XimCommitEvent(
        xproto::Window,
        Option<gpui::FocusId>,
        Option<std::ops::Range<usize>>,
        String,
    ),
}

#[derive(Default)]
struct XimInputContext {
    ic_id: u16,
    window: xproto::Window,
    focus_window: xproto::Window,
    focused: bool,
    spot: Option<xim::Point>,
    preedit_text: String,
    preedit_feedbacks: Vec<xim::Feedback>,
    edit_range: Option<std::ops::Range<usize>>,
    preserve_edit_range_for_preedit: bool,
}

pub struct XimHandler {
    pub im_id: u16,
    pub ic_id: u16,
    /// The style the input context is created with; chosen from the server's
    /// `XNQueryInputStyle` reply and kept for re-creating the context.
    pub input_style: InputStyle,
    /// The current input context exists on this connection.
    pub connected: bool,
    /// `XIM_CONNECT_REPLY` came, so the server is told `DISCONNECT` when the
    /// connection is given up.
    server_connected: bool,
    /// Since when the server owes an answer to the handshake or to
    /// `CREATE_IC`; `None` once it is ready and not creating (#1369).
    waiting_since: Option<std::time::Instant>,
    pub window: xproto::Window,
    pub last_callback_event: Option<XimCallbackEvent>,
    preedit_text: String,
    preedit_feedbacks: Vec<xim::Feedback>,
    /// The input method is open and the style is chosen, so the input context
    /// can be created once a window has the focus (`ClientWindow` needs one).
    ready: bool,
    /// `create_ic` was sent and its reply has not come yet.
    creating: bool,
    /// A window of ours has the keyboard focus.
    focused: bool,
    /// The window the server has as `FocusWindow` of the input context.
    focus_window: xproto::Window,
    spot: Option<xim::Point>,
    focus_id: Option<gpui::FocusId>,
    contexts: HashMap<gpui::FocusId, XimInputContext>,
    context_order: Vec<gpui::FocusId>,
    desired_focus: Option<(gpui::FocusId, xproto::Window, Option<xim::Point>)>,
    composing_enter_events: VecDeque<(gpui::FocusId, u32, u8)>,
    active_edit_range: Option<std::ops::Range<usize>>,
    preserve_active_edit_range_for_preedit: bool,
}

impl XimHandler {
    /// How long the server may take to answer one step of the handshake, or
    /// `CREATE_IC`, before the connection is given up and made again (#1369).
    pub const ANSWER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    /// Bound the text and per-character feedback retained for one preedit.
    pub const MAX_PREEDIT_CHARS: usize = 16_384;
    /// Bound reusable field contexts, including the currently selected one.
    pub const MAX_INPUT_CONTEXTS: usize = 8;
    const MAX_COMPOSING_ENTER_EVENTS: usize = 256;

    pub fn remember_composing_enter(
        &mut self,
        focus_id: gpui::FocusId,
        time: u32,
        detail: u8,
    ) {
        if self
            .composing_enter_events
            .contains(&(focus_id, time, detail))
        {
            return;
        }
        if self.composing_enter_events.len() == Self::MAX_COMPOSING_ENTER_EVENTS {
            self.composing_enter_events.pop_front();
        }
        self.composing_enter_events
            .push_back((focus_id, time, detail));
    }

    fn take_composing_enter(&mut self, focus_id: gpui::FocusId, time: u32, detail: u8) -> bool {
        let Some(index) = self
            .composing_enter_events
            .iter()
            .position(|event| *event == (focus_id, time, detail))
        else {
            return false;
        };
        self.composing_enter_events.remove(index);
        true
    }

    pub fn is_creating(&self) -> bool {
        self.creating
    }

    pub fn active_focus_id(&self) -> Option<gpui::FocusId> {
        self.focus_id
    }

    pub fn active_is_composing(&self) -> bool {
        !self.preedit_text.is_empty()
    }

    pub fn take_desired_focus(
        &mut self,
    ) -> Option<(gpui::FocusId, xproto::Window, Option<xim::Point>)> {
        self.desired_focus.take()
    }

    pub fn has_field(&self, focus_id: gpui::FocusId) -> bool {
        self.focus_id == Some(focus_id) || self.contexts.contains_key(&focus_id)
    }

    pub fn begin_preedit_for_field(
        &mut self,
        focus_id: gpui::FocusId,
        range: Option<std::ops::Range<usize>>,
    ) {
        if self.focus_id == Some(focus_id) {
            if self.preserve_active_edit_range_for_preedit {
                self.preserve_active_edit_range_for_preedit = false;
            } else {
                self.active_edit_range = range;
            }
        } else if let Some(context) = self.contexts.get_mut(&focus_id) {
            if context.preserve_edit_range_for_preedit {
                context.preserve_edit_range_for_preedit = false;
            } else {
                context.edit_range = range;
            }
        }
    }

    fn store_active_context(&mut self) {
        let Some(focus_id) = self.focus_id else {
            return;
        };
        if !self.connected {
            return;
        }
        let context = XimInputContext {
            ic_id: self.ic_id,
            window: self.window,
            focus_window: self.focus_window,
            focused: self.focused,
            spot: self.spot.clone(),
            preedit_text: std::mem::take(&mut self.preedit_text),
            preedit_feedbacks: std::mem::take(&mut self.preedit_feedbacks),
            edit_range: self.active_edit_range.take(),
            preserve_edit_range_for_preedit: std::mem::take(
                &mut self.preserve_active_edit_range_for_preedit,
            ),
        };
        self.context_order.retain(|id| *id != focus_id);
        self.context_order.push(focus_id);
        self.contexts.insert(focus_id, context);
    }

    fn activate_field<C: Client>(
        &mut self,
        client: &mut C,
        focus_id: gpui::FocusId,
        window: xproto::Window,
    ) {
        if self.focus_id == Some(focus_id) {
            self.window = window;
            return;
        }
        let field_is_cached = self.contexts.contains_key(&focus_id);
        self.store_active_context();
        if !field_is_cached && self.contexts.len() >= Self::MAX_INPUT_CONTEXTS {
            if let Some(evicted) = self.context_order.first().copied() {
                self.context_order.remove(0);
                if let Some(context) = self.contexts.remove(&evicted) {
                    client.destroy_ic(self.im_id, context.ic_id).ok();
                }
                self.composing_enter_events
                    .retain(|(focus_id, _, _)| *focus_id != evicted);
            }
        }
        self.focus_id = Some(focus_id);
        self.window = window;
        self.connected = false;
        self.ic_id = 0;
        self.focus_window = window;
        self.spot = None;
        self.focused = false;
        self.preedit_text.clear();
        self.preedit_feedbacks.clear();
        self.active_edit_range = None;
        self.preserve_active_edit_range_for_preedit = false;
        if let Some(context) = self.contexts.remove(&focus_id) {
            self.connected = true;
            self.ic_id = context.ic_id;
            self.window = context.window;
            self.focus_window = context.focus_window;
            self.focused = context.focused;
            self.spot = context.spot;
            self.preedit_text = context.preedit_text;
            self.preedit_feedbacks = context.preedit_feedbacks;
            self.active_edit_range = context.edit_range;
            self.preserve_active_edit_range_for_preedit = context.preserve_edit_range_for_preedit;
            self.context_order.retain(|id| *id != focus_id);
            self.context_order.push(focus_id);
        }
    }

    pub fn select_field<C: Client>(
        &mut self,
        client: &mut C,
        focus_id: gpui::FocusId,
        window: xproto::Window,
    ) {
        self.activate_field(client, focus_id, window);
    }

    pub fn focus_in_field<C: Client>(
        &mut self,
        client: &mut C,
        focus_id: gpui::FocusId,
        window: xproto::Window,
        spot: Option<xim::Point>,
    ) -> Result<(), ClientError> {
        if self.creating && self.focus_id != Some(focus_id) {
            self.desired_focus = Some((focus_id, window, spot));
            return Ok(());
        }
        if self.focus_id == Some(focus_id)
            && self.connected
            && self.focused
            && self.window == window
            && spot
                .as_ref()
                .map_or(true, |spot| self.spot.as_ref() == Some(spot))
        {
            return Ok(());
        }
        if self.focus_id != Some(focus_id) && self.connected && self.focused {
            client.unset_focus(self.im_id, self.ic_id)?;
            self.focused = false;
        }
        self.activate_field(client, focus_id, window);
        self.desired_focus = None;
        self.focus_in(client, spot)
    }

    pub fn focus_out_field<C: Client>(
        &mut self,
        client: &mut C,
        focus_id: gpui::FocusId,
        composing: bool,
    ) -> Result<(), ClientError> {
        if self.focus_id == Some(focus_id) {
            return self.focus_out(client, composing);
        }
        if let Some(context) = self.contexts.get_mut(&focus_id) {
            if context.focused {
                client.unset_focus(self.im_id, context.ic_id)?;
                context.focused = false;
            }
        }
        Ok(())
    }

    pub fn update_spot_for_focus<C: Client>(
        &mut self,
        client: &mut C,
        focus_id: Option<gpui::FocusId>,
        spot: xim::Point,
    ) -> Result<(), ClientError> {
        let (ic_id, context_window, last_spot) = if self.focus_id == focus_id && self.connected {
            (self.ic_id, self.window, &mut self.spot)
        } else if let Some(context) = focus_id.and_then(|focus_id| self.contexts.get_mut(&focus_id)) {
            (context.ic_id, context.window, &mut context.spot)
        } else {
            return Ok(());
        };
        if last_spot.as_ref() == Some(&spot) {
            return Ok(());
        }
        let attributes = client
            .build_ic_attributes()
            .push(AttributeName::FocusWindow, context_window)
            .nested_list(AttributeName::PreeditAttributes, |builder| {
                builder.push(AttributeName::SpotLocation, spot.clone());
            })
            .build();
        client.set_ic_values(self.im_id, ic_id, attributes)?;
        *last_spot = Some(spot);
        Ok(())
    }

    pub fn prepare_key_for_field<C: Client>(
        &mut self,
        client: &mut C,
        focus_id: gpui::FocusId,
        window: xproto::Window,
        edit_range: Option<std::ops::Range<usize>>,
    ) -> bool {
        self.activate_field(client, focus_id, window);
        if !self.connected {
            return false;
        }
        if self.preedit_text.is_empty() && self.active_edit_range.is_none() {
            self.active_edit_range = edit_range;
            self.preserve_active_edit_range_for_preedit = self.active_edit_range.is_some();
        }
        true
    }

    /// Made with the connection, whose handshake has just started.
    pub fn new() -> Self {
        Self {
            im_id: Default::default(),
            ic_id: Default::default(),
            input_style: InputStyle::PREEDIT_CALLBACKS,
            connected: false,
            server_connected: false,
            waiting_since: Some(std::time::Instant::now()),
            window: Default::default(),
            last_callback_event: None,
            preedit_text: String::new(),
            preedit_feedbacks: Vec::new(),
            ready: false,
            creating: false,
            focused: false,
            focus_window: Default::default(),
            focus_id: None,
            contexts: HashMap::default(),
            context_order: Vec::new(),
            desired_focus: None,
            composing_enter_events: VecDeque::default(),
            active_edit_range: None,
            preserve_active_edit_range_for_preedit: false,
            spot: None,
        }
    }

    /// The connection took a message from the server. During the handshake
    /// that answers a step, including those zed-xim takes on its own before
    /// `handle_connect` (the transport and locale selections, `XIM_XCONNECT`),
    /// so the time limit starts over. `CREATE_IC` is only answered by its reply.
    pub fn heard_from_server(&mut self) {
        if !self.ready && self.waiting_since.is_some() {
            self.waiting_since = Some(std::time::Instant::now());
        }
    }

    /// A window got the keyboard focus (`self.window` is already that window).
    /// The input context is created on the first one and reused after that:
    /// later focus changes move `FocusWindow` and send `SET_IC_FOCUS`.
    pub fn focus_in<C: Client>(
        &mut self,
        client: &mut C,
        spot: Option<xim::Point>,
    ) -> Result<(), ClientError> {
        let was_focused = self.focused;
        self.focused = true;
        if self.connected {
            let attributes = match spot {
                Some(ref spot) => Some(self.spot_ic_attributes(client, spot.clone())),
                None if self.window != self.focus_window => Some(
                    client
                        .build_ic_attributes()
                        .push(AttributeName::FocusWindow, self.window)
                        .build(),
                ),
                None => None,
            };
            if let Some(attributes) = attributes {
                client.set_ic_values(self.im_id, self.ic_id, attributes)?;
                self.focus_window = self.window;
                self.spot = spot.clone();
            }
            if was_focused {
                Ok(())
            } else {
                client.set_focus(self.im_id, self.ic_id)
            }
        } else if self.ready && !self.creating {
            // `handle_create_ic` sends `SET_IC_FOCUS` when the reply comes.
            let attributes = self.create_ic_attributes(client, spot.clone());
            self.spot = spot;
            self.create_ic(client, attributes)
        } else {
            Ok(())
        }
    }

    /// Sends the one `CREATE_IC` of this connection and waits for its reply.
    fn create_ic<C: Client>(
        &mut self,
        client: &mut C,
        attributes: Vec<Attribute>,
    ) -> Result<(), ClientError> {
        client.create_ic(self.im_id, attributes)?;
        self.creating = true;
        self.waiting_since = Some(std::time::Instant::now());
        self.focus_window = self.window;
        Ok(())
    }

    /// The error code when `error` refuses the `CREATE_IC` being waited for:
    /// it names this input method and no input context (#1369).
    fn refused_creation(&self, error: &ClientError) -> Option<xim::ErrorCode> {
        match error {
            ClientError::XimError {
                input_method_id,
                flag,
                code,
                ..
            } if self.creating
                && flag.contains(xim::ErrorFlag::INPUT_METHOD_ID_VALID)
                && !flag.contains(xim::ErrorFlag::INPUT_CONTEXT_ID_VALID)
                && *input_method_id == self.im_id =>
            {
                Some(*code)
            }
            _ => None,
        }
    }

    /// The keyboard focus left our windows: `RESET_IC` when a composition is
    /// going on (so that no preedit or candidate window stays), then
    /// `UNSET_IC_FOCUS`. The input context stays.
    pub fn focus_out<C: Client>(
        &mut self,
        client: &mut C,
        composing: bool,
    ) -> Result<(), ClientError> {
        self.focused = false;
        if !self.connected {
            return Ok(());
        }
        if composing {
            client.reset_ic(self.im_id, self.ic_id)?;
        }
        client.unset_focus(self.im_id, self.ic_id)
    }

    /// Replace the input context after preserving a visible composition in
    /// its text field. Destroying the old context prevents its delayed commit
    /// from reaching the next edit in that field; the XIM connection stays up.
    pub fn recreate_input_context<C: Client>(
        &mut self,
        client: &mut C,
        spot: Option<xim::Point>,
    ) -> Result<(), ClientError> {
        if !self.connected {
            return Ok(());
        }
        client.destroy_ic(self.im_id, self.ic_id)?;
        if let Some(focus_id) = self.focus_id {
            self.composing_enter_events
                .retain(|(event_focus_id, _, _)| *event_focus_id != focus_id);
        }
        self.connected = false;
        self.preedit_text.clear();
        self.preedit_feedbacks.clear();
        self.active_edit_range = None;
        self.preserve_active_edit_range_for_preedit = false;
        let attributes = self.create_ic_attributes(client, spot);
        self.create_ic(client, attributes)
    }

    /// Attributes for `create_ic`, optionally with the preedit spot.
    pub fn create_ic_attributes<C: Client>(
        &self,
        client: &C,
        spot: Option<xim::Point>,
    ) -> Vec<Attribute> {
        let mut builder = client
            .build_ic_attributes()
            .push(AttributeName::InputStyle, self.input_style)
            .push(AttributeName::ClientWindow, self.window)
            .push(AttributeName::FocusWindow, self.window);
        if let Some(spot) = spot {
            builder = builder.nested_list(AttributeName::PreeditAttributes, |b| {
                b.push(AttributeName::SpotLocation, spot);
            });
        }
        builder.build()
    }

    /// Attributes for `set_ic_values`. `InputStyle` and `ClientWindow` are
    /// creation-time only, so servers reject or ignore them here (issue #227).
    pub fn spot_ic_attributes<C: Client>(&self, client: &C, spot: xim::Point) -> Vec<Attribute> {
        client
            .build_ic_attributes()
            .push(AttributeName::FocusWindow, self.window)
            .nested_list(AttributeName::PreeditAttributes, |b| {
                b.push(AttributeName::SpotLocation, spot);
            })
            .build()
    }
}

impl<C: Client<XEvent = xproto::KeyPressEvent>> ClientHandler<C> for XimHandler {
    fn handle_connect(&mut self, client: &mut C) -> Result<(), ClientError> {
        self.server_connected = true;
        self.waiting_since = Some(std::time::Instant::now());
        client.open("C")
    }

    fn handle_open(&mut self, client: &mut C, input_method_id: u16) -> Result<(), ClientError> {
        self.im_id = input_method_id;
        self.waiting_since = Some(std::time::Instant::now());
        client.get_im_values(input_method_id, &[AttributeName::QueryInputStyle])
    }

    fn handle_get_im_values(
        &mut self,
        client: &mut C,
        _input_method_id: u16,
        attributes: AHashMap<AttributeName, Vec<u8>>,
    ) -> Result<(), ClientError> {
        self.input_style = xim::choose_input_style(
            attributes
                .get(&AttributeName::QueryInputStyle)
                .map(Vec::as_slice),
        );
        // A field's input context is created when it has focus (`focus_in`),
        // or now if one already has.
        self.ready = true;
        self.waiting_since = None;
        if self.focused {
            let ic_attributes = self.create_ic_attributes(client, None);
            self.create_ic(client, ic_attributes)?;
        }
        Ok(())
    }

    fn handle_create_ic(
        &mut self,
        client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
    ) -> Result<(), ClientError> {
        self.connected = true;
        self.creating = false;
        self.waiting_since = None;
        self.ic_id = input_context_id;
        // `focus_window` is the window the request was made with; the focus
        // may have moved to another window while waiting for the reply.
        if self.focused {
            if self.window != self.focus_window {
                let attributes = client
                    .build_ic_attributes()
                    .push(AttributeName::FocusWindow, self.window)
                    .build();
                client.set_ic_values(self.im_id, input_context_id, attributes)?;
                self.focus_window = self.window;
            }
            client.set_focus(self.im_id, input_context_id)?;
        }
        Ok(())
    }

    fn handle_commit(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
        text: &str,
    ) -> Result<(), ClientError> {
        let event = if self.connected && input_context_id == self.ic_id {
            self.preedit_text.clear();
            self.preedit_feedbacks.clear();
            self.preserve_active_edit_range_for_preedit = false;
            Some(XimCallbackEvent::XimCommitEvent(
                self.window,
                self.focus_id,
                self.active_edit_range.take(),
                String::from(text),
            ))
        } else {
            self.contexts
                .iter_mut()
                .find(|(_, context)| context.ic_id == input_context_id)
                .map(|(focus_id, context)| {
                    context.preedit_text.clear();
                    context.preedit_feedbacks.clear();
                    context.preserve_edit_range_for_preedit = false;
                    XimCallbackEvent::XimCommitEvent(
                        context.window,
                        Some(*focus_id),
                        context.edit_range.take(),
                        String::from(text),
                    )
                })
        };
        self.last_callback_event = event;
        Ok(())
    }

    fn handle_forward_event(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
        _flag: xim::ForwardEventFlag,
        xev: C::XEvent,
    ) -> Result<(), ClientError> {
        if !self.connected || input_context_id != self.ic_id {
            if let Some(focus_id) = self
                .contexts
                .iter()
                .find(|(_, context)| context.ic_id == input_context_id)
                .map(|(focus_id, _)| *focus_id)
            {
                match xev.response_type {
                    x11rb::protocol::xproto::KEY_PRESS_EVENT => {
                        let suppress_action =
                            self.take_composing_enter(focus_id, xev.time, xev.detail);
                        self.last_callback_event = Some(XimCallbackEvent::XimXEvent(
                            Event::KeyPress(xev),
                            Some(focus_id),
                            suppress_action,
                        ));
                    }
                    x11rb::protocol::xproto::KEY_RELEASE_EVENT => {
                        self.last_callback_event = Some(XimCallbackEvent::XimXEvent(
                            Event::KeyRelease(xev),
                            Some(focus_id),
                            false,
                        ));
                    }
                    _ => {}
                }
            }
            return Ok(());
        }
        match xev.response_type {
            x11rb::protocol::xproto::KEY_PRESS_EVENT => {
                let suppress_action = self.focus_id.is_some_and(|focus_id| {
                    self.take_composing_enter(focus_id, xev.time, xev.detail)
                });
                self.last_callback_event = Some(XimCallbackEvent::XimXEvent(
                    Event::KeyPress(xev),
                    self.focus_id,
                    suppress_action,
                ));
            }
            x11rb::protocol::xproto::KEY_RELEASE_EVENT => {
                self.last_callback_event = Some(XimCallbackEvent::XimXEvent(
                    Event::KeyRelease(xev),
                    self.focus_id,
                    false,
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_close(&mut self, client: &mut C, _input_method_id: u16) -> Result<(), ClientError> {
        client.disconnect()
    }

    fn handle_preedit_draw(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
        _caret: i32,
        chg_first: i32,
        chg_len: i32,
        status: xim::PreeditDrawStatus,
        preedit_string: &str,
        feedbacks: Vec<xim::Feedback>,
    ) -> Result<(), ClientError> {
        let event = if self.connected && input_context_id == self.ic_id {
            if !apply_preedit_draw(
                &mut self.preedit_text,
                &mut self.preedit_feedbacks,
                chg_first,
                chg_len,
                status,
                preedit_string,
                feedbacks,
            ) {
                return Ok(());
            }
            self.active_edit_range = range_for_preedit(
                self.active_edit_range.take(),
                &self.preedit_text,
            );
            Some(XimCallbackEvent::XimPreeditEvent(
                self.window,
                self.focus_id,
                self.preedit_text.clone(),
                self.active_edit_range.clone(),
                selected_feedback_range(&self.preedit_feedbacks),
                false,
            ))
        } else {
            self.contexts
                .iter_mut()
                .find(|(_, context)| context.ic_id == input_context_id)
                .and_then(|(focus_id, context)| {
                    apply_preedit_draw(
                        &mut context.preedit_text,
                        &mut context.preedit_feedbacks,
                        chg_first,
                        chg_len,
                        status,
                        preedit_string,
                        feedbacks,
                    )
                    .then(|| {
                        context.edit_range =
                            range_for_preedit(context.edit_range.take(), &context.preedit_text);
                        XimCallbackEvent::XimPreeditEvent(
                            context.window,
                            Some(*focus_id),
                            context.preedit_text.clone(),
                            context.edit_range.clone(),
                            selected_feedback_range(&context.preedit_feedbacks),
                            false,
                        )
                    })
                })
        };
        self.last_callback_event = event;
        Ok(())
    }

    fn handle_preedit_start(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
    ) -> Result<(), ClientError> {
        if self.connected && input_context_id == self.ic_id {
            self.preedit_text.clear();
            self.preedit_feedbacks.clear();
            if let Some(focus_id) = self.focus_id {
                self.last_callback_event =
                    Some(XimCallbackEvent::XimPreeditStart(self.window, focus_id));
            }
        } else if let Some((focus_id, context)) = self
            .contexts
            .iter_mut()
            .find(|(_, context)| context.ic_id == input_context_id)
        {
            context.preedit_text.clear();
            context.preedit_feedbacks.clear();
            self.last_callback_event = Some(XimCallbackEvent::XimPreeditStart(
                context.window,
                *focus_id,
            ));
        }
        Ok(())
    }

    fn handle_preedit_done(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
    ) -> Result<(), ClientError> {
        let event = if self.connected && input_context_id == self.ic_id {
            self.preedit_text.clear();
            self.preedit_feedbacks.clear();
            let range = self.active_edit_range.take().map(|range| range.start..range.start);
            self.active_edit_range = range.clone();
            Some(XimCallbackEvent::XimPreeditEvent(
                self.window,
                self.focus_id,
                String::new(),
                range,
                None,
                true,
            ))
        } else {
            self.contexts
                .iter_mut()
                .find(|(_, context)| context.ic_id == input_context_id)
                .map(|(focus_id, context)| {
                    context.preedit_text.clear();
                    context.preedit_feedbacks.clear();
                    let range = context.edit_range.take().map(|range| range.start..range.start);
                    context.edit_range = range.clone();
                    XimCallbackEvent::XimPreeditEvent(
                        context.window,
                        Some(*focus_id),
                        String::new(),
                        range,
                        None,
                        true,
                    )
                })
        };
        self.last_callback_event = event;
        Ok(())
    }

    fn handle_reset_ic(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
        _preedit_text: &str,
    ) -> Result<(), ClientError> {
        let event = if self.connected && input_context_id == self.ic_id {
            self.preedit_text.clear();
            self.preedit_feedbacks.clear();
            Some(XimCallbackEvent::XimResetIcReply(self.window, self.focus_id))
        } else {
            self.contexts
                .iter_mut()
                .find(|(_, context)| context.ic_id == input_context_id)
                .map(|(focus_id, context)| {
                    context.preedit_text.clear();
                    context.preedit_feedbacks.clear();
                    XimCallbackEvent::XimResetIcReply(context.window, Some(*focus_id))
                })
        };
        self.last_callback_event = event;
        Ok(())
    }
}

fn apply_preedit_draw(
    text: &mut String,
    feedbacks: &mut Vec<xim::Feedback>,
    chg_first: i32,
    chg_len: i32,
    status: xim::PreeditDrawStatus,
    replacement: &str,
    replacement_feedbacks: Vec<xim::Feedback>,
) -> bool {
    let no_string = status.contains(xim::PreeditDrawStatus::NO_STRING);
    let no_feedback = status.contains(xim::PreeditDrawStatus::NO_FEEDBACK);
    let attributes_only = no_string && !no_feedback;
    if chg_first < 0 || (chg_len < 0 && !attributes_only) {
        return false;
    }
    let start = chg_first as usize;
    let chars: Vec<_> = text
        .char_indices()
        .map(|(byte, _)| byte)
        .chain([text.len()])
        .collect();
    let Some(&byte_start) = chars.get(start) else {
        return false;
    };
    let old_len = if attributes_only { 0 } else { chg_len as usize };
    let Some(&byte_end) = chars.get(start.saturating_add(old_len)) else {
        return false;
    };
    if !no_string && !no_feedback && replacement_feedbacks.len() != replacement.chars().count() {
        return false;
    }
    let inserted_len = if no_string {
        if no_feedback {
            0
        } else {
            replacement_feedbacks.len()
        }
    } else {
        replacement.chars().count()
    };
    let current_len = chars.len() - 1;
    let removed_len = if no_string && !no_feedback {
        inserted_len
    } else {
        old_len
    };
    if start
        .checked_add(removed_len)
        .is_none_or(|end| end > current_len)
    {
        return false;
    }
    let next_len = current_len - removed_len + inserted_len;
    if next_len > XimHandler::MAX_PREEDIT_CHARS
        || (no_string && no_feedback && !replacement_feedbacks.is_empty())
    {
        return false;
    }
    if !no_string {
        text.replace_range(byte_start..byte_end, replacement);
        feedbacks.splice(
            start..start + old_len,
            std::iter::repeat(xim::Feedback::empty()).take(inserted_len),
        );
        if !no_feedback {
            feedbacks.splice(start..start + inserted_len, replacement_feedbacks);
        }
    } else if no_feedback {
        text.replace_range(byte_start..byte_end, "");
        feedbacks.splice(start..start + old_len, std::iter::empty());
    } else {
        let Some(end) = start
            .checked_add(inserted_len)
            .filter(|&end| end <= feedbacks.len())
        else {
            return false;
        };
        feedbacks.splice(start..end, replacement_feedbacks);
    }
    if feedbacks.len() != text.chars().count() {
        feedbacks.resize(text.chars().count(), xim::Feedback::empty());
    }
    true
}

fn range_for_preedit(
    range: Option<std::ops::Range<usize>>,
    text: &str,
) -> Option<std::ops::Range<usize>> {
    range.map(|range| range.start..range.start + text.encode_utf16().count())
}

fn selected_feedback_range(feedbacks: &[xim::Feedback]) -> Option<std::ops::Range<usize>> {
    let is_selected = |feedback: &xim::Feedback| {
        feedback.intersects(xim::Feedback::REVERSE | xim::Feedback::PRIMARY | xim::Feedback::TERTIARY)
    };
    let start = feedbacks.iter().position(is_selected)?;
    let end = start
        + feedbacks[start..]
            .iter()
            .take_while(|feedback| is_selected(feedback))
            .count();
    Some(start..end)
}

#[cfg(test)]
mod preedit_tests {
    use super::*;

    #[test]
    fn preedit_edit_range_tracks_visible_utf16_length() {
        assert_eq!(range_for_preedit(Some(3..7), "A😀"), Some(3..6));
        assert_eq!(range_for_preedit(Some(3..6), ""), Some(3..3));
    }

    #[test]
    fn preedit_draw_updates_text_and_feedback_ranges_in_characters() {
        let mut text = String::from("日本語入力");
        let mut feedbacks = vec![xim::Feedback::UNDERLINE; 5];
        apply_preedit_draw(
            &mut text,
            &mut feedbacks,
            2,
            1,
            xim::PreeditDrawStatus::empty(),
            "漢字",
            vec![xim::Feedback::REVERSE; 2],
        );
        assert_eq!(text, "日本漢字入力");
        assert_eq!(selected_feedback_range(&feedbacks), Some(2..4));

        apply_preedit_draw(
            &mut text,
            &mut feedbacks,
            0,
            4,
            xim::PreeditDrawStatus::NO_STRING,
            "",
            vec![xim::Feedback::REVERSE; 2]
                .into_iter()
                .chain([xim::Feedback::UNDERLINE; 2])
                .collect(),
        );
        assert_eq!(text, "日本漢字入力");
        assert_eq!(selected_feedback_range(&feedbacks), Some(0..2));

        apply_preedit_draw(
            &mut text,
            &mut feedbacks,
            0,
            3,
            xim::PreeditDrawStatus::NO_STRING,
            "",
            vec![xim::Feedback::REVERSE; 3],
        );
        assert_eq!(text, "日本漢字入力");
        assert_eq!(selected_feedback_range(&feedbacks), Some(0..3));
    }

    #[test]
    fn malformed_preedit_range_does_not_change_composition() {
        let mut text = String::from("かな");
        let mut feedbacks = vec![xim::Feedback::REVERSE; 2];
        apply_preedit_draw(
            &mut text,
            &mut feedbacks,
            8,
            1,
            xim::PreeditDrawStatus::empty(),
            "あ",
            vec![xim::Feedback::UNDERLINE],
        );
        assert_eq!(text, "かな");
        assert_eq!(selected_feedback_range(&feedbacks), Some(0..2));
    }

    #[test]
    fn feedback_only_draw_uses_feedback_length_and_deletes_exactly_that_range() {
        let mut text = String::from("日本語入力");
        let mut feedbacks = vec![xim::Feedback::UNDERLINE; 5];
        assert!(apply_preedit_draw(
            &mut text,
            &mut feedbacks,
            2,
            0,
            xim::PreeditDrawStatus::NO_STRING,
            "",
            vec![xim::Feedback::REVERSE; 2],
        ));
        assert_eq!(text, "日本語入力");
        assert_eq!(selected_feedback_range(&feedbacks), Some(2..4));

        assert!(apply_preedit_draw(
            &mut text,
            &mut feedbacks,
            1,
            2,
            xim::PreeditDrawStatus::NO_STRING | xim::PreeditDrawStatus::NO_FEEDBACK,
            "",
            vec![],
        ));
        assert_eq!(text, "日入力");
        assert_eq!(feedbacks.len(), 3);
    }

    #[test]
    fn oversized_or_malformed_draw_does_not_change_or_emit_preedit() {
        let mut text = String::from("かな");
        let mut feedbacks = vec![xim::Feedback::REVERSE; 2];
        let replacement = "あ".repeat(XimHandler::MAX_PREEDIT_CHARS + 1);
        assert!(!apply_preedit_draw(
            &mut text,
            &mut feedbacks,
            0,
            2,
            xim::PreeditDrawStatus::empty(),
            &replacement,
            vec![xim::Feedback::UNDERLINE; replacement.chars().count()],
        ));
        assert_eq!(text, "かな");
        assert_eq!(feedbacks.len(), 2);
        assert!(!apply_preedit_draw(
            &mut text,
            &mut feedbacks,
            0,
            0,
            xim::PreeditDrawStatus::empty(),
            "あ",
            vec![],
        ));
        assert_eq!(text, "かな");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xim::ClientCore;

    /// A client that only knows the input context attribute ids; the tests
    /// look at which attributes the handler asks for.
    struct IdsOnly(AHashMap<AttributeName, u16>);

    /// A client that records the requests it is asked to send.
    #[derive(Default)]
    struct Recording {
        ids: AHashMap<AttributeName, u16>,
        sent: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
        /// Sending fails while set.
        broken: bool,
    }

    impl ClientCore for Recording {
        type XEvent = xproto::KeyPressEvent;

        fn set_attrs(&mut self, _ic_attrs: Vec<xim::Attr>, _im_attrs: Vec<xim::Attr>) {}
        fn ic_attributes(&self) -> &AHashMap<AttributeName, u16> {
            &self.ids
        }
        fn im_attributes(&self) -> &AHashMap<AttributeName, u16> {
            &self.ids
        }
        fn serialize_event(&self, _xev: &Self::XEvent) -> xim::XEvent {
            unreachable!()
        }
        fn deserialize_event(&self, _xev: &xim::XEvent) -> Self::XEvent {
            unreachable!()
        }
        fn send_req(&mut self, req: xim::Request) -> Result<(), ClientError> {
            if self.broken {
                return Err(ClientError::InvalidReply);
            }
            self.sent.borrow_mut().push(req.name());
            Ok(())
        }
    }

    /// The XIM state of a client in the middle of a composition.
    struct Composing {
        ximc: Option<Recording>,
        handler: Option<XimHandler>,
        composing: bool,
        pre_edit_text: Option<String>,
        sent: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
    }

    impl Composing {
        fn new(connected: bool) -> Self {
            let client = Recording::default();
            let sent = client.sent.clone();
            let mut handler = XimHandler::new();
            handler.connected = connected;
            handler.server_connected = connected;
            Self {
                ximc: Some(client),
                handler: Some(handler),
                composing: true,
                pre_edit_text: Some("a".into()),
                sent,
            }
        }

        fn fail(&mut self, error: ClientError) -> bool {
            handle_xim_error(
                &error,
                &mut self.ximc,
                &mut self.handler,
                &mut self.composing,
                &mut self.pre_edit_text,
            )
        }

        fn assert_given_up(&self) {
            assert!(self.ximc.is_none());
            assert!(self.handler.is_none());
            assert!(!self.composing);
            assert_eq!(self.pre_edit_text, None);
        }
    }

    fn x11_error() -> x11rb::x11_utils::X11Error {
        x11rb::x11_utils::X11Error {
            error_kind: x11rb::protocol::ErrorKind::Atom,
            error_code: 5,
            sequence: 0,
            bad_value: 0,
            minor_opcode: 0,
            major_opcode: 20,
            extension_name: None,
            request_name: None,
        }
    }

    /// A handler whose input method is open, driven like the event loop does.
    fn ready_handler(client: &mut Recording) -> XimHandler {
        let mut handler = XimHandler::new();
        handshake(&mut handler, client);
        handler
    }

    /// The server's answers to the handshake: connect, open (IM 1), styles.
    fn handshake(handler: &mut XimHandler, client: &mut Recording) {
        ClientHandler::<Recording>::handle_connect(handler, client).unwrap();
        ClientHandler::<Recording>::handle_open(handler, client, 1).unwrap();
        ClientHandler::<Recording>::handle_get_im_values(handler, client, 1, AHashMap::default())
            .unwrap();
        assert!(handler.ready);
    }

    fn created(handler: &mut XimHandler, client: &mut Recording, ic: u16) {
        ClientHandler::<Recording>::handle_create_ic(handler, client, 1, ic).unwrap();
    }

    /// The server's `XIM_ERROR`; the detail stands for text it must not log.
    fn xim_error(im: u16, ic: u16, flag: xim::ErrorFlag) -> ClientError {
        ClientError::XimError {
            input_method_id: im,
            input_context_id: ic,
            flag,
            code: xim::ErrorCode::BadStyle,
            detail: "typed".into(),
        }
    }

    /// Whether the connection was given up as stalled, `after` from now.
    fn stalled_after(
        after: std::time::Duration,
        ximc: &mut Option<Recording>,
        handler: &mut Option<XimHandler>,
    ) -> bool {
        let (mut composing, mut text) = (false, None);
        give_up_stalled_xim(
            || std::time::Instant::now() + after,
            ximc,
            handler,
            &mut composing,
            &mut text,
        )
    }

    const BEFORE: std::time::Duration = std::time::Duration::from_secs(4);

    #[test]
    fn a_handshake_without_answer_is_given_up_after_the_time_limit() {
        // No answer to the start of the handshake: nothing can be sent yet.
        let client = Recording::default();
        let sent = client.sent.clone();
        let (mut ximc, mut handler) = (Some(client), Some(XimHandler::new()));
        assert!(!stalled_after(BEFORE, &mut ximc, &mut handler));
        assert!(stalled_after(XimHandler::ANSWER_TIMEOUT, &mut ximc, &mut handler));
        assert!(ximc.is_none() && handler.is_none());
        assert!(sent.borrow().is_empty());

        // Connected, but `XIM_OPEN` is not answered: disconnect.
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut open = XimHandler::new();
        ClientHandler::<Recording>::handle_connect(&mut open, &mut client).unwrap();
        let (mut ximc, mut handler) = (Some(client), Some(open));
        assert!(!stalled_after(BEFORE, &mut ximc, &mut handler));
        assert!(stalled_after(XimHandler::ANSWER_TIMEOUT, &mut ximc, &mut handler));
        assert_eq!(*sent.borrow(), ["Open", "Disconnect"]);
    }

    #[test]
    fn answers_in_time_create_the_context_and_end_the_time_limit() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = XimHandler::new();
        handshake(&mut handler, &mut client);
        // Ready and nobody focused: nothing is awaited.
        let (mut ximc, mut held) = (Some(client), Some(handler));
        assert!(!stalled_after(XimHandler::ANSWER_TIMEOUT * 100, &mut ximc, &mut held));
        let (mut client, mut handler) = (ximc.unwrap(), held.unwrap());

        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        let (mut ximc, mut held) = (Some(client), Some(handler));
        assert!(!stalled_after(BEFORE, &mut ximc, &mut held));
        let (mut client, mut handler) = (ximc.unwrap(), held.unwrap());
        created(&mut handler, &mut client, 7);
        assert!(handler.connected);
        assert_eq!(
            *sent.borrow(),
            ["Open", "GetImValues", "CreateIc", "SetIcFocus"]
        );
        let (mut ximc, mut held) = (Some(client), Some(handler));
        assert!(!stalled_after(XimHandler::ANSWER_TIMEOUT * 100, &mut ximc, &mut held));
        assert!(ximc.is_some() && held.is_some());
    }

    #[test]
    fn any_message_of_the_handshake_restarts_the_time_limit_but_not_of_the_creation() {
        let long_ago = |handler: &mut XimHandler| {
            handler.waiting_since = std::time::Instant::now()
                .checked_sub(XimHandler::ANSWER_TIMEOUT * 2)
                .or(handler.waiting_since);
        };
        // A step zed-xim answers on its own, before `handle_connect`.
        let mut handshaking = XimHandler::new();
        long_ago(&mut handshaking);
        handshaking.heard_from_server();
        let (mut ximc, mut held) = (Some(Recording::default()), Some(handshaking));
        assert!(!stalled_after(BEFORE, &mut ximc, &mut held));

        // While creating, another message is no answer to `CREATE_IC`.
        let (mut ximc, mut handler, _) = creating();
        long_ago(handler.as_mut().unwrap());
        handler.as_mut().unwrap().heard_from_server();
        assert!(stalled_after(std::time::Duration::ZERO, &mut ximc, &mut handler));

        // Nothing awaited stays so.
        let mut client = Recording::default();
        let mut ready = ready_handler(&mut client);
        ready.heard_from_server();
        assert!(ready.waiting_since.is_none());
    }

    /// A focused handler that sent `CREATE_IC` and waits for the reply.
    fn creating() -> (Option<Recording>, Option<XimHandler>, SentLog) {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        sent.borrow_mut().clear();
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        assert_eq!(*sent.borrow(), ["CreateIc"]);
        (Some(client), Some(handler), sent)
    }

    type SentLog = std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>;

    /// After giving up, the wait of #1358 passes and a new connection makes
    /// a field context when it next receives focus.
    fn reconnects_with_a_new_field_context(
        ximc: &mut Option<Recording>,
        handler: &mut Option<XimHandler>,
    ) {
        use std::time::{Duration, Instant};
        let mut retry = XimReconnect::default();
        let now = Instant::now();
        // What `X11Client::xim_given_up` does.
        assert_eq!(retry.failed(now), XimReconnect::FIRST_INTERVAL);
        assert!(!reconnect(&mut retry, now, ximc, handler, || -> Result<Recording, _> {
            panic!("connected during the wait")
        }));
        let client = Recording::default();
        let sent = client.sent.clone();
        assert!(reconnect(&mut retry, now + Duration::from_secs(1), ximc, handler, || Ok(client)));
        let (mut client, mut handler) = (ximc.take().unwrap(), handler.take().unwrap());
        handshake(&mut handler, &mut client);
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        created(&mut handler, &mut client, 2);
        assert_eq!(sent.borrow().iter().filter(|r| **r == "CreateIc").count(), 1);
    }

    #[test]
    fn a_creation_without_reply_is_given_up_and_connected_again() {
        let (mut ximc, mut handler, sent) = creating();
        assert!(!stalled_after(BEFORE, &mut ximc, &mut handler));
        assert!(stalled_after(XimHandler::ANSWER_TIMEOUT, &mut ximc, &mut handler));
        assert!(ximc.is_none() && handler.is_none());
        // No second `CREATE_IC` on this connection, and it is let go.
        assert_eq!(*sent.borrow(), ["CreateIc", "Disconnect"]);
        reconnects_with_a_new_field_context(&mut ximc, &mut handler);
    }

    #[test]
    fn a_refused_creation_is_given_up_at_once_and_connected_again() {
        let (mut ximc, mut handler, sent) = creating();
        let (mut composing, mut text) = (false, None);
        assert!(handle_xim_error(
            &xim_error(1, 0, xim::ErrorFlag::INPUT_METHOD_ID_VALID),
            &mut ximc,
            &mut handler,
            &mut composing,
            &mut text,
        ));
        assert!(ximc.is_none() && handler.is_none());
        assert_eq!(*sent.borrow(), ["CreateIc", "Disconnect"]);
        reconnects_with_a_new_field_context(&mut ximc, &mut handler);
    }

    #[test]
    fn the_input_context_is_created_once_and_reused_across_focus_changes() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        sent.borrow_mut().clear();

        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        // Focus again before the reply: no second context.
        handler.focus_in(&mut client, None).unwrap();
        assert_eq!(*sent.borrow(), ["CreateIc"]);
        created(&mut handler, &mut client, 7);
        assert_eq!(*sent.borrow(), ["CreateIc", "SetIcFocus"]);
        sent.borrow_mut().clear();
        handler.focus_in(&mut client, None).unwrap();
        assert!(sent.borrow().is_empty());

        for _ in 0..3 {
            sent.borrow_mut().clear();
            handler.focus_out(&mut client, false).unwrap();
            handler.focus_in(&mut client, None).unwrap();
            assert_eq!(*sent.borrow(), ["UnsetIcFocus", "SetIcFocus"]);
            assert_eq!(handler.ic_id, 7);
        }
    }

    #[test]
    fn replacing_a_composing_context_ignores_callbacks_from_the_old_context() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        created(&mut handler, &mut client, 7);
        sent.borrow_mut().clear();

        handler.recreate_input_context(&mut client, None).unwrap();
        assert!(!handler.connected);
        assert_eq!(*sent.borrow(), ["DestroyIc", "CreateIc"]);

        created(&mut handler, &mut client, 8);
        ClientHandler::<Recording>::handle_commit(&mut handler, &mut client, 1, 7, "stale")
            .unwrap();
        assert!(handler.last_callback_event.is_none());
        ClientHandler::<Recording>::handle_commit(&mut handler, &mut client, 1, 8, "fresh")
            .unwrap();
        assert!(matches!(
            handler.last_callback_event,
            Some(XimCallbackEvent::XimCommitEvent(10, None, None, ref text)) if text == "fresh"
        ));
    }

    #[test]
    fn reset_reply_and_preedit_done_keep_the_originating_field_until_commit() {
        let mut handler = XimHandler::new();
        let focus_id = gpui::FocusId::default();
        handler.contexts.insert(
            focus_id,
            XimInputContext {
                ic_id: 8,
                window: 11,
                edit_range: Some(4..8),
                ..XimInputContext::default()
            },
        );

        ClientHandler::<Recording>::handle_preedit_start(
            &mut handler,
            &mut Recording::default(),
            1,
            8,
        )
        .unwrap();
        assert!(matches!(
            handler.last_callback_event.take(),
            Some(XimCallbackEvent::XimPreeditStart(11, id)) if id == focus_id
        ));
        handler.begin_preedit_for_field(focus_id, Some(4..8));
        assert_eq!(handler.contexts[&focus_id].edit_range, Some(4..8));

        ClientHandler::<Recording>::handle_reset_ic(
            &mut handler,
            &mut Recording::default(),
            1,
            8,
            "",
        )
        .unwrap();
        assert!(matches!(
            handler.last_callback_event.take(),
            Some(XimCallbackEvent::XimResetIcReply(11, Some(id))) if id == focus_id
        ));

        ClientHandler::<Recording>::handle_preedit_done(
            &mut handler,
            &mut Recording::default(),
            1,
            8,
        )
        .unwrap();
        assert!(matches!(
            handler.last_callback_event.take(),
            Some(XimCallbackEvent::XimPreeditEvent(11, Some(id), _, Some(ref range), _, true))
                if id == focus_id && range == &(4..4)
        ));
        assert_eq!(handler.contexts[&focus_id].edit_range, Some(4..4));

        ClientHandler::<Recording>::handle_commit(
            &mut handler,
            &mut Recording::default(),
            1,
            8,
            "あ",
        )
        .unwrap();
        assert!(matches!(
            handler.last_callback_event,
            Some(XimCallbackEvent::XimCommitEvent(11, Some(id), Some(ref range), ref text))
                if id == focus_id && range == &(4..4) && text == "あ"
        ));
        assert_eq!(handler.contexts[&focus_id].edit_range, None);
    }

    #[test]
    fn queued_edit_range_survives_a_later_selection_until_preedit_start() {
        let focus_id = gpui::FocusId::default();
        let mut handler = XimHandler::new();
        handler.contexts.insert(
            focus_id,
            XimInputContext {
                ic_id: 8,
                window: 11,
                edit_range: Some(12..12),
                preserve_edit_range_for_preedit: true,
                ..XimInputContext::default()
            },
        );

        handler.begin_preedit_for_field(focus_id, Some(0..4));
        assert_eq!(handler.contexts[&focus_id].edit_range, Some(12..12));
        assert!(!handler.contexts[&focus_id].preserve_edit_range_for_preedit);

        handler.begin_preedit_for_field(focus_id, Some(0..4));
        assert_eq!(handler.contexts[&focus_id].edit_range, Some(0..4));
    }

    #[test]
    fn commit_before_preedit_done_consumes_only_the_current_edit_range() {
        let mut handler = XimHandler::new();
        handler.focus_id = Some(gpui::FocusId::default());
        handler.ic_id = 8;
        handler.window = 11;
        handler.connected = true;
        handler.active_edit_range = Some(4..8);

        ClientHandler::<Recording>::handle_commit(
            &mut handler,
            &mut Recording::default(),
            1,
            8,
            "あ",
        )
        .unwrap();
        assert!(matches!(
            handler.last_callback_event.take(),
            Some(XimCallbackEvent::XimCommitEvent(11, Some(_), Some(ref range), ref text))
                if range == &(4..8) && text == "あ"
        ));
        assert_eq!(handler.active_edit_range, None);

        ClientHandler::<Recording>::handle_preedit_done(
            &mut handler,
            &mut Recording::default(),
            1,
            8,
        )
        .unwrap();
        assert!(matches!(
            handler.last_callback_event,
            Some(XimCallbackEvent::XimPreeditEvent(_, _, _, _, _, true))
        ));
        assert_eq!(handler.active_edit_range, None);
    }

    #[test]
    fn preedit_done_collapses_the_temporary_range_for_a_later_commit() {
        let mut handler = XimHandler::new();
        handler.focus_id = Some(gpui::FocusId::default());
        handler.ic_id = 8;
        handler.window = 11;
        handler.connected = true;
        handler.active_edit_range = Some(4..8);

        ClientHandler::<Recording>::handle_preedit_done(
            &mut handler,
            &mut Recording::default(),
            1,
            8,
        )
        .unwrap();
        assert!(matches!(
            handler.last_callback_event.take(),
            Some(XimCallbackEvent::XimPreeditEvent(11, Some(_), _, Some(ref range), _, true))
                if range == &(4..4)
        ));
        assert_eq!(handler.active_edit_range, Some(4..4));

        ClientHandler::<Recording>::handle_commit(
            &mut handler,
            &mut Recording::default(),
            1,
            8,
            "あ",
        )
        .unwrap();
        assert!(matches!(
            handler.last_callback_event,
            Some(XimCallbackEvent::XimCommitEvent(11, Some(_), Some(ref range), ref text))
                if range == &(4..4) && text == "あ"
        ));
        assert_eq!(handler.active_edit_range, None);
    }

    #[test]
    fn composing_enter_action_is_suppressed_only_for_the_returned_event() {
        let focus_id = gpui::FocusId::default();
        let mut handler = XimHandler::new();
        handler.remember_composing_enter(focus_id, 42, 36);

        assert!(!handler.take_composing_enter(focus_id, 43, 36));
        assert!(handler.take_composing_enter(focus_id, 42, 36));
        assert!(!handler.take_composing_enter(focus_id, 42, 36));

        for time in 0..=XimHandler::MAX_COMPOSING_ENTER_EVENTS as u32 {
            handler.remember_composing_enter(focus_id, time, 36);
        }
        assert_eq!(
            handler.composing_enter_events.len(),
            XimHandler::MAX_COMPOSING_ENTER_EVENTS
        );
        assert!(!handler.take_composing_enter(focus_id, 0, 36));
        assert!(handler.take_composing_enter(
            focus_id,
            XimHandler::MAX_COMPOSING_ENTER_EVENTS as u32,
            36
        ));
    }

    #[test]
    fn losing_focus_while_composing_resets_before_unsetting_focus() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        created(&mut handler, &mut client, 7);
        sent.borrow_mut().clear();

        handler.focus_out(&mut client, true).unwrap();
        assert_eq!(*sent.borrow(), ["ResetIc", "UnsetIcFocus"]);
    }

    #[test]
    fn a_focus_that_came_before_the_input_context_is_applied_when_it_exists() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        sent.borrow_mut().clear();

        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        handler.focus_out(&mut client, true).unwrap();
        // Nothing to unset yet, and the reply must not take the focus.
        assert_eq!(*sent.borrow(), ["CreateIc"]);
        created(&mut handler, &mut client, 7);
        assert_eq!(*sent.borrow(), ["CreateIc"]);
    }

    #[test]
    fn nothing_is_sent_before_the_input_method_is_ready() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = XimHandler::new();
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        handler.focus_out(&mut client, true).unwrap();
        assert!(sent.borrow().is_empty());
    }

    #[test]
    fn a_second_window_moves_the_focus_window_of_the_same_context() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        created(&mut handler, &mut client, 7);
        handler.focus_out(&mut client, false).unwrap();
        sent.borrow_mut().clear();

        handler.window = 11;
        handler.focus_in(&mut client, None).unwrap();
        assert_eq!(*sent.borrow(), ["SetIcValues", "SetIcFocus"]);
        assert_eq!(handler.focus_window, 11);
    }

    #[test]
    fn a_focus_that_moved_while_creating_is_applied_to_the_same_context() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        sent.borrow_mut().clear();

        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        handler.focus_out(&mut client, false).unwrap();
        handler.window = 11;
        handler.focus_in(&mut client, None).unwrap();
        assert_eq!(*sent.borrow(), ["CreateIc"]);
        created(&mut handler, &mut client, 7);
        assert_eq!(*sent.borrow(), ["CreateIc", "SetIcValues", "SetIcFocus"]);
        assert_eq!(handler.focus_window, 11);
    }

    #[test]
    fn a_creation_that_could_not_be_sent_is_asked_again_on_the_next_focus() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        sent.borrow_mut().clear();
        handler.window = 10;

        // The request could not be sent.
        client.broken = true;
        assert!(handler.focus_in(&mut client, None).is_err());
        client.broken = false;
        handler.focus_in(&mut client, None).unwrap();
        assert_eq!(*sent.borrow(), ["CreateIc"]);

        created(&mut handler, &mut client, 7);
        sent.borrow_mut().clear();
        handler.focus_out(&mut client, false).unwrap();
        handler.focus_in(&mut client, None).unwrap();
        assert_eq!(*sent.borrow(), ["UnsetIcFocus", "SetIcFocus"]);
    }

    #[test]
    fn an_unrelated_error_keeps_waiting_for_the_creation_reply() {
        let mut client = Recording::default();
        let sent = client.sent.clone();
        let mut handler = ready_handler(&mut client);
        sent.borrow_mut().clear();
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();

        let mut ximc = Some(client);
        let mut handler = Some(handler);
        let (mut composing, mut text) = (false, None);
        let valid = xim::ErrorFlag::INPUT_METHOD_ID_VALID | xim::ErrorFlag::INPUT_CONTEXT_ID_VALID;
        for error in [
            ClientError::InvalidReply,
            ClientError::ReadProtocol(xim::ReadError::EndOfStream),
            // About an input context, about another input method, or about
            // none: not the refusal of this `CREATE_IC`.
            xim_error(1, 3, valid),
            xim_error(2, 0, xim::ErrorFlag::INPUT_METHOD_ID_VALID),
            xim_error(1, 0, xim::ErrorFlag::empty()),
        ] {
            assert!(!handle_xim_error(
                &error,
                &mut ximc,
                &mut handler,
                &mut composing,
                &mut text,
            ));
        }
        let (mut client, mut handler) = (ximc.unwrap(), handler.unwrap());
        handler.window = 11;
        handler.focus_out(&mut client, false).unwrap();
        handler.focus_in(&mut client, None).unwrap();
        assert_eq!(*sent.borrow(), ["CreateIc"]);
        created(&mut handler, &mut client, 7);
        assert_eq!(handler.ic_id, 7);
        assert_eq!(*sent.borrow(), ["CreateIc", "SetIcValues", "SetIcFocus"]);
    }

    #[test]
    fn a_bad_message_keeps_the_connection_and_the_composition() {
        let errors = [
            ClientError::InvalidReply,
            ClientError::ReadProtocol(xim::ReadError::EndOfStream),
            xim_error(1, 0, xim::ErrorFlag::INPUT_METHOD_ID_VALID),
            ClientError::from(ReplyError::X11Error(x11_error())),
            ClientError::from(ReplyOrIdError::X11Error(x11_error())),
            ClientError::from(x11rb::errors::ParseError::InvalidValue),
        ];
        for error in errors {
            let mut state = Composing::new(true);
            assert!(!state.fail(error));
            assert!(state.ximc.is_some());
            assert!(state.handler.is_some());
            assert!(state.composing);
            assert_eq!(state.pre_edit_text.as_deref(), Some("a"));
            assert!(state.sent.borrow().is_empty());
        }
    }

    #[test]
    fn the_reason_of_a_bad_message_leaves_out_what_the_server_sent() {
        let error = xim_error(1, 0, xim::ErrorFlag::INPUT_METHOD_ID_VALID);
        let XimFailure::Message(reason) = XimFailure::of(&error) else {
            panic!("a message failure");
        };
        assert!(!reason.contains("typed"));
        assert_eq!(
            reason,
            "XIM_ERROR BadStyle (im 1, ic 0, valid ErrorFlag(INPUT_METHOD_ID_VALID))"
        );
    }

    #[test]
    fn a_connection_error_takes_down_the_input_context() {
        let errors = [
            ClientError::from(x11rb::errors::ConnectionError::UnknownError),
            ClientError::from(ReplyError::ConnectionError(
                x11rb::errors::ConnectionError::UnknownError,
            )),
            ClientError::UnsupportedTransport,
        ];
        for error in errors {
            let mut state = Composing::new(true);
            assert!(state.fail(error));
            state.assert_given_up();
            assert_eq!(*state.sent.borrow(), ["ResetIc", "DestroyIc", "Disconnect"]);
        }
    }

    #[test]
    fn nothing_is_sent_to_a_server_that_is_gone_or_not_connected() {
        let mut gone = Composing::new(true);
        assert!(gone.fail(ClientError::NoXimServer));
        gone.assert_given_up();
        assert!(gone.sent.borrow().is_empty());

        let mut connecting = Composing::new(false);
        assert!(connecting.fail(ClientError::UnsupportedTransport));
        connecting.assert_given_up();
        assert!(connecting.sent.borrow().is_empty());
    }

    #[test]
    fn the_wait_between_attempts_doubles_up_to_a_minute() {
        let waits: Vec<u64> = (1..=9)
            .map(|failures| XimReconnect::interval(failures).as_secs())
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(XimReconnect::interval(u32::MAX), XimReconnect::MAX_INTERVAL);
    }

    #[test]
    fn a_failed_attempt_is_tried_again_after_the_wait_and_then_works() {
        use std::time::{Duration, Instant};
        let start = Instant::now();
        let mut retry = XimReconnect::default();
        let mut ximc: Option<Recording> = None;
        let mut handler: Option<XimHandler> = None;
        let attempts = std::cell::Cell::new(0);
        let fail = || {
            attempts.set(attempts.get() + 1);
            Err(ClientError::NoXimServer)
        };

        // The first try is at once; the second waits 1 s and the third 2 s.
        assert!(!reconnect(&mut retry, start, &mut ximc, &mut handler, fail));
        assert!(!reconnect(&mut retry, start, &mut ximc, &mut handler, fail));
        assert_eq!(attempts.get(), 1);
        let t1 = start + Duration::from_secs(1);
        assert!(!reconnect(&mut retry, t1, &mut ximc, &mut handler, fail));
        assert_eq!(attempts.get(), 2);
        assert!(!reconnect(&mut retry, t1 + Duration::from_secs(1), &mut ximc, &mut handler, fail));
        assert_eq!(attempts.get(), 2);

        // The server is back: the next try after the wait connects.
        let t2 = t1 + Duration::from_secs(2);
        let client = Recording::default();
        let sent = client.sent.clone();
        assert!(reconnect(&mut retry, t2, &mut ximc, &mut handler, || Ok(client)));
        let (mut client, mut handler) = (ximc.take().unwrap(), handler.take().unwrap());
        assert!(!handler.connected);

        // Input starts again: handshake, then a context for the focused field.
        ClientHandler::<Recording>::handle_open(&mut handler, &mut client, 1).unwrap();
        handler.ready = true;
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        handler.focus_in(&mut client, None).unwrap();
        created(&mut handler, &mut client, 3);
        assert!(handler.connected);
        assert_eq!(sent.borrow().iter().filter(|r| **r == "CreateIc").count(), 1);
        assert_eq!(sent.borrow().last(), Some(&"SetIcFocus"));

        // A working connection starts the waits over.
        retry.succeeded();
        assert!(retry.is_due(t2));
        assert_eq!(retry.failed(t2), XimReconnect::FIRST_INTERVAL);
    }

    #[test]
    fn a_live_connection_is_not_replaced() {
        let mut retry = XimReconnect::default();
        let mut ximc = Some(Recording::default());
        let mut handler = Some(XimHandler::new());
        let made = reconnect(&mut retry, std::time::Instant::now(), &mut ximc, &mut handler, || {
            panic!("connected twice")
        });
        assert!(!made);
    }

    #[test]
    fn a_connection_given_up_and_made_again_creates_a_context_for_the_focused_field() {
        let mut state = Composing::new(true);
        assert!(state.fail(ClientError::from(x11rb::errors::ConnectionError::UnknownError)));
        state.assert_given_up();

        let mut retry = XimReconnect::default();
        let now = std::time::Instant::now();
        let client = Recording::default();
        let sent = client.sent.clone();
        sent.borrow_mut().clear();
        assert!(reconnect(&mut retry, now, &mut state.ximc, &mut state.handler, || Ok(client)));
        let (mut client, mut handler) = (state.ximc.take().unwrap(), state.handler.take().unwrap());
        ClientHandler::<Recording>::handle_open(&mut handler, &mut client, 1).unwrap();
        handler.ready = true;
        handler.window = 10;
        handler.focus_in(&mut client, None).unwrap();
        created(&mut handler, &mut client, 4);
        handler.focus_out(&mut client, false).unwrap();
        handler.focus_in(&mut client, None).unwrap();
        assert_eq!(sent.borrow().iter().filter(|r| **r == "CreateIc").count(), 1);
    }

    impl ClientCore for IdsOnly {
        type XEvent = xproto::KeyPressEvent;

        fn set_attrs(&mut self, _ic_attrs: Vec<xim::Attr>, _im_attrs: Vec<xim::Attr>) {}
        fn ic_attributes(&self) -> &AHashMap<AttributeName, u16> {
            &self.0
        }
        fn im_attributes(&self) -> &AHashMap<AttributeName, u16> {
            &self.0
        }
        fn serialize_event(&self, _xev: &Self::XEvent) -> xim::XEvent {
            unreachable!()
        }
        fn deserialize_event(&self, _xev: &xim::XEvent) -> Self::XEvent {
            unreachable!()
        }
        fn send_req(&mut self, _req: xim::Request) -> Result<(), ClientError> {
            Ok(())
        }
    }

    const NAMES: [AttributeName; 5] = [
        AttributeName::InputStyle,
        AttributeName::ClientWindow,
        AttributeName::FocusWindow,
        AttributeName::PreeditAttributes,
        AttributeName::SpotLocation,
    ];

    fn id(name: AttributeName) -> u16 {
        NAMES.iter().position(|n| *n == name).unwrap() as u16 + 1
    }

    fn client() -> IdsOnly {
        IdsOnly(NAMES.iter().map(|n| (*n, id(*n))).collect())
    }

    fn ids(attributes: &[Attribute]) -> Vec<u16> {
        attributes.iter().map(|a| a.id).collect()
    }

    fn style_of(attributes: &[Attribute]) -> u32 {
        let value = &attributes
            .iter()
            .find(|a| a.id == id(AttributeName::InputStyle))
            .expect("input style attribute")
            .value;
        u32::from_ne_bytes(value[..4].try_into().unwrap())
    }

    #[test]
    fn creation_uses_the_chosen_style_with_and_without_a_spot() {
        let mut handler = XimHandler::new();
        // What IBus offers: the hard-coded PREEDIT_CALLBACKS alone (0x2) is not among them.
        handler.input_style = xim::choose_input_style(Some(&[
            6, 0, 0, 0, 0x04, 0x04, 0, 0, 0x02, 0x04, 0, 0, 0x08, 0x04, 0, 0, 0x04, 0x02, 0, 0,
            0x02, 0x02, 0, 0, 0x08, 0x02, 0, 0,
        ]));
        assert_eq!(handler.input_style.bits(), 0x0402);

        let without = handler.create_ic_attributes(&client(), None);
        assert_eq!(style_of(&without), 0x0402);
        assert_eq!(
            ids(&without),
            [
                id(AttributeName::InputStyle),
                id(AttributeName::ClientWindow),
                id(AttributeName::FocusWindow)
            ]
        );
        let with = handler.create_ic_attributes(&client(), Some(xim::Point { x: 1, y: 2 }));
        assert_eq!(style_of(&with), 0x0402);
        assert_eq!(ids(&with).last(), Some(&id(AttributeName::PreeditAttributes)));
    }

    #[test]
    fn updating_the_spot_does_not_resend_creation_time_attributes() {
        let handler = XimHandler::new();
        let attributes = handler.spot_ic_attributes(&client(), xim::Point { x: 1, y: 2 });
        assert_eq!(
            ids(&attributes),
            [
                id(AttributeName::FocusWindow),
                id(AttributeName::PreeditAttributes)
            ]
        );
    }
}
