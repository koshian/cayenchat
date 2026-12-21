// SPDX-License-Identifier: MPL-2.0
//! Guesses whether a 417 or 400 reply answers something the user just said,
//! as opposed to something sent automatically.
//!
//! This is a heuristic: nothing in the reply names the line it answers, so
//! only the elapsed time and the command name the server gives are compared.
//! A reply to automatic traffic that arrives soon after the user spoke is
//! taken for theirs, and a late reply to theirs is not. A client that wants
//! the distinction holds a [`ReplyGuess`] and feeds it its sends.

use cayenchat_model::NetworkId;
use std::{
    collections::{HashMap, VecDeque},
    time::{Duration, Instant},
};

/// How long after a message the user sent a 417 or 400 still counts as its
/// answer.
const ANSWER_WINDOW: Duration = Duration::from_secs(10);
/// The most sends remembered per network.
const MAX_SENT: usize = 8;

/// When the user lately spoke on each network. A reply taken as the answer to
/// one send uses it up.
#[derive(Debug, Default)]
pub struct ReplyGuess {
    sent: HashMap<NetworkId, VecDeque<Instant>>,
}

impl ReplyGuess {
    /// Records that the user submitted `drafts` to `network` at `now`: one
    /// draft, or the lines of one paste. It counts as one send if any of them
    /// is plain text or `/me`; other commands are not recorded.
    pub fn note<'a>(
        &mut self,
        network: NetworkId,
        drafts: impl IntoIterator<Item = &'a str>,
        now: Instant,
    ) {
        if !drafts.into_iter().any(is_spoken) {
            return;
        }
        let queue = self.sent.entry(network).or_default();
        queue.retain(|at| now.duration_since(*at) < ANSWER_WINDOW);
        if queue.len() >= MAX_SENT {
            queue.pop_front();
        }
        queue.push_back(now);
    }

    /// Whether the reply `code` naming `command`, received from `network` at
    /// `now`, is probably the answer to a recorded send; if so, the newest
    /// such send is used up. A 417 can answer any send. A 400 counts only
    /// when it names PRIVMSG or NOTICE.
    pub fn take_likely_answer(
        &mut self,
        network: NetworkId,
        code: u16,
        command: Option<&str>,
        now: Instant,
    ) -> bool {
        if code != 417
            && !command.is_some_and(|command| {
                command.eq_ignore_ascii_case("PRIVMSG") || command.eq_ignore_ascii_case("NOTICE")
            })
        {
            return false;
        }
        let Some(queue) = self.sent.get_mut(&network) else {
            return false;
        };
        queue.retain(|at| now.duration_since(*at) < ANSWER_WINDOW);
        let answered = queue.pop_back().is_some();
        if queue.is_empty() {
            self.sent.remove(&network);
        }
        answered
    }
}

/// Whether a draft goes out as something the user said: plain text or `/me`.
fn is_spoken(text: &str) -> bool {
    match text.strip_prefix('/') {
        None => true,
        Some(rest) => rest
            .split_whitespace()
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("me")),
    }
}

#[cfg(test)]
mod tests {
    use super::{ANSWER_WINDOW, MAX_SENT, ReplyGuess, is_spoken};
    use cayenchat_model::NetworkId;
    use std::time::{Duration, Instant};

    #[test]
    fn a_400_for_another_command_does_not_use_up_the_message() {
        let (a, now) = (NetworkId(1), Instant::now());
        let mut sent = ReplyGuess::default();
        sent.note(a, ["hello"], now);
        assert!(!sent.take_likely_answer(a, 400, Some("CHATHISTORY"), now));
        assert!(!sent.take_likely_answer(a, 400, Some("JOIN"), now));
        assert!(
            !sent.take_likely_answer(a, 400, None, now),
            "no command named"
        );
        assert!(sent.take_likely_answer(a, 400, Some("privmsg"), now));
        assert!(
            !sent.take_likely_answer(a, 417, None, now),
            "one reply per send"
        );
        sent.note(a, ["hello"], now);
        assert!(sent.take_likely_answer(a, 400, Some("NOTICE"), now));
        sent.note(a, ["hello"], now);
        assert!(
            sent.take_likely_answer(a, 417, None, now),
            "a 417 answers any send"
        );
    }

    #[test]
    fn only_messages_and_me_are_spoken() {
        assert!(is_spoken("hello"));
        assert!(is_spoken("/me waves"));
        assert!(is_spoken("/ME"));
        for text in [
            "/msg bob hi",
            "/notice bob hi",
            "/join #a",
            "/part",
            "/names #a",
            "/ctcp bob VERSION",
            "/raw PRIVMSG #a :hi",
            "/mean",
            "/",
        ] {
            assert!(!is_spoken(text), "{text}");
        }
    }

    #[test]
    fn a_paste_is_one_send_if_any_line_is_spoken() {
        let (a, now) = (NetworkId(1), Instant::now());
        let mut sent = ReplyGuess::default();
        sent.note(a, ["/names", "/part"], now);
        assert!(!sent.take_likely_answer(a, 417, None, now));
        sent.note(a, ["/names", "one", "two"], now);
        assert!(sent.take_likely_answer(a, 417, None, now));
        assert!(!sent.take_likely_answer(a, 417, None, now));
    }

    #[test]
    fn each_network_keeps_its_own_sends_and_they_expire() {
        let (a, b, now) = (NetworkId(1), NetworkId(2), Instant::now());
        let mut sent = ReplyGuess::default();
        sent.note(a, ["hello"], now);
        assert!(!sent.take_likely_answer(b, 417, None, now));
        assert!(sent.take_likely_answer(a, 417, None, now));
        sent.note(b, ["hello"], now);
        let last = now + ANSWER_WINDOW - Duration::from_millis(1);
        assert!(sent.take_likely_answer(b, 417, None, last));
        sent.note(b, ["hello"], now);
        assert!(!sent.take_likely_answer(b, 417, None, now + ANSWER_WINDOW));
    }

    #[test]
    fn only_the_newest_sends_are_remembered() {
        let (a, now) = (NetworkId(1), Instant::now());
        let mut sent = ReplyGuess::default();
        for _ in 0..=MAX_SENT {
            sent.note(a, ["hello"], now);
        }
        for _ in 0..MAX_SENT {
            assert!(sent.take_likely_answer(a, 417, None, now));
        }
        assert!(!sent.take_likely_answer(a, 417, None, now));
    }
}
