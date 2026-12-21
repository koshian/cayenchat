// SPDX-License-Identifier: MPL-2.0
//! What the server's `RPL_ISUPPORT` (005) lines say about names, ranks and
//! channel modes: `CASEMAPPING`, `PREFIX`, `CHANTYPES` and `CHANMODES`.
//!
//! One [`Isupport`] exists per connection, so a reconnect starts again from
//! the defaults. A token is replaced by a later line and `-TOKEN` returns it
//! to the default.

use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};

use crate::CaseMapping;
use cayenchat_model::Member;
use irc_proto::Message;
use irc_proto::mode::{ChannelMode, Mode};

/// Most ranks kept of one `PREFIX`; a server cannot grow the table.
const MAX_RANKS: usize = 16;
/// Most `MODE` arguments read from one line: the protocol's 15 parameters
/// less the channel and the mode string.
const MAX_MODE_ARGUMENTS: usize = 13;
/// The ranks assumed until the server sends `PREFIX`, highest first: what
/// NAMES shows on common servers.
const DEFAULT_RANKS: [(char, char); 5] =
    [('q', '~'), ('a', '&'), ('o', '@'), ('h', '%'), ('v', '+')];
/// The letters a `MODE` argument is paired with when there is no `PREFIX`
/// (RFC 2812): `q`, `a` and `h` mean other things on some servers.
const DEFAULT_PAIRED_RANKS: &str = "ov";
/// `CHANMODES` types A, B, C and D when the server announces none: the
/// letters RFC 2811 and the common servers share.
const DEFAULT_CHANMODES: [&str; 4] = ["beI", "k", "l", "imnprst"];

/// The channel prefixes of `CHANTYPES`, as far as they are supported: those
/// the line parser reads as a channel (`#&+!`). No nickname starts with one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ChanTypes(u8);

const CHANTYPE_CHARS: [char; 4] = ['#', '&', '!', '+'];

impl Default for ChanTypes {
    /// Without `CHANTYPES`: `#`, `&` and `!`.
    fn default() -> Self {
        Self(0b0111)
    }
}

impl ChanTypes {
    /// Every supported prefix, for names that are already known to be a
    /// channel's or a nickname's.
    pub(crate) const ALL: Self = Self(0b1111);

    /// An announced value is taken at its word: empty (or only types that
    /// are not supported) means no channel.
    fn parse(value: &str) -> Self {
        let bits = value.chars().fold(0, |bits, ch| {
            bits | CHANTYPE_CHARS
                .iter()
                .position(|known| *known == ch)
                .map_or(0, |at| 1 << at)
        });
        Self(bits)
    }

    /// Whether `name` is a channel: one of these prefixes, and no space,
    /// control or comma. The prefix alone (`#`) is a name too.
    pub(crate) fn is_channel(self, name: &str) -> bool {
        name.chars().next().is_some_and(|first| {
            CHANTYPE_CHARS
                .iter()
                .position(|known| *known == first)
                .is_some_and(|at| self.0 & (1 << at) != 0)
        }) && !name
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == ',')
    }
}

/// The connection's [`ChanTypes`], read by the thread that queues commands.
pub(crate) struct SharedChanTypes(AtomicU8);

impl Default for SharedChanTypes {
    fn default() -> Self {
        Self(AtomicU8::new(ChanTypes::default().0))
    }
}

impl SharedChanTypes {
    pub(crate) fn get(&self) -> ChanTypes {
        ChanTypes(self.0.load(Ordering::Relaxed))
    }

    pub(crate) fn set(&self, types: ChanTypes) {
        self.0.store(types.0, Ordering::Relaxed);
    }
}

/// A set of member rank mode letters (`a`–`z`, `A`–`Z`), one bit each, so
/// what a member holds does not depend on the `PREFIX` in force.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ranks(u64);

impl Ranks {
    fn bit(letter: char) -> u64 {
        match letter {
            'a'..='z' => 1 << (u32::from(letter) - u32::from('a')),
            'A'..='Z' => 1 << (26 + u32::from(letter) - u32::from('A')),
            _ => 0,
        }
    }

    pub(crate) fn set(&mut self, letter: char, on: bool) {
        if on {
            self.0 |= Self::bit(letter);
        } else {
            self.0 &= !Self::bit(letter);
        }
    }

    fn holds(self, letter: char) -> bool {
        self.0 & Self::bit(letter) != 0
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn test_holds(self, letter: char) -> bool {
        self.holds(letter)
    }
}

/// The member ranks of `PREFIX`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Prefixes {
    /// Mode letter and symbol, highest first; `None` until announced.
    announced: Option<Vec<(char, char)>>,
}

