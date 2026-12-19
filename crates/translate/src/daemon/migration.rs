// SPDX-License-Identifier: MPL-2.0
//! Moving the external server of the products' older settings into the
//! service (D131). Before, CayenChat and Cayenslate each kept an address, a
//! model and an API key of their own. The service starts with none: nothing
//! is taken over by itself in the order the products start. A product reads
//! its own older settings, asks [`decide_migration`] and, on the user's
//! choice, hands one of them to [`Client::adopt_server`]. The older values and
//! keys are left where they are, so the user's IRC credentials and the keys of
//! the other product are never touched or reused.

use cayenchat_storage::{Secret, translation_key_for};

use super::{Client, ServerState, ServerUpdate};
use crate::Error;
use crate::openai;

/// The external server one product had set before the service held it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LegacyServer {
    /// Which product's setting it is, as the user knows it ("CayenChat").
    pub product: String,
    pub url: String,
    pub model: String,
}

impl LegacyServer {
    fn usable(&self) -> bool {
        !self.model.trim().is_empty() && openai::check_server_url(&self.url).is_ok()
    }

    /// The same server: the same destination and model.
    fn same_as(&self, other: &Self) -> bool {
        openai::destination(&self.url) == openai::destination(&other.url)
            && self.model.trim() == other.model.trim()
    }
}

/// What to do with the older settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Nothing to move: the service has a server already, or no product had
    /// a usable one.
    Keep,
    /// Exactly one server was set (or all that were set are the same): move
    /// it. No other product's value is involved.
    Adopt(LegacyServer),
    /// The products' servers differ: the user chooses one, or none. None is
    /// taken in the meantime.
    Choose(Vec<LegacyServer>),
}

/// Decides from the service's `current` server and the products' older ones.
/// A server the service holds is never replaced by an older one.
pub fn decide_migration(current: &ServerState, legacy: &[LegacyServer]) -> Decision {
    if !current.server.url.is_empty() {
        return Decision::Keep;
    }
    let mut distinct: Vec<LegacyServer> = Vec::new();
    for server in legacy.iter().filter(|server| server.usable()) {
        match distinct.iter().find(|seen| seen.same_as(server)) {
            Some(_) => {}
            None => distinct.push(server.clone()),
        }
    }
    match distinct.len() {
        0 => Decision::Keep,
        1 => Decision::Adopt(distinct.remove(0)),
        _ => Decision::Choose(distinct),
    }
}

impl Client {
    /// Makes `chosen` the service's server. `key` is the key of the same
    /// product's older settings, if one is saved: it is carried over only if
    /// it was saved for this address. The older settings and keys stay as they
    /// are.
    pub fn adopt_server(
        &self,
        chosen: &LegacyServer,
        key: Option<&Secret>,
    ) -> Result<ServerState, Error> {
        let url = chosen.url.trim();
        let mut state = self.change_server(ServerUpdate {
            url: Some(url.to_owned()),
            model: Some(chosen.model.trim().to_owned()),
        })?;
        if let Some(key) = key.and_then(|secret| translation_key_for(secret, url)) {
            state = self.save_server_key(url, key)?;
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::ServerSettings;

    fn legacy(product: &str, url: &str, model: &str) -> LegacyServer {
        LegacyServer {
            product: product.into(),
            url: url.into(),
            model: model.into(),
        }
    }

    fn state(url: &str) -> ServerState {
        ServerState {
            server: ServerSettings {
                url: url.into(),
                model: String::new(),
            },
            ..ServerState::default()
        }
    }

    #[test]
    fn a_server_the_service_holds_is_kept() {
        let older = [legacy("CayenChat", "https://a.example/v1", "m")];
        assert_eq!(
            decide_migration(&state("https://b.example/v1"), &older),
            Decision::Keep
        );
    }

    #[test]
    fn one_server_is_moved_without_asking() {
        let chat = legacy("CayenChat", "https://a.example/v1", "m");
        let unusable = legacy("Cayenslate", "http://remote.example", "m");
        assert_eq!(
            decide_migration(&state(""), &[chat.clone(), unusable]),
            Decision::Adopt(chat.clone())
        );
        // The same server in both: the same destination, however written.
        let slate = legacy("Cayenslate", " HTTPS://A.example:443/v1 ", "m");
        assert_eq!(
            decide_migration(&state(""), &[chat.clone(), slate]),
            Decision::Adopt(chat)
        );
        assert_eq!(decide_migration(&state(""), &[]), Decision::Keep);
    }

    #[test]
    fn servers_that_differ_are_the_users_to_choose_whatever_the_order() {
        let chat = legacy("CayenChat", "https://a.example/v1", "m");
        let slate = legacy("Cayenslate", "https://b.example/v1", "m");
        let Decision::Choose(first) = decide_migration(&state(""), &[chat.clone(), slate.clone()])
        else {
            panic!("a choice");
        };
        let Decision::Choose(second) = decide_migration(&state(""), &[slate.clone(), chat.clone()])
        else {
            panic!("a choice");
        };
        assert_eq!(first, [chat.clone(), slate.clone()]);
        assert_eq!(second, [slate, chat.clone()]);
        // Another model of one server is another choice.
        let other_model = legacy("Cayenslate", "https://a.example/v1", "n");
        assert!(matches!(
            decide_migration(&state(""), &[chat, other_model]),
            Decision::Choose(_)
        ));
    }
}
