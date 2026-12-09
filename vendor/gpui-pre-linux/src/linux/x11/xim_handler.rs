use std::default::Default;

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
            ClientError::XimError(code, _) => Self::Message(format!("XIM_ERROR {code:?}")),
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
            log::warn!("Dropped an XIM message: {reason}");
            return false;
        }
        XimFailure::ServerGone(reason) => (reason, false),
        XimFailure::Connection(reason) => (reason, true),
    };
    let (Some(mut client), Some(handler)) = (ximc.take(), xim_handler.take()) else {
        return false;
    };
    log::error!("Giving up XIM: {reason}");
    // Before the input context exists there is nothing to take down, and the
    // client may not know the server's window yet.
    if server_alive && handler.connected {
        // The connection already failed, so a send that fails adds nothing.
        client.reset_ic(handler.im_id, handler.ic_id).ok();
        client.destroy_ic(handler.im_id, handler.ic_id).ok();
        client.disconnect().ok();
    }
    *composing = false;
    *pre_edit_text = None;
    true
}

pub enum XimCallbackEvent {
    XimXEvent(x11rb::protocol::Event),
    XimPreeditEvent(xproto::Window, String),
    XimCommitEvent(xproto::Window, String),
}

pub struct XimHandler {
    pub im_id: u16,
    pub ic_id: u16,
    /// The style the input context is created with; chosen from the server's
    /// `XNQueryInputStyle` reply and kept for re-creating the context.
    pub input_style: InputStyle,
    pub connected: bool,
    pub window: xproto::Window,
    pub last_callback_event: Option<XimCallbackEvent>,
}

impl XimHandler {
    pub fn new() -> Self {
        Self {
            im_id: Default::default(),
            ic_id: Default::default(),
            input_style: InputStyle::PREEDIT_CALLBACKS,
            connected: false,
            window: Default::default(),
            last_callback_event: None,
        }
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
        client.open("C")
    }

    fn handle_open(&mut self, client: &mut C, input_method_id: u16) -> Result<(), ClientError> {
        self.im_id = input_method_id;

        client.get_im_values(input_method_id, &[AttributeName::QueryInputStyle])
    }

    fn handle_get_im_values(
        &mut self,
        client: &mut C,
        input_method_id: u16,
        attributes: AHashMap<AttributeName, Vec<u8>>,
    ) -> Result<(), ClientError> {
        self.input_style = xim::choose_input_style(
            attributes
                .get(&AttributeName::QueryInputStyle)
                .map(Vec::as_slice),
        );
        let ic_attributes = self.create_ic_attributes(client, None);
        client.create_ic(input_method_id, ic_attributes)
    }

    fn handle_create_ic(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        input_context_id: u16,
    ) -> Result<(), ClientError> {
        self.connected = true;
        self.ic_id = input_context_id;
        Ok(())
    }

    fn handle_commit(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        _input_context_id: u16,
        text: &str,
    ) -> Result<(), ClientError> {
        self.last_callback_event = Some(XimCallbackEvent::XimCommitEvent(
            self.window,
            String::from(text),
        ));
        Ok(())
    }

    fn handle_forward_event(
        &mut self,
        _client: &mut C,
        _input_method_id: u16,
        _input_context_id: u16,
        _flag: xim::ForwardEventFlag,
        xev: C::XEvent,
    ) -> Result<(), ClientError> {
        match xev.response_type {
            x11rb::protocol::xproto::KEY_PRESS_EVENT => {
                self.last_callback_event = Some(XimCallbackEvent::XimXEvent(Event::KeyPress(xev)));
            }
            x11rb::protocol::xproto::KEY_RELEASE_EVENT => {
                self.last_callback_event =
                    Some(XimCallbackEvent::XimXEvent(Event::KeyRelease(xev)));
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
        _input_context_id: u16,
        _caret: i32,
        _chg_first: i32,
        _chg_len: i32,
        _status: xim::PreeditDrawStatus,
        preedit_string: &str,
        _feedbacks: Vec<xim::Feedback>,
    ) -> Result<(), ClientError> {
        // XIMReverse: 1, XIMPrimary: 8, XIMTertiary: 32: selected text
        // XIMUnderline: 2, XIMSecondary: 16: underlined text
        // XIMHighlight: 4: normal text
        // XIMVisibleToForward: 64, XIMVisibleToBackward: 128, XIMVisibleCenter: 256: text align position
        // XIMPrimary, XIMHighlight, XIMSecondary, XIMTertiary are not specified,
        // but interchangeable as above
        // Currently there's no way to support these.
        self.last_callback_event = Some(XimCallbackEvent::XimPreeditEvent(
            self.window,
            String::from(preedit_string),
        ));
        Ok(())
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

    #[test]
    fn a_bad_message_keeps_the_connection_and_the_composition() {
        let errors = [
            ClientError::InvalidReply,
            ClientError::ReadProtocol(xim::ReadError::EndOfStream),
            ClientError::XimError(xim::ErrorCode::BadProtocol, "typed".into()),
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
        let error = ClientError::XimError(xim::ErrorCode::BadProtocol, "typed".into());
        let XimFailure::Message(reason) = XimFailure::of(&error) else {
            panic!("a message failure");
        };
        assert!(!reason.contains("typed"));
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
