// SPDX-License-Identifier: MPL-2.0
//! The one place that reads an `http(s)` origin or an authority.
//!
//! The reverse-proxy setting, the `Host` and `Origin` headers and the
//! absolute-form request target are all turned into an [`Origin`] here and
//! compared as values: scheme, lower-cased host and effective port. An omitted
//! default port is the same value as the explicit one. Anything that is not
//! exactly `host`, `host:port`, `[ipv6]` or `[ipv6]:port` (user information,
//! signs, empty or non-digit ports, text after a bracketed host) has no
//! `Origin`, so no caller can accept it by a looser reading.

use std::{collections::HashSet, net::Ipv6Addr};

pub(crate) const MAX_PROXY_ORIGINS: usize = 32;
pub(crate) const MAX_PROXY_ORIGINS_BYTES: usize = 8 * 1024;
const MAX_PROXY_ORIGIN_BYTES: usize = 256;
const MAX_HOST_BYTES: usize = 253;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Origin {
    https: bool,
    host: String,
    port: u16,
}

impl Origin {
    /// An origin written as `http://authority` or `https://authority`, with
    /// nothing after the authority.
    pub(crate) fn parse(origin: &str) -> Option<Self> {
        let (https, authority) = match origin.split_once("://")? {
            ("http", authority) => (false, authority),
            ("https", authority) => (true, authority),
            _ => return None,
        };
        Self::from_authority(https, authority)
    }

    /// The origin an authority names under `scheme` (case-insensitive).
    pub(crate) fn from_scheme_and_authority(scheme: &str, authority: &str) -> Option<Self> {
        let https = if scheme.eq_ignore_ascii_case("https") {
            true
        } else if scheme.eq_ignore_ascii_case("http") {
            false
        } else {
            return None;
        };
        Self::from_authority(https, authority)
    }

    /// The origin `authority` names when the scheme is that of `self`; used to
    /// read a `Host` header, which carries no scheme of its own.
    pub(crate) fn same_scheme_authority(&self, authority: &str) -> Option<Self> {
        Self::from_authority(self.https, authority)
    }

    fn from_authority(https: bool, authority: &str) -> Option<Self> {
        let default_port = if https { 443 } else { 80 };
        let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
            let (address, rest) = rest.split_once(']')?;
            let address: Ipv6Addr = address.parse().ok()?;
            (format!("[{address}]"), port(rest, default_port)?)
        } else {
            let (host, rest) = match authority.find(':') {
                Some(colon) => authority.split_at(colon),
                None => (authority, ""),
            };
            if host.is_empty()
                || host.len() > MAX_HOST_BYTES
                || !host
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
            {
                return None;
            }
            (host.to_ascii_lowercase(), port(rest, default_port)?)
        };
        Some(Self { https, host, port })
    }
}

/// `rest` is what follows the host: nothing, or `:` and one to five digits.
fn port(rest: &str, default_port: u16) -> Option<u16> {
    if rest.is_empty() {
        return Some(default_port);
    }
    let digits = rest.strip_prefix(':')?;
    if digits.is_empty() || digits.len() > 5 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|port| *port != 0)
}

/// Parses and bounds the comma-separated reverse-proxy origin preference.
pub fn parse_proxy_origins(value: &str) -> Result<Vec<Origin>, String> {
    if value.len() > MAX_PROXY_ORIGINS_BYTES {
        return Err("reverse proxy origin list is too long".into());
    }
    let mut unique = HashSet::new();
    let mut origins = Vec::new();
    for text in value
        .split(',')
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        let origin = (text.len() <= MAX_PROXY_ORIGIN_BYTES)
            .then(|| Origin::parse(text))
            .flatten()
            .filter(|origin| unique.insert(origin.clone()))
            .filter(|_| origins.len() < MAX_PROXY_ORIGINS)
            .ok_or("reverse proxy origins must be at most 32 distinct exact HTTP(S) origins")?;
        origins.push(origin);
    }
    Ok(origins)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_origin_is_scheme_host_and_effective_port() {
        let origin = Origin::parse("https://Proxy.Example").unwrap();
        assert_eq!(Origin::parse("https://proxy.example:443").unwrap(), origin);
        assert_eq!(
            origin.same_scheme_authority("PROXY.example:443").unwrap(),
            origin
        );
        assert_ne!(Origin::parse("http://proxy.example").unwrap(), origin);
        assert_ne!(Origin::parse("https://proxy.example:444").unwrap(), origin);
        assert_eq!(
            Origin::parse("http://[::1]:8080").unwrap(),
            Origin::from_scheme_and_authority("HTTP", "[0:0:0:0:0:0:0:1]:8080").unwrap()
        );
    }

    #[test]
    fn only_complete_authorities_have_an_origin() {
        for text in [
            "http://user@proxy.example",
            "http://proxy.example:",
            "http://proxy.example:+80",
            "http://proxy.example:0",
            "http://proxy.example:99999",
            "http://proxy.example:80:80",
            "http://proxy.example:8o",
            "http://proxy.example/path",
            "http://proxy.example?query",
            "http://proxy.example#fragment",
            "http://[::1]x:80",
            "http://[::1]junk",
            "http://[::1",
            "http://[not-an-address]",
            "http://",
            "http://:80",
            "ftp://proxy.example",
            "proxy.example",
        ] {
            assert!(Origin::parse(text).is_none(), "{text}");
        }
        assert!(Origin::from_scheme_and_authority("ftp", "proxy.example").is_none());
    }

    #[test]
    fn proxy_origin_configuration_is_strict() {
        assert_eq!(
            parse_proxy_origins(" http://one.example:8080, https://two.example ")
                .unwrap()
                .len(),
            2
        );
        assert!(parse_proxy_origins("").unwrap().is_empty());
        assert!(parse_proxy_origins(&"x".repeat(MAX_PROXY_ORIGINS_BYTES + 1)).is_err());
        let too_many = (0..=MAX_PROXY_ORIGINS)
            .map(|number| format!("http://proxy{number}.example"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse_proxy_origins(&too_many).is_err());
        assert!(parse_proxy_origins("http://same.example,http://same.example").is_err());
        assert!(parse_proxy_origins("http://same.example,http://SAME.example:80").is_err());
        assert!(parse_proxy_origins("http://one.example:+80").is_err());
    }
}