impl Prefixes {
    /// A `PREFIX` value, `(ov)@+`, or empty for a server without ranks.
    /// `None` for one that cannot be read.
    fn parse(value: &str) -> Option<Self> {
        if value.is_empty() {
            return Some(Self {
                announced: Some(Vec::new()),
            });
        }
        let (letters, symbols) = value.strip_prefix('(')?.split_once(')')?;
        if letters.chars().count() != symbols.chars().count()
            || !letters.chars().all(|letter| letter.is_ascii_alphabetic())
            || !symbols.chars().all(|symbol| symbol.is_ascii_punctuation())
        {
            return None;
        }
        Some(Self {
            announced: Some(
                letters
                    .chars()
                    .zip(symbols.chars())
                    .take(MAX_RANKS)
                    .collect(),
            ),
        })
    }

    fn ranks(&self) -> &[(char, char)] {
        self.announced.as_deref().unwrap_or(&DEFAULT_RANKS)
    }

    /// Whether a `MODE` of `letter` gives or takes a member's rank.
    pub(crate) fn pairs(&self, letter: char) -> bool {
        match &self.announced {
            Some(ranks) => ranks.iter().any(|(mode, _)| *mode == letter),
            None => DEFAULT_PAIRED_RANKS.contains(letter),
        }
    }

    /// The letter of a rank symbol in a NAMES reply.
    fn mode_of(&self, symbol: char) -> Option<char> {
        self.ranks()
            .iter()
            .find(|(_, known)| *known == symbol)
            .map(|(mode, _)| *mode)
    }

    /// A NAMES entry as nickname and ranks: the symbols (several with
    /// `multi-prefix`) come first, `userhost-in-names` appends `!user@host`.
    pub(crate) fn parse_entry<'a>(&self, entry: &'a str) -> Option<(&'a str, Ranks)> {
        let mut ranks = Ranks::default();
        let rest = entry.trim_start_matches(|symbol| {
            self.mode_of(symbol)
                .inspect(|mode| ranks.set(*mode, true))
                .is_some()
        });
        let nickname = rest.split_once('!').map_or(rest, |(nickname, _)| nickname);
        (!nickname.is_empty()).then_some((nickname, ranks))
    }

    /// Where the highest rank held is in the table (0 is the highest).
    fn highest(&self, held: Ranks) -> Option<usize> {
        self.ranks().iter().position(|(mode, _)| held.holds(*mode))
    }

    /// Whether `at` is above voice.
    fn above_voice(&self, at: usize) -> bool {
        self.ranks()
            .iter()
            .position(|(mode, _)| *mode == 'v')
            .is_none_or(|voice| at < voice)
    }

    /// Operator status or more, half-operators included; only voice and
    /// what is below it is less.
    pub(crate) fn is_privileged(&self, held: Ranks) -> bool {
        self.highest(held).is_some_and(|at| self.above_voice(at))
    }

    /// The symbol a member is shown with: that of the highest rank held.
    pub(crate) fn symbol(&self, held: Ranks) -> Option<char> {
        self.highest(held).map(|at| self.ranks()[at].1)
    }

    /// `nickname` with the ranks `held`, as the member list takes it.
    pub(crate) fn member(&self, nickname: &str, held: Ranks) -> Member {
        Member {
            nickname: nickname.to_owned(),
            symbol: self.symbol(held),
            operator: self.is_privileged(held),
        }
    }
}

/// One change of a `MODE` line, its argument paired by the server's rules.
pub(crate) struct ModeChange {
    pub(crate) granted: bool,
    pub(crate) letter: char,
    pub(crate) argument: Option<String>,
}

/// A token value with its `\xHH` escapes (draft-brocklesby-irc-isupport) read
/// back. Only ASCII is read; anything else stays as written.
fn unescape(value: &str) -> Cow<'_, str> {
    if !value.contains("\\x") {
        return Cow::Borrowed(value);
    }
    let mut parts = value.split("\\x");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let byte = part
            .get(..2)
            .filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok())
            .filter(u8::is_ascii);
        match byte {
            Some(byte) => plain.push(char::from(byte)),
            None => plain.push_str("\\x"),
        }
        plain.push_str(&part[if byte.is_some() { 2 } else { 0 }..]);
    }
    Cow::Owned(plain)
}

