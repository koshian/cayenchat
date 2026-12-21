// SPDX-License-Identifier: MPL-2.0
//! Registration: the lines that open it, its refusal and completion, another
//! nickname when ours is taken, and the JOIN of the configured channels.
//!
//! One [`Registration`] exists per connection attempt, so a reconnect starts
//! from nothing. It is pure: it returns the commands to send and the worker
//! sends and records them. CAP and SASL are `cap`'s.

use std::collections::BTreeMap;
use std::time::Duration;

use irc_proto::{Command as IrcCommand, Message as IrcMessage, Response};
use tokio::time::Instant;

use crate::{ConnectionRefusal, NickCollision, NickLenCache};

/// The commands that open registration, `cap_opening` being the CAP
/// negotiation's first.
pub(crate) fn opening(
    cap_opening: IrcCommand,
    password: Option<String>,
    nickname: String,
    username: String,
    realname: String,
) -> Vec<IrcCommand> {
    let mut commands = vec![cap_opening];
    if let Some(password) = password.filter(|value| !value.is_empty()) {
        commands.push(IrcCommand::PASS(password));
    }
    commands.push(IrcCommand::NICK(nickname));
    commands.push(IrcCommand::USER(username, "0".into(), realname));
    commands
}

/// Registration replies after which the server closes the link and an
/// identical reconnect would be refused again.
fn refusal_of(message: &IrcMessage) -> Option<ConnectionRefusal> {
    match &message.command {
        IrcCommand::Response(Response::ERR_PASSWDMISMATCH, _) => {
            Some(ConnectionRefusal::ServerPassword)
        }
        IrcCommand::Response(Response::ERR_YOUREBANNEDCREEP, _) => Some(ConnectionRefusal::Other(
            "Server refused the connection because this client is banned (465).".into(),
        )),
        _ => None,
    }
}

pub(crate) struct Registration {
    pub(crate) registered: bool,
    /// Registration is paused while the UI asks for another nickname.
    pub(crate) awaiting_nick: bool,
    /// Why the server refused us, reported when it closes the link.
    pub(crate) refusal: Option<ConnectionRefusal>,
    pub(crate) deadline: Instant,
    timeout: Duration,
    /// The configured nickname automatic tries build on, how many were made,
    /// and the policy (#1072). A nickname the user typed ends them.
    nick_base: String,
    nick_tries: u32,
    nick_collision: NickCollision,
    alternate_nicknames: Vec<String>,
    nicklen: NickLenCache,
    /// The configured channels with their keys, until they are joined.
    auto_join: Vec<(String, Option<String>)>,
}

impl Registration {
    pub(crate) fn new(
        timeout: Duration,
        nickname: String,
        nick_collision: NickCollision,
        alternate_nicknames: Vec<String>,
        nicklen: NickLenCache,
        channels: &[String],
        channel_keys: &BTreeMap<String, String>,
    ) -> Self {
        Self {
            registered: false,
            awaiting_nick: false,
            refusal: None,
            deadline: Instant::now() + timeout,
            timeout,
            nick_base: nickname,
            nick_tries: 0,
            nick_collision,
            alternate_nicknames,
            nicklen,
            auto_join: channels
                .iter()
                .map(|channel| (channel.clone(), channel_keys.get(channel).cloned()))
                .collect(),
        }
    }

    /// Still within the time registration has.
    pub(crate) fn waiting(&self) -> bool {
        !self.registered && !self.awaiting_nick
    }

    /// Notes a reply that refuses the registration.
    pub(crate) fn observe(&mut self, message: &IrcMessage) {
        if !self.registered
            && let Some(reason) = refusal_of(message)
        {
            self.refusal = Some(reason);
        }
    }

    /// The `NICKLEN` of a later 005, which the next attempt's tries use.
    pub(crate) fn set_nicklen(&self, len: usize) {
        self.nicklen.set(len);
    }

    /// The nickname to try after `rejected` was refused (432/433), if the
    /// policy has one. The caller sends it and reports [`Self::tried`].
    pub(crate) fn next_nickname(&self) -> Option<String> {
        self.nick_collision.candidate(
            &self.nick_base,
            self.nick_tries,
            self.nicklen.get(),
            &self.alternate_nicknames,
        )
    }

