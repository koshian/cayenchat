// SPDX-License-Identifier: MPL-2.0
//! The local `/help` command: a list of the main commands in the server
//! log. It is never sent to the server.

/// What a `/help` line asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// The command list.
    List,
    /// Arguments were given; there is no topic help.
    Usage,
}

/// The request in `line` if it is a `/help` command (any case); `None` for
/// every other line, `/helper` included.
pub fn parse(line: &str) -> Option<Request> {
    let rest = line.trim().strip_prefix('/')?;
    let (word, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    word.eq_ignore_ascii_case("help").then(|| {
        if rest.trim().is_empty() {
            Request::List
        } else {
            Request::Usage
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_help_word_matches() {
        assert_eq!(parse("/help"), Some(Request::List));
        assert_eq!(parse("  /HeLp  "), Some(Request::List));
        assert_eq!(parse("/help topic"), Some(Request::Usage));
        assert_eq!(parse("/help keys now"), Some(Request::Usage));
        assert_eq!(parse("/helper"), None);
        assert_eq!(parse("/helpme x"), None);
        assert_eq!(parse("help"), None);
        assert_eq!(parse("/raw help"), None);
        assert_eq!(parse("/msg bob /help"), None);
    }
}
