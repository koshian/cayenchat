// SPDX-License-Identifier: MPL-2.0
//! Structural checks of URI references (RFC 3986) received from servers,
//! made before a URL library gets to normalize them into something else,
//! and the one rule for credentials held in a URL.

use std::net::Ipv6Addr;

use url::Url;

/// Query or fragment parameters that usually carry a credential. Compared
/// case-insensitively, with `-` treated as `_`.
const SECRET_PARAMETERS: [&str; 17] = [
    "access_token",
    "api_key",
    "apikey",
    "auth",
    "code",
    "jwt",
    "key",
    "pass",
    "passwd",
    "password",
    "secret",
    "session",
    "sid",
    "sig",
    "signature",
    "token",
    "x_amz_credential",
];

/// Whether `url` holds a user name, a password or a token-like query or
/// fragment parameter.
pub fn url_has_credentials(url: &Url) -> bool {
    let secret = |name: &str| {
        let name = name.to_ascii_lowercase().replace('-', "_");
        SECRET_PARAMETERS.contains(&name.as_str())
    };
    let fragment_pairs = url
        .fragment()
        .map(|fragment| url::form_urlencoded::parse(fragment.as_bytes()))
        .into_iter()
        .flatten();
    !url.username().is_empty()
        || url.password().is_some()
        || url
            .query_pairs()
            .chain(fragment_pairs)
            .any(|(name, _)| secret(&name))
}

/// The user name marking a URL whose credential was removed.
const REMOVED_USER: &str = "removed";

/// What is kept of a URL when nothing of the entered text can be.
pub const UNKNOWN_REMOVED_URL: &str = "https://removed@invalid.invalid/";

/// Whether `text` is a URL as [`without_credentials`] leaves it. Such a URL
/// is still refused for its user name.
pub fn had_credentials_removed(text: &str) -> bool {
    Url::parse(text).is_ok_and(|url| url.username() == REMOVED_USER)
}

/// What may be kept instead of a URL a user entered, when `text` holds a
/// credential; `None` when it can be kept as it is.
///
/// The result keeps the host and path, without query and fragment, under the
/// user name `removed`. So it still names the same destination, is still
/// refused as a URL with credentials until the user corrects it, and comes
/// out of this function unchanged (`None`). A text that does not parse into a
/// host is not guessed at: if it could hold a credential (`@`, `?`, `#`),
/// nothing of it is kept.
pub fn without_credentials(text: &str) -> Option<String> {
    let replacement = match Url::parse(text) {
        Ok(mut url) if url.has_host() => {
            if !url_has_credentials(&url) {
                return None;
            }
            url.set_query(None);
            url.set_fragment(None);
            match (url.set_username(REMOVED_USER), url.set_password(None)) {
                (Ok(()), Ok(())) => url.into(),
                _ => UNKNOWN_REMOVED_URL.to_owned(),
            }
        }
        _ if text.contains(['@', '?', '#']) => UNKNOWN_REMOVED_URL.to_owned(),
        _ => return None,
    };
    (replacement != text).then_some(replacement)
}

/// Whether `value` is an absolute `https` URI with a host.
pub fn is_https_uri(value: &str) -> bool {
    https_reference(value) == Some(true)
}

/// Whether `value` is a non-empty URI reference that stays an `https` URI
/// with a host once resolved against one: either it has no scheme, or the
/// scheme is `https` followed by an authority. Any authority must name a
/// host. Escapes must be complete, and nothing is left for a parser to
/// repair (`https:/x` and `https:///x` lack the host, a second `#` or a
/// space is not a URI character).
pub fn is_https_reference(value: &str) -> bool {
    https_reference(value).is_some()
}

/// `Some(absolute)` for a reference `is_https_reference` accepts.
fn https_reference(value: &str) -> Option<bool> {
    if value.is_empty() || !escapes_complete(value) {
        return None;
    }
    let (rest, fragment) = value.split_once('#').unwrap_or((value, ""));
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let tail_char = |byte: u8| pchar(byte) || matches!(byte, b'/' | b'?');
    if !fragment.bytes().all(tail_char) || !query.bytes().all(tail_char) {
        return None;
    }
    // A relative reference's first segment has no colon, so one there ends
    // a scheme.
    let first_segment = &rest[..rest.find('/').unwrap_or(rest.len())];
    let (absolute, hierarchy) = match first_segment.split_once(':') {
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("https") => {
            (true, &rest[scheme.len() + 1..])
        }
        Some(_) => return None,
        None => (false, rest),
    };
    let path = match hierarchy.strip_prefix("//") {
        Some(after) => {
            let end = after.find('/').unwrap_or(after.len());
            if !authority_has_host(&after[..end]) {
                return None;
            }
            &after[end..]
        }
        None if absolute => return None,
        None => hierarchy,
    };
    path.bytes()
        .all(|byte| byte == b'/' || pchar(byte))
        .then_some(absolute)
}