    pub(crate) fn tries(&self) -> u32 {
        self.nick_tries
    }

    pub(crate) fn set_tries(&mut self, tries: u32) {
        self.nick_tries = tries;
    }

    /// The server refused `nickname` and no other is left to try.
    pub(crate) fn reject_nickname(&mut self, nickname: &str) {
        self.awaiting_nick = true;
        self.refusal = Some(ConnectionRefusal::Other(format!(
            "Nickname {nickname} is unavailable (432/433)."
        )));
    }

    /// A `NICK` went out before registration: registration goes on with a
    /// fresh time limit. Automatic tries end, as for a nickname the user
    /// typed; an automatic try puts its count back ([`Self::set_tries`]).
    pub(crate) fn nickname_sent(&mut self) {
        self.nick_tries = u32::MAX;
        self.awaiting_nick = false;
        self.refusal = None;
        self.deadline = Instant::now() + self.timeout;
    }

    /// The JOINs to send for `message`: those of the configured channels at
    /// the first end of the MOTD (376 or 422) of the connection. A later one
    /// (`/quote MOTD`, a server resend) joins nothing.
    pub(crate) fn auto_join(&mut self, message: &IrcMessage) -> Vec<IrcCommand> {
        if !matches!(
            message.command,
            IrcCommand::Response(Response::RPL_ENDOFMOTD | Response::ERR_NOMOTD, _)
        ) {
            return Vec::new();
        }
        std::mem::take(&mut self.auto_join)
            .into_iter()
            .map(|(channel, key)| IrcCommand::JOIN(channel, key, None))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registration() -> Registration {
        Registration::new(
            Duration::from_secs(90),
            "alice".into(),
            NickCollision::default(),
            Vec::new(),
            NickLenCache::default(),
            &["#a".to_owned(), "#b".to_owned()],
            &BTreeMap::from([("#b".to_owned(), "key".to_owned())]),
        )
    }

    #[test]
    fn the_configured_channels_are_joined_once_with_their_keys() {
        let mut registration = registration();
        let other: IrcMessage = ":s 001 alice :hi".parse().unwrap();
        assert!(registration.auto_join(&other).is_empty());
        let end: IrcMessage = ":s 422 alice :No MOTD".parse().unwrap();
        assert_eq!(
            registration.auto_join(&end),
            [
                IrcCommand::JOIN("#a".into(), None, None),
                IrcCommand::JOIN("#b".into(), Some("key".into()), None),
            ]
        );
        let again: IrcMessage = ":s 376 alice :End".parse().unwrap();
        assert!(registration.auto_join(&again).is_empty());
    }

    #[test]
    fn a_typed_nickname_resumes_a_paused_registration() {
        let mut registration = registration();
        registration.reject_nickname("alice");
        assert!(!registration.waiting());
        assert!(registration.refusal.is_some());
        registration.nickname_sent();
        assert!(registration.waiting());
        assert_eq!(registration.refusal, None);
    }

    #[test]
    fn a_nickname_sent_late_in_the_time_limit_gets_a_fresh_one() {
        let mut registration = registration();
        // As if most of the limit had passed when the server refused us.
        registration.deadline = Instant::now() + Duration::from_secs(1);
        let before = Instant::now();
        registration.nickname_sent();
        assert!(registration.deadline >= before + Duration::from_secs(90));
    }

    #[test]
    fn a_password_refusal_is_kept_until_registered() {
        let mut registration = registration();
        registration.observe(&":s 464 alice :Bad password".parse().unwrap());
        assert_eq!(
            registration.refusal,
            Some(ConnectionRefusal::ServerPassword)
        );
    }

    #[test]
    fn a_ban_is_a_refusal_no_password_answers() {
        let mut registration = registration();
        registration.observe(&":s 465 alice :You are banned".parse().unwrap());
        assert!(matches!(
            registration.refusal,
            Some(ConnectionRefusal::Other(reason)) if reason.contains("(465)")
        ));
    }
}
