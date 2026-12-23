// SPDX-License-Identifier: MPL-2.0
//! The FILEHOST settings of one server profile (#1395): where uploads go,
//! which HTTP authentication they carry and which announced destination the
//! user approved. The secrets themselves are in [`crate::credentials`].

use serde::{Deserialize, Serialize};

use crate::{SaslMechanism, SecretKey, ServerProfile};

/// Longest endpoint URL or user name kept; a longer value in a file is
/// dropped.
pub const MAX_FILEHOST_TEXT: usize = 2048;

/// Where a connection's FILEHOST uploads go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileHostMode {
    /// The endpoint the server announces, approved by the user first.
    #[default]
    Automatic,
    /// The endpoint entered in the settings, which wins over an
    /// announcement.
    Manual,
    /// No FILEHOST uploads on this connection.
    Disabled,
}

impl FileHostMode {
    pub const ALL: [Self; 3] = [Self::Automatic, Self::Manual, Self::Disabled];
}

/// The HTTP authentication an upload carries.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileHostAuth {
    #[default]
    None,
    Basic,
    Bearer,
}

impl FileHostAuth {
    pub const ALL: [Self; 3] = [Self::None, Self::Basic, Self::Bearer];
}

/// An approved announced destination. It holds for this endpoint, sent this
/// authentication as this user, and nothing else: a changed announcement,
/// SASL mechanism or account asks again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHostApproval {
    pub endpoint: String,
    pub auth: FileHostAuth,
    #[serde(default)]
    pub username: String,
}

/// The FILEHOST settings of a profile. Added without a version change;
/// files without them read as automatic discovery with nothing approved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileHostSettings {
    pub mode: FileHostMode,
    /// Prefer this connection's FILEHOST to the application-wide image host.
    pub prefer_for_images: bool,
    /// Remove image metadata before sending to FILEHOST; enabled by default.
    pub strip_image_metadata: bool,
    /// The endpoint used in [`FileHostMode::Manual`]; kept while another
    /// mode is chosen.
    pub url: String,
    /// The authentication sent to the manual endpoint. An announced
    /// endpoint never gets these credentials.
    pub auth: FileHostAuth,
    /// The Basic user name for the manual endpoint (not a secret).
    pub username: String,
    /// Notes that the store holds the manual Basic password or Bearer
    /// token. Only notes, as `server_saved` is; the store decides.
    pub basic_saved: bool,
    pub bearer_saved: bool,
    pub approval: Option<FileHostApproval>,
}

impl Default for FileHostSettings {
    fn default() -> Self {
        Self {
            mode: FileHostMode::Automatic,
            prefer_for_images: false,
            strip_image_metadata: true,
            url: String::new(),
            auth: FileHostAuth::None,
            username: String::new(),
            basic_saved: false,
            bearer_saved: false,
            approval: None,
        }
    }
}

impl FileHostSettings {
    /// Drops values a settings file should not hold.
    pub(crate) fn clean(&mut self) {
        if self.url.len() > MAX_FILEHOST_TEXT {
            self.url.clear();
        }
        if self.username.len() > MAX_FILEHOST_TEXT {
            self.username.clear();
        }
        if self.approval.as_ref().is_some_and(|a| {
            a.endpoint.len() > MAX_FILEHOST_TEXT || a.username.len() > MAX_FILEHOST_TEXT
        }) {
            self.approval = None;
        }
    }
}

/// The HTTP authentication a SASL mechanism's credentials stand for, if
/// any. PLAIN's account and password are HTTP Basic; OAUTHBEARER's token
/// would be HTTP Bearer, but this client has no such mechanism. Other
/// mechanisms never send their secret, so nothing is derived from them.
pub fn sasl_http_auth(mechanism: SaslMechanism) -> Option<FileHostAuth> {
    match mechanism {
        SaslMechanism::Plain => Some(FileHostAuth::Basic),
        SaslMechanism::ScramSha1
        | SaslMechanism::ScramSha256
        | SaslMechanism::ScramSha512
        | SaslMechanism::EcdsaNist256pChallenge => None,
    }
}