/// `[ userinfo "@" ] host [ ":" port ]` with a non-empty host.
fn authority_has_host(authority: &str) -> bool {
    let (userinfo, host_port) = authority.rsplit_once('@').unwrap_or(("", authority));
    if !userinfo
        .bytes()
        .all(|byte| unreserved_or_sub_delim(byte) || byte == b':')
    {
        return false;
    }
    let (host_ok, port) = match host_port.strip_prefix('[') {
        Some(literal) => {
            let Some((address, after)) = literal.split_once(']') else {
                return false;
            };
            let port = match after.strip_prefix(':') {
                Some(port) => port,
                None if after.is_empty() => "",
                None => return false,
            };
            (address.parse::<Ipv6Addr>().is_ok(), port)
        }
        None => {
            let (host, port) = host_port.rsplit_once(':').unwrap_or((host_port, ""));
            (
                !host.is_empty() && host.bytes().all(unreserved_or_sub_delim),
                port,
            )
        }
    };
    host_ok && port.bytes().all(|byte| byte.is_ascii_digit())
}

fn escapes_complete(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.iter().enumerate().all(|(at, &byte)| {
        byte != b'%'
            || bytes
                .get(at + 1..at + 3)
                .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
    })
}

/// `unreserved`, `sub-delims` and the `%` of an escape (checked separately).
fn unreserved_or_sub_delim(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=%".contains(&byte)
}

fn pchar(byte: u8) -> bool {
    unreserved_or_sub_delim(byte) || matches!(byte, b':' | b'@')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_removed_without_changing_the_destination() {
        for (entered, kept) in [
            (
                "https://user:pw@files.example/up",
                "https://removed@files.example/up",
            ),
            (
                "https://:pw@files.example:8443/up",
                "https://removed@files.example:8443/up",
            ),
            (
                "https:user@files.example/up",
                "https://removed@files.example/up",
            ),
            (
                "http://files.example/up?Access-Token=x#key=y",
                "http://removed@files.example/up",
            ),
        ] {
            assert_eq!(
                without_credentials(entered).as_deref(),
                Some(kept),
                "{entered}"
            );
            // What is kept stays as it is, and is still refused.
            assert_eq!(without_credentials(kept), None, "{kept}");
            assert!(url_has_credentials(&Url::parse(kept).unwrap()));
        }
        // Without a host nothing can be told apart, so nothing is kept.
        for entered in [
            "user:pw@files.example/up",
            "//user:pw@files.example",
            "https://user:pw@files.example:999999/",
            "files.example/up?token=x",
        ] {
            assert_eq!(
                without_credentials(entered).as_deref(),
                Some("https://removed@invalid.invalid/"),
                "{entered}"
            );
        }
        for fine in [
            "",
            "https://files.example/up",
            "https://files.example/@up?x=a@b",
            "http://files.example",
            "files.example/up",
            "https://",
        ] {
            assert_eq!(without_credentials(fine), None, "{fine}");
        }
    }

    #[test]
    fn a_reduced_url_is_told_by_its_user_name() {
        assert!(had_credentials_removed(UNKNOWN_REMOVED_URL));
        assert!(had_credentials_removed("https://removed@files.example/up"));
        for other in [
            "",
            "https://files.example/up?next=https://removed@example.org/",
            "https://files.example/://removed@",
        ] {
            assert!(!had_credentials_removed(other), "{other}");
        }
    }

    #[test]
    fn https_references() {
        for good in [
            "/files/1?x=%2F#frag",
            "files/1",
            "../a/b?c#d/e?f",
            "//cdn.example/f",
            "https://cdn.example/f",
            "HTTPS://user:pw@cdn.example:443/f",
            "https://[2001:db8::1]:443/f",
            "https://cdn.example",
        ] {
            assert!(is_https_reference(good), "{good:?}");
        }
        for bad in [
            "",
            "a b",
            "%",
            "%4",
            "/bad%zz",
            "\u{e9}",
            "a\"b",
            "a<b",
            "https:/file",
            "https:///cdn.example/f",
            "https:",
            "https://",
            "//",
            "///x",
            "http://cdn.example/f",
            "ftp:x",
            "/file#one#two",
            "/[x]",
            "https://[nothex]/f",
            "https://cdn.example:44x/f",
            "https://cdn.example]/f",
        ] {
            assert!(!is_https_reference(bad), "{bad:?}");
        }
        assert!(is_https_uri("https://h/"));
        assert!(!is_https_uri("//h/"));
        assert!(!is_https_uri("https:///"));
    }
}
