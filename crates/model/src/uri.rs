// SPDX-License-Identifier: MPL-2.0
//! Structural checks of URI references (RFC 3986) received from servers,
//! made before a URL library gets to normalize them into something else.

use std::net::Ipv6Addr;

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