/// Where an upload of this connection would go and what it would carry.
/// It holds no secret, only the store entry to read it from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileHostPlan {
    pub endpoint: String,
    pub auth: FileHostAuth,
    /// The Basic user name; empty otherwise.
    pub username: String,
    /// The store entry holding the password or token; `None` without
    /// authentication.
    pub secret: Option<SecretKey>,
    /// IRC destination whose SASL password may be reused for automatic
    /// FILEHOST authentication. Manual FILEHOST credentials ignore it.
    pub irc_destination: crate::credentials::Destination,
    /// The server announced the endpoint, so it is used only once the user
    /// approves it ([`ServerProfile::filehost_approved`]).
    pub announced: bool,
    /// SASL is on with a mechanism that has no HTTP counterpart: the
    /// announced endpoint gets no credentials, and the user is told so.
    pub unsupported_sasl: Option<SaslMechanism>,
}

impl ServerProfile {
    /// The upload destination given what the server announces now. `None`
    /// when FILEHOST is off, nothing is announced, or no manual endpoint is
    /// entered. The endpoint is not checked here: `upload::post_filehost`
    /// turns away anything but a publishable `https` URL.
    pub fn filehost_plan(&self, announced: Option<&str>) -> Option<FileHostPlan> {
        let settings = &self.filehost;
        match settings.mode {
            FileHostMode::Disabled => None,
            FileHostMode::Manual => {
                let endpoint = settings.url.trim();
                if endpoint.is_empty() {
                    return None;
                }
                let secret = match settings.auth {
                    FileHostAuth::None => None,
                    FileHostAuth::Basic => Some(SecretKey::filehost_basic(&self.id)),
                    FileHostAuth::Bearer => Some(SecretKey::filehost_bearer(&self.id)),
                };
                Some(FileHostPlan {
                    endpoint: endpoint.to_owned(),
                    auth: settings.auth,
                    username: if settings.auth == FileHostAuth::Basic {
                        settings.username.clone()
                    } else {
                        String::new()
                    },
                    secret,
                    irc_destination: self.destination(),
                    announced: false,
                    unsupported_sasl: None,
                })
            }
            FileHostMode::Automatic => {
                let endpoint = announced?;
                let derived = self
                    .sasl_enabled
                    .then(|| sasl_http_auth(self.sasl_mechanism));
                let (auth, username, secret) = match derived {
                    Some(Some(FileHostAuth::Basic)) if !self.sasl_username.is_empty() => (
                        FileHostAuth::Basic,
                        self.sasl_username.clone(),
                        Some(self.sasl_password_key()),
                    ),
                    _ => (FileHostAuth::None, String::new(), None),
                };
                Some(FileHostPlan {
                    endpoint: endpoint.to_owned(),
                    auth,
                    username,
                    secret,
                    irc_destination: self.destination(),
                    announced: true,
                    unsupported_sasl: matches!(derived, Some(None)).then_some(self.sasl_mechanism),
                })
            }
        }
    }

    /// Whether `plan` may be used without asking: a manual endpoint always,
    /// an announced one once approved with this authentication and user.
    pub fn filehost_approved(&self, plan: &FileHostPlan) -> bool {
        !plan.announced
            || self.filehost.approval.as_ref().is_some_and(|approval| {
                approval.endpoint == plan.endpoint
                    && approval.auth == plan.auth
                    && approval.username == plan.username
            })
    }

    /// Records that the user approved `plan`, after they were shown its
    /// endpoint and whether credentials go with it. Replaces an earlier
    /// approval.
    pub fn approve_filehost(&mut self, plan: &FileHostPlan) {
        if plan.announced {
            self.filehost.approval = Some(FileHostApproval {
                endpoint: plan.endpoint.clone(),
                auth: plan.auth,
                username: plan.username.clone(),
            });
        }
    }

    pub fn filehost_basic_key(&self) -> SecretKey {
        SecretKey::filehost_basic(&self.id)
    }