#[derive(Clone, Debug)]
pub(crate) struct Isupport {
    pub(crate) casemapping: CaseMapping,
    pub(crate) chantypes: ChanTypes,
    pub(crate) prefixes: Prefixes,
    /// `CHANMODES` by type: A (list, argument always), B (argument always),
    /// C (argument only when set), D (none).
    chanmodes: [String; 4],
}

impl Default for Isupport {
    fn default() -> Self {
        Self {
            casemapping: CaseMapping::default(),
            chantypes: ChanTypes::default(),
            prefixes: Prefixes::default(),
            chanmodes: DEFAULT_CHANMODES.map(String::from),
        }
    }
}

impl Isupport {
    /// The channel of a `319` (WHOIS channels) entry: `entry` without the
    /// `PREFIX` symbols before the name. `+` and `&` may be both a rank and a
    /// channel type, so the most symbols that still leave a channel are taken;
    /// an entry that leaves none is returned whole.
    pub(crate) fn whois_channel<'a>(&self, entry: &'a str) -> &'a str {
        let mut start = 0;
        for (at, ch) in entry.char_indices() {
            // A name of one character: whether `ch` is a channel type.
            if self.chantypes.is_channel(ch.encode_utf8(&mut [0; 4])) {
                start = at;
            }
            if self.prefixes.mode_of(ch).is_none() {
                break;
            }
        }
        let name = &entry[start..];
        if self.chantypes.is_channel(name) {
            name
        } else {
            entry
        }
    }

    /// Takes the tokens of an `RPL_ISUPPORT` line; other lines are ignored.
    /// Whether it changed `PREFIX`.
    pub(crate) fn apply(&mut self, message: &Message) -> bool {
        let Some(tokens) = crate::isupport_tokens(message) else {
            return false;
        };
        let mut prefix_changed = false;
        for token in tokens {
            let (name, value) = match token.strip_prefix('-') {
                Some(name) => (name, None),
                None => {
                    let (name, value) = token.split_once('=').unwrap_or((token, ""));
                    (name, Some(value))
                }
            };
            let value = value.map(unescape);
            let value = value.as_deref();
            if name.eq_ignore_ascii_case("CASEMAPPING") {
                self.casemapping = match value {
                    // Without a value there is nothing to change to.
                    Some("") => self.casemapping,
                    Some(value) => CaseMapping::parse(value),
                    None => CaseMapping::default(),
                };
            } else if name.eq_ignore_ascii_case("CHANTYPES") {
                self.chantypes = value.map(ChanTypes::parse).unwrap_or_default();
            } else if name.eq_ignore_ascii_case("PREFIX") {
                let prefixes = match value {
                    Some(value) => Prefixes::parse(value),
                    None => Some(Prefixes::default()),
                };
                if let Some(prefixes) = prefixes {
                    prefix_changed |= self.prefixes != prefixes;
                    self.prefixes = prefixes;
                }
            } else if name.eq_ignore_ascii_case("CHANMODES") {
                self.chanmodes = match value {
                    Some(value) => {
                        let mut types = value.split(',');
                        std::array::from_fn(|_| types.next().unwrap_or("").to_owned())
                    }
                    None => DEFAULT_CHANMODES.map(String::from),
                };
            }
        }
        prefix_changed
    }

    /// Whether `letter` is not a channel flag: it takes a list entry or a
    /// member as argument.
    pub(crate) fn is_list_or_rank_mode(&self, letter: char) -> bool {
        self.chanmodes[0].contains(letter) || self.prefixes.pairs(letter)
    }

    /// The changes of a `MODE` line with each argument paired once, by sign,
    /// `CHANMODES` and `PREFIX`; the parser's own pairing is not trusted (a
    /// `-l` takes none). `None` when the line cannot be understood: an
    /// unknown letter, a missing or a surplus argument, no sign, or more than
    /// [`MAX_MODE_ARGUMENTS`], so one line cannot fill the log with changes.
    pub(crate) fn mode_changes(&self, modes: &[Mode<ChannelMode>]) -> Option<Vec<ModeChange>> {
        let mut arguments = modes.iter().filter_map(Mode::arg);
        if arguments.clone().count() > MAX_MODE_ARGUMENTS {
            return None;
        }
        let mut changes = Vec::new();
        for mode in modes {
            let (granted, mode) = match mode {
                Mode::Plus(mode, _) => (true, mode),
                Mode::Minus(mode, _) => (false, mode),
                Mode::Extra(_) => continue,
                Mode::NoPrefix(_) => return None,
            };
            let letter = mode.to_string().chars().next()?;
            let [list, always, when_set, none] = &self.chanmodes;
            let takes_argument = if self.prefixes.pairs(letter)
                || list.contains(letter)
                || always.contains(letter)
            {
                true
            } else if when_set.contains(letter) {
                granted
            } else if none.contains(letter) {
                false
            } else {
                return None;
            };
            // A `k` the server announces without an argument cannot be told
            // from a nick: no privilege is read from such a line, so a key
            // never reaches the conversation log as a target.
            if letter == 'k' && !takes_argument {
                return None;
            }
            let argument = if takes_argument {
                Some(arguments.next()?.to_owned())
            } else {
                None
            };
            changes.push(ModeChange {
                granted,
                letter,
                argument,
            });
        }
        arguments.next().is_none().then_some(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use irc_proto::Command;

    /// The state after `005` lines with `tokens`.
    fn after(tokens: &[&str]) -> Isupport {
        let mut isupport = Isupport::default();
        for token in tokens {
            isupport.apply(
                &format!(":srv 005 me {token} :are supported by this server")
                    .parse()
                    .unwrap(),
            );
        }
        isupport
    }

    #[test]
    fn casemapping_is_replaced_and_withdrawn() {
        let read = |tokens: &[&str]| after(tokens).casemapping;
        assert_eq!(read(&["CASEMAPPING=ascii"]), CaseMapping::Ascii);
        assert_eq!(
            read(&["casemapping=rfc1459-strict"]),
            CaseMapping::Rfc1459Strict
        );
        assert_eq!(read(&["CASEMAPPING=rfc7613"]), CaseMapping::Ascii);
        assert_eq!(
            read(&["CASEMAPPING=ascii", "-CASEMAPPING"]),
            CaseMapping::Rfc1459
        );
        assert_eq!(
            read(&["CASEMAPPING=ascii", "CHANTYPES=#"]),
            CaseMapping::Ascii
        );
        // Only 005 counts.
        let mut isupport = Isupport::default();
        isupport.apply(&":srv 001 me :CASEMAPPING=ascii".parse().unwrap());
        assert_eq!(isupport.casemapping, CaseMapping::Rfc1459);
    }

    #[test]
    fn whois_channels_lose_only_the_rank_symbols() {
        let check = |tokens: &[&str], cases: &[(&str, &str)]| {
            let isupport = after(tokens);
            for (entry, name) in cases {
                assert_eq!(isupport.whois_channel(entry), *name, "{tokens:?} {entry}");
            }
        };
        check(
            &[],
            &[
                ("#plain", "#plain"),
                ("@#えふわん721@irc:*.jp", "#えふわん721@irc:*.jp"),
                ("@+#test", "#test"),
                ("&#test", "#test"),
                ("&local", "&local"),
                ("@&local", "&local"),
                ("!ABCDEtest", "!ABCDEtest"),
                ("@!ABCDEtest", "!ABCDEtest"),
                ("@+!ABCDE日本語", "!ABCDE日本語"),
                // `+` is no channel type unless announced.
                ("+review", "+review"),
            ],
        );
        check(
            &["CHANTYPES=#&!+"],
            &[
                ("+review", "+review"),
                ("++review", "+review"),
                ("@+review", "+review"),
                ("+#test", "#test"),
                ("@+", "+"),
            ],
        );
        // IRCnet: `&` is no rank.
        check(
            &["PREFIX=(ov)@+", "CHANTYPES=#&!+"],
            &[
                ("&#test", "&#test"),
                ("@&!x", "&!x"),
                ("@+!ABCDEx", "!ABCDEx"),
            ],
        );
        // A server's own symbols, and only those.
        check(
            &["PREFIX=(Yov)!@+"],
            &[
                ("!#test", "#test"),
                ("!@#test", "#test"),
                ("~#test", "~#test"),
            ],
        );
        check(&["PREFIX="], &[("@#test", "@#test"), ("#test", "#test")]);
        check(&[], &[("", ""), ("@", "@"), ("@nick", "@nick")]);
    }

    #[test]
    fn chantypes_decide_what_is_a_channel() {
        let is = |tokens: &[&str], name: &str| after(tokens).chantypes.is_channel(name);
        for name in ["#a", "&a", "!a", "#", "#a:*.jp"] {
            assert!(is(&[], name), "{name}");
        }
        assert!(!is(&[], "+a"));
        assert!(is(&["CHANTYPES=&#+!"], "+a"));
        assert!(!is(&["CHANTYPES=#"], "&a"));
        assert!(is(&["CHANTYPES=#", "-CHANTYPES"], "&a"));
        for name in ["", "a", "#a b", "#a,b", "#\u{7}"] {
            assert!(!is(&["CHANTYPES=#"], name), "{name:?}");
        }
        // Announced empty, or with nothing supported: no channel. Withdrawn
        // or not announced: the defaults.
        for tokens in [["CHANTYPES="], ["CHANTYPES"], ["CHANTYPES=abc"]] {
            assert!(!is(&tokens, "#a"), "{tokens:?}");
            assert!(!is(&tokens, "a"), "{tokens:?}");
        }
        assert!(is(&["CHANTYPES=", "-CHANTYPES"], "#a"));
    }

    fn ranks(letters: &str) -> Ranks {
        let mut held = Ranks::default();
        letters.chars().for_each(|letter| held.set(letter, true));
        held
    }

    #[test]
    fn prefix_gives_the_symbols_and_their_order() {
        let prefixes = after(&["PREFIX=(Yqov)!.@+"]).prefixes;
        let (nick, held) = prefixes.parse_entry("!.@alice!u@h").unwrap();
        assert_eq!(nick, "alice");
        assert_eq!(prefixes.symbol(held), Some('!'));
        assert_eq!(prefixes.symbol(ranks("qv")), Some('.'));
        assert_eq!(prefixes.symbol(ranks("v")), Some('+'));
        assert!(prefixes.is_privileged(ranks("o")));
        assert!(!prefixes.is_privileged(ranks("v")));
        // A symbol the server does not announce is part of the nickname.
        assert_eq!(prefixes.parse_entry("~bob").unwrap().0, "~bob");
        // A symbol a nickname could start with stays apart from the name.
        let prefixes = after(&["PREFIX=(qov)^@+"]).prefixes;
        let (nick, held) = prefixes.parse_entry("^carol").unwrap();
        assert_eq!((nick, prefixes.symbol(held)), ("carol", Some('^')));
        let member = prefixes.member(nick, held);
        assert_eq!((member.label().as_ref(), member.operator), ("^carol", true));
    }

    #[test]
    fn prefix_is_replaced_withdrawn_and_bounded() {
        let default = Prefixes::default();
        assert_eq!(default.symbol(ranks("qov")), Some('~'));
        assert_eq!(after(&["PREFIX=(ov)@+", "-PREFIX"]).prefixes, default);
        // Unreadable values change nothing.
        for bad in ["PREFIX=ov@+", "PREFIX=(ov)@", "PREFIX=(o1)@+"] {
            assert_eq!(after(&[bad]).prefixes, default, "{bad}");
        }
        assert_eq!(after(&["PREFIX="]).prefixes.symbol(ranks("o")), None);
        let many = format!("PREFIX=({}){}", "a".repeat(100), "@".repeat(100));
        assert_eq!(after(&[&many]).prefixes.ranks().len(), MAX_RANKS);
    }

    #[test]
    fn only_the_middle_parameters_are_tokens_and_escapes_are_read() {
        // A one-word description is not a token.
        let mut isupport = Isupport::default();
        isupport.apply(&":s 005 me CHANTYPES=#+ :CHANTYPES".parse().unwrap());
        assert!(isupport.chantypes.is_channel("#a"));
        assert!(isupport.chantypes.is_channel("+a"));
        isupport.apply(&":s 005 me NETWORK=x :-CHANTYPES".parse().unwrap());
        assert!(isupport.chantypes.is_channel("+a"));

        let prefixes = after(&["PREFIX=(ov)@\\x3D"]).prefixes;
        assert_eq!(prefixes.symbol(ranks("v")), Some('='));
        assert!(after(&["CHANTYPES=\\x23"]).chantypes.is_channel("#a"));
        // Not an escape, or not ASCII: left as written.
        for value in ["a\\x", "\\x4", "\\x+1", "\\xzz", "\\xFF", "\\xé"] {
            assert_eq!(unescape(value), value, "{value}");
        }
        assert_eq!(unescape("a\\x20b\\x5Cx41"), "a b\\x41");
    }

    #[test]
    fn modes_are_paired_by_prefix_and_chanmodes() {
        let pairs = |tokens: &[&str], line: &str| {
            let message: Message = line.parse().unwrap();
            let Command::ChannelMODE(_, modes) = &message.command else {
                panic!("not a channel MODE");
            };
            after(tokens).mode_changes(modes).map(|changes| {
                changes
                    .into_iter()
                    .map(|change| (change.letter, change.argument))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(pairs(&[], ":s MODE #a +h bob"), None);
        assert_eq!(
            pairs(&["PREFIX=(ohv)@%+"], ":s MODE #a +h bob"),
            Some(vec![('h', Some("bob".into()))])
        );
    }
}
