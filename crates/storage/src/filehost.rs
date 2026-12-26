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

/// An approved announced destination. It holds for this endpoint, announced
/// by this IRC host, sent this authentication as this user, and nothing else:
/// a changed host, announcement, SASL mechanism or account asks again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileHostApproval {
    /// The IRC host it was given on. An approval saved before this was
    /// recorded reads as empty, which is no server's: it is asked again.
    #[serde(default)]
    pub irc_host: String,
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
        // Credentials belong in the store, so a URL holding one (from an
        // older version, a hand edit or an import) is never written back
        // or exported. The mode and destination stay, and uploads to it
        // stay refused until the user corrects it.
        // The length limit is on the text as read. Removing the credential
        // can make it longer (`removed@`, percent encoding); that must not
        // empty the URL, which would send images somewhere else.
        if self.url.len() > MAX_FILEHOST_TEXT {
            self.url.clear();
        }
        if let Some(url) = cayenchat_model::uri::without_credentials(self.url.trim()) {
            self.url = if url.len() > MAX_FILEHOST_TEXT {
                cayenchat_model::uri::UNKNOWN_REMOVED_URL.to_owned()
            } else {
                url
            };
        }
        if self.username.len() > MAX_FILEHOST_TEXT {
            self.username.clear();
        }
        if self.approval.as_ref().is_some_and(|a| {
            a.endpoint.len() > MAX_FILEHOST_TEXT
                || a.username.len() > MAX_FILEHOST_TEXT
                // An announced URL with a credential is refused at upload
                // anyway, so its approval is not worth keeping.
                || cayenchat_model::uri::without_credentials(&a.endpoint).is_some()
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
    /// The IRC host an announced endpoint came from; empty for a manual one.
    pub irc_host: String,
    pub endpoint: String,
    pub auth: FileHostAuth,
    /// The Basic user name; empty otherwise.
    pub username: String,
    /// The store entry holding the password or token; `None` without
    /// authentication.
    pub secret: Option<SecretKey>,
    /// The server announced the endpoint, so it is used only once the user
    /// approves it ([`ServerProfile::filehost_approved`]).
    pub announced: bool,
    /// SASL is on with a mechanism that has no HTTP counterpart: the
    /// announced endpoint gets no credentials, and the user is told so.
    pub unsupported_sasl: Option<SaslMechanism>,
}

impl ServerProfile {
    /// The upload destination given what the server announces now; the
    /// caller passes only what a connection to this profile's host announced.
    /// `None` when FILEHOST is off, nothing is announced, or no manual
    /// endpoint is entered. The endpoint is not checked here: `upload::post_filehost`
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
                    irc_host: String::new(),
                    endpoint: endpoint.to_owned(),
                    auth: settings.auth,
                    username: if settings.auth == FileHostAuth::Basic {
                        settings.username.clone()
                    } else {
                        String::new()
                    },
                    secret,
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
                    irc_host: self.host.clone(),
                    endpoint: endpoint.to_owned(),
                    auth,
                    username,
                    secret,
                    announced: true,
                    unsupported_sasl: matches!(derived, Some(None)).then_some(self.sasl_mechanism),
                })
            }
        }
    }

    /// Whether `plan` may be used without asking: a manual endpoint always,
    /// an announced one once approved on this profile's host with this
    /// authentication and user.
    pub fn filehost_approved(&self, plan: &FileHostPlan) -> bool {
        !plan.announced
            || self.filehost.approval.as_ref().is_some_and(|approval| {
                !self.host_differs(&approval.irc_host)
                    && approval.endpoint == plan.endpoint
                    && approval.auth == plan.auth
                    && approval.username == plan.username
            })
    }

    /// Records that the user approved `plan`, after they were shown its
    /// endpoint and whether credentials go with it. Replaces an earlier
    /// approval.
    pub fn approve_filehost(&mut self, plan: &FileHostPlan) {
        if plan.announced {
            // The host of the offer, not this copy's: another client may
            // have moved the server since.
            self.filehost.approval = Some(FileHostApproval {
                irc_host: plan.irc_host.clone(),
                endpoint: plan.endpoint.clone(),
                auth: plan.auth,
                username: plan.username.clone(),
            });
        }
    }

    /// Drops FILEHOST values a settings file should not hold, among them an
    /// approval given on another host, so returning to that host asks again.
    pub(crate) fn clean_filehost(&mut self) {
        self.filehost.clean();
        if self
            .filehost
            .approval
            .as_ref()
            .is_some_and(|approval| self.host_differs(&approval.irc_host))
        {
            self.filehost.approval = None;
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
        let mut profile = ServerProfile::default();
        assert_eq!(profile.filehost_plan(None), None);
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        assert_eq!((plan.endpoint.as_str(), plan.announced), (AUTO, true));

        profile.filehost.mode = FileHostMode::Manual;
        profile.filehost.url = " https://manual.example/u ".into();
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        assert_eq!(plan.endpoint, "https://manual.example/u");
        assert!(!plan.announced && profile.filehost_approved(&plan));
        assert_eq!(profile.filehost_plan(None).unwrap(), plan);
        // An empty manual endpoint is none, and the announcement does not
        // stand in for it. Any other value goes to the upload, which checks
        // it where it is used.
        profile.filehost.url = "  ".into();
        assert_eq!(profile.filehost_plan(Some(AUTO)), None);

        profile.filehost.url = "https://manual.example/u".into();
        profile.filehost.mode = FileHostMode::Disabled;
        assert_eq!(profile.filehost_plan(Some(AUTO)), None);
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
    fn approval_holds_on_the_irc_host_it_was_given_on() {
        let mut profile = plain_profile();
        profile.host = "irc.a.example".into();
        let plan = profile.filehost_plan(Some(AUTO)).unwrap();
        profile.approve_filehost(&plan);
        // Spaces and case do not make another host.
        profile.host = " IRC.A.example ".into();
        assert!(profile.filehost_approved(&profile.filehost_plan(Some(AUTO)).unwrap()));

        profile.host = "irc.b.example".into();
        let moved = profile.filehost_plan(Some(AUTO)).unwrap();
        assert!(!profile.filehost_approved(&moved));
        // Approving again binds it to the new host.
        profile.approve_filehost(&moved);
        assert!(profile.filehost_approved(&moved));
        profile.host = "irc.a.example".into();
        assert!(!profile.filehost_approved(&profile.filehost_plan(Some(AUTO)).unwrap()));

        // An offer made before another client moved the server does not
        // approve anything for the new host.
        profile.host = "irc.b.example".into();
        profile.approve_filehost(&plan);
        assert!(!profile.filehost_approved(&profile.filehost_plan(Some(AUTO)).unwrap()));
    }

    #[test]
    fn a_saved_approval_of_another_or_unknown_host_is_dropped_on_read() {
        let mut settings = Settings::default();
        let mut server = ServerProfile::new("a".into(), "a.example");
        let plan = server.filehost_plan(Some(AUTO)).unwrap();
        server.approve_filehost(&plan);
        settings.servers = vec![server];
        let read = |settings: &Settings| {
            let bytes = serde_json::to_vec(settings).unwrap();
            let read = crate::parse_settings(&bytes, "").unwrap();
            read.profile("a").unwrap().filehost.approval.clone()
        };
        assert!(read(&settings).is_some());

        // The host was changed and saved; returning to it asks again.
        settings.servers[0].host = "b.example".into();
        assert_eq!(read(&settings), None);

        // An approval saved before the host was recorded.
        settings.servers[0].host = "a.example".into();
        let mut value = serde_json::to_value(&settings).unwrap();
        value["servers"][0]["filehost"]["approval"]
            .as_object_mut()
            .unwrap()
            .remove("irc_host");
        let old: Settings = serde_json::from_value(value).unwrap();
        assert!(!old.servers[0].filehost_approved(&plan));
        assert_eq!(read(&old), None);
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
                irc_host: String::new(),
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