    pub fn filehost_bearer_key(&self) -> SecretKey {
        SecretKey::filehost_bearer(&self.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    const AUTO: &str = "https://auto.example/u";

    fn plain_profile() -> ServerProfile {
        ServerProfile {
            sasl_enabled: true,
            sasl_mechanism: SaslMechanism::Plain,
            sasl_username: "acct".into(),
            ..ServerProfile::default()
        }
    }

    #[test]
    fn image_filehost_preferences_default_to_imgbb_and_metadata_removal() {
        let defaults: FileHostSettings = serde_json::from_value(serde_json::json!({})).unwrap();
        assert!(!defaults.prefer_for_images);
        assert!(defaults.strip_image_metadata);

        let restored: FileHostSettings = serde_json::from_value(serde_json::json!({
            "prefer_for_images": true,
            "strip_image_metadata": false
        }))
        .unwrap();
        assert!(restored.prefer_for_images);
        assert!(!restored.strip_image_metadata);
    }

    #[test]
    fn modes_choose_the_endpoint_and_manual_wins_over_the_announcement() {
        let mut profile = ServerProfile {
            host: "IRC.Example".into(),
            use_tls: true,
            verify_tls_certificates: true,
            ..ServerProfile::default()
        };
        assert_eq!(profile.filehost_plan(None), None);
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        assert_eq!((plan.endpoint.as_str(), plan.announced), (AUTO, true));
        assert_eq!(plan.irc_destination.host, "irc.example");
        assert!(plan.irc_destination.tls && plan.irc_destination.verified);

        profile.filehost.mode = FileHostMode::Manual;
        profile.filehost.url = " https://manual.example/u ".into();
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        assert_eq!(plan.endpoint, "https://manual.example/u");
        assert!(!plan.announced && profile.filehost_approved(&plan));
        assert_eq!(profile.filehost_plan(None).unwrap(), plan);
        // An empty manual endpoint is none, and the announcement does not
        // stand in for it. Any other value goes to the upload, which checks
        // it where it is used (`storage` does not depend on `model`).
        profile.filehost.url = "  ".into();
        assert_eq!(profile.filehost_plan(Some(AUTO)), None);

        profile.filehost.url = "https://manual.example/u".into();
        profile.filehost.mode = FileHostMode::Disabled;
        assert_eq!(profile.filehost_plan(Some(AUTO)), None);
    }

    #[test]
    fn automatic_filehost_reuses_only_the_sasl_password_for_its_irc_host() {
        use crate::{CredentialBackendKind, CredentialStore, Secret, credentials::MemoryBackend};
        use std::sync::Arc;

        let mut profile = plain_profile();
        profile.host = "irc.example".into();
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        let key = plan.secret.as_ref().unwrap();
        let store = CredentialStore::with_backend(Arc::new(MemoryBackend::new(
            CredentialBackendKind::System,
        )));
        store.set(key, &Secret::new("legacy-sasl-secret")).unwrap();
        let legacy = store.get_for(key, &plan.irc_destination).unwrap();
        assert!(matches!(legacy, crate::Stored::Unbound(_)));
        assert!(
            legacy.found().is_none(),
            "unapproved legacy value is withheld"
        );
        store
            .bind_unbound_all(
                &[(key.clone(), Secret::new("legacy-sasl-secret"))],
                &plan.irc_destination,
                || true,
            )
            .unwrap();
        store
            .set_for(key, &Secret::new("sasl-secret"), &plan.irc_destination)
            .unwrap();
        assert_eq!(
            store.get_for(key, &plan.irc_destination).unwrap(),
            crate::Stored::Found(Secret::new("sasl-secret"))
        );

        profile.host = "other.example".into();
        let other = profile.filehost_plan(Some(AUTO)).unwrap();
        assert_eq!(
            store.get_for(key, &other.irc_destination).unwrap(),
            crate::Stored::Elsewhere
        );
    }

    #[test]
    fn manual_credentials_use_the_chosen_scheme_and_their_own_entry() {
        let mut profile = plain_profile();
        profile.id = "p".into();
        profile.filehost = FileHostSettings {
            mode: FileHostMode::Manual,
            url: "https://manual.example/u".into(),
            auth: FileHostAuth::Basic,
            username: "me".into(),
            ..FileHostSettings::default()
        };
        let plan = profile.filehost_plan(None).unwrap();
        assert_eq!(plan.auth, FileHostAuth::Basic);
        assert_eq!(plan.username, "me");
        assert_eq!(plan.secret, Some(SecretKey::filehost_basic("p")));

        profile.filehost.auth = FileHostAuth::Bearer;
        let plan = profile.filehost_plan(None).unwrap();
        assert_eq!(plan.username, "");
        assert_eq!(plan.secret, Some(SecretKey::filehost_bearer("p")));

        profile.filehost.auth = FileHostAuth::None;
        assert_eq!(profile.filehost_plan(None).unwrap().secret, None);
    }

    #[test]
    fn an_announced_endpoint_gets_only_matching_sasl_credentials() {
        let mut profile = plain_profile();
        profile.id = "p".into();
        // Manual credentials never go to an announced endpoint.
        profile.filehost.auth = FileHostAuth::Bearer;
        profile.filehost.bearer_saved = true;
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        assert_eq!(plan.auth, FileHostAuth::Basic);
        assert_eq!(plan.username, "acct");
        assert_eq!(plan.secret, Some(SecretKey::sasl_password("p")));
        assert_eq!(plan.unsupported_sasl, None);

        for mechanism in [
            SaslMechanism::ScramSha1,
            SaslMechanism::ScramSha256,
            SaslMechanism::ScramSha512,
            SaslMechanism::EcdsaNist256pChallenge,
        ] {
            profile.sasl_mechanism = mechanism;
            let plan = profile.filehost_plan(Some(AUTO)).unwrap();
            assert_eq!((plan.auth, plan.secret), (FileHostAuth::None, None));
            assert_eq!(plan.unsupported_sasl, Some(mechanism));
        }

        profile.sasl_enabled = false;
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        assert_eq!(
            (plan.auth, plan.unsupported_sasl),
            (FileHostAuth::None, None)
        );
    }

    #[test]
    fn approval_is_bound_to_endpoint_auth_and_user() {
        let mut profile = plain_profile();
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        assert!(!profile.filehost_approved(&plan));
        profile.approve_filehost(&plan);
        assert!(profile.filehost_approved(&plan));

        let moved = profile
            .filehost_plan(Some("https://other.example/u"))
            .unwrap();
        assert!(!profile.filehost_approved(&moved));

        profile.sasl_username = "other".into();
        let other_user = profile.filehost_plan(Some(AUTO)).unwrap();
        assert!(!profile.filehost_approved(&other_user));

        profile.sasl_enabled = false;
        let without_auth = profile.filehost_plan(Some(AUTO)).unwrap();
        assert!(!profile.filehost_approved(&without_auth));
    }

    #[test]
    fn settings_save_reload_and_stay_per_profile() {
        let mut settings = Settings::default();
        let mut a = ServerProfile::new("a".into(), "a.example");
        a.filehost = FileHostSettings {
            mode: FileHostMode::Manual,
            url: "https://a.example/u".into(),
            auth: FileHostAuth::Basic,
            username: "user".into(),
            basic_saved: true,
            ..FileHostSettings::default()
        };
        let mut b = ServerProfile::new("b".into(), "b.example");
        b.sasl_enabled = true;
        let plan = b.filehost_plan(Some(AUTO)).unwrap();
        b.approve_filehost(&plan);
        settings.servers = vec![a.clone(), b.clone()];

        let text = serde_json::to_string(&settings).unwrap();
        let read: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(read.profile("a").unwrap().filehost, a.filehost);
        assert_eq!(read.profile("b").unwrap().filehost, b.filehost);
        assert!(read.profile("a").unwrap().filehost.approval.is_none());
    }

    #[test]
    fn older_files_read_as_automatic_with_nothing_approved() {
        let mut value = serde_json::to_value(ServerProfile {
            filehost: FileHostSettings {
                mode: FileHostMode::Disabled,
                ..FileHostSettings::default()
            },
            ..ServerProfile::default()
        })
        .unwrap();
        value.as_object_mut().unwrap().remove("filehost");
        let profile: ServerProfile = serde_json::from_value(value).unwrap();
        assert_eq!(profile.filehost, FileHostSettings::default());
    }

    #[test]
    fn overlong_values_are_dropped_on_clean() {
        let mut settings = FileHostSettings {
            url: "x".repeat(MAX_FILEHOST_TEXT + 1),
            username: "u".into(),
            approval: Some(FileHostApproval {
                endpoint: "y".repeat(MAX_FILEHOST_TEXT + 1),
                auth: FileHostAuth::None,
                username: String::new(),
            }),
            ..FileHostSettings::default()
        };
        settings.clean();
        assert_eq!(settings.url, "");
        assert_eq!(settings.username, "u");
        assert_eq!(settings.approval, None);
    }
}
