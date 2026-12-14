// SPDX-License-Identifier: MPL-2.0
//! Protocol-independent, read-only state exposed to external presentations.

use cayenchat_model::{Member, Message, Provenance};

use crate::{AppState, ConnectionStatus, DIAGNOSTIC_SENDER};

/// Current display state without host configuration or protocol identifiers.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Snapshot {
    pub networks: Vec<NetworkSnapshot>,
    pub conversations: Vec<ConversationSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct NetworkSnapshot {
    pub id: u32,
    pub name: String,
    pub status: NetworkStatus,
    pub messages: Vec<MessageSnapshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "state", content = "reason", rename_all = "snake_case")]
pub enum NetworkStatus {
    Connecting,
    SigningIn,
    Online,
    Disconnected(String),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ConversationSnapshot {
    pub id: u32,
    pub network_id: u32,
    pub kind: ConversationType,
    pub name: String,
    pub topic: String,
    pub mode_label: Option<String>,
    pub members: Vec<MemberSnapshot>,
    pub messages: Vec<MessageSnapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationType {
    Channel,
    Private,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MemberSnapshot {
    pub nickname: String,
    pub symbol: Option<char>,
    pub operator: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MessageSnapshot {
    pub time: String,
    /// Decimal string preserves the full sequence in JavaScript and other
    /// consumers whose JSON number type is IEEE-754 binary64.
    pub sequence: String,
    pub sender: String,
    pub text: String,
    pub activity: bool,
    pub alert: bool,
    pub notice: bool,
    pub action: bool,
    pub delivery_failed: bool,
}

impl AppState {
    /// Copies only values needed to render network and conversation views.
    pub fn web_snapshot(&self) -> Snapshot {
        Snapshot {
            networks: self
                .networks()
                .iter()
                .map(|network| {
                    let status = match self.status(network.id) {
                        Some(ConnectionStatus::Connecting) => NetworkStatus::Connecting,
                        Some(ConnectionStatus::SigningIn) => NetworkStatus::SigningIn,
                        Some(ConnectionStatus::Online) => NetworkStatus::Online,
                        Some(ConnectionStatus::Disconnected(reason)) => {
                            NetworkStatus::Disconnected(reason.clone())
                        }
                        None => NetworkStatus::Disconnected("Not connected".into()),
                    };
                    NetworkSnapshot {
                        id: network.id.0,
                        // Network names can be populated from connection settings
                        // (including the server address). Do not expose them here.
                        name: format!("Network {}", network.id.0),
                        status,
                        messages: self
                            .server_messages(network.id)
                            .iter()
                            .filter(|message| {
                                message.provenance != Provenance::LocalOnly
                                    && message.sender != DIAGNOSTIC_SENDER
                            })
                            .map(message)
                            .collect(),
                    }
                })
                .collect(),
            conversations: self
                .conversations()
                .iter()
                .map(|conversation| ConversationSnapshot {
                    id: conversation.id.0,
                    network_id: conversation.network.0,
                    kind: if conversation.is_private() {
                        ConversationType::Private
                    } else {
                        ConversationType::Channel
                    },
                    name: conversation.name.clone(),
                    topic: conversation.topic.clone(),
                    mode_label: conversation.mode_label.clone(),
                    members: conversation.members.iter().map(member_snapshot).collect(),
                    messages: conversation
                        .messages
                        .iter()
                        .filter(|message| message.provenance != Provenance::LocalOnly)
                        .map(message)
                        .collect(),
                })
                .collect(),
        }
    }
}

fn member_snapshot(member: &Member) -> MemberSnapshot {
    MemberSnapshot {
        nickname: member.nickname.clone(),
        symbol: member.symbol,
        operator: member.operator,
    }
}

fn message(message: &Message) -> MessageSnapshot {
    MessageSnapshot {
        time: message.time.to_string(),
        sequence: message.sequence.to_string(),
        sender: message.sender.clone(),
        text: message.text.clone(),
        activity: message.activity,
        alert: message.alert,
        notice: message.notice,
        action: message.action,
        delivery_failed: message.delivery_failed,
    }
}

#[cfg(test)]
mod tests {
    use cayenchat_model::{Member, NetworkId, Provenance, names::NameRule};

    use crate::{AppState, ConnectionStatus, Kind, MessageMeta, Missing, NetworkConfig, Unread};

    #[test]
    fn snapshot_maps_display_fields_and_omits_protocol_and_host_values() {
        let network = NetworkId(7);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "irc.secret.example:6697 (TLS)".into(),
            channels: vec!["#room".into()],
            name_rule: NameRule::EXACT,
        }]);
        state.set_status(network, ConnectionStatus::Online);
        state.set_topic(network, "#room", "Welcome");
        state.set_members(
            network,
            "#room",
            vec![Member {
                nickname: "alice".into(),
                symbol: Some('@'),
                operator: true,
            }],
        );
        let id = state.conversations()[0].id;
        state.append_conversation_message(
            id,
            "alice",
            "hello",
            Kind::Message,
            MessageMeta {
                account: Some(cayenchat_model::ServicesAccount::new("private-account").unwrap()),
                native_id: Some(cayenchat_model::NativeMessageId::new("private-msgid").unwrap()),
                provenance: Provenance::Live,
                ..MessageMeta::default()
            },
            Unread::Leave,
        );
        state.append_diagnostic_message(
            network,
            "irc.secret.example:6697 TLS transcript PRIVMSG".into(),
        );
        state.append_server_message(network, "Server notice".into());
        state.append_local_server_message(
            network,
            "conversation log failed at /home/private/chatlogs".into(),
        );
        state.append_local_server_message(
            network,
            "METADATA #room avatar https://private.example/avatar".into(),
        );
        state.append_local_conversation_activity(
            id,
            "#room charset: ISO-2022-JP (saved channel setting)".into(),
        );
        state.append_conversation_activity(id, "Alice joined #room".into());

        // A private conversation's folded peer key must not cross the boundary.
        let private_id = state
            .private_conversation(network, "secret-peer-key", "bob", Missing::Create)
            .unwrap();
        state.append_conversation_message(
            private_id,
            "bob",
            "private text",
            Kind::Message,
            MessageMeta::default(),
            Unread::Leave,
        );

        let snapshot = state.web_snapshot();
        assert_eq!(snapshot.networks[0].status, super::NetworkStatus::Online);
        assert_eq!(snapshot.networks[0].name, "Network 7");
        assert_eq!(snapshot.conversations[0].name, "#room");
        assert_eq!(snapshot.conversations[0].topic, "Welcome");
        assert_eq!(snapshot.conversations[0].members[0].nickname, "alice");
        assert_eq!(snapshot.conversations[0].messages[0].text, "hello");
        let json = serde_json::to_value(&snapshot).unwrap();
        let serialized = json.to_string();
        assert_eq!(json["networks"][0]["status"]["state"], "online");
        assert_eq!(json["conversations"][0]["kind"], "channel");
        assert_eq!(json["networks"][0]["messages"][0]["text"], "Server notice");
        assert_eq!(snapshot.networks[0].messages.len(), 1);
        assert_eq!(snapshot.conversations[0].messages.len(), 2);
        assert!(
            snapshot.networks[0]
                .messages
                .iter()
                .all(|m| m.sender != "diagnostic")
        );
        assert!(
            snapshot
                .conversations
                .iter()
                .any(|c| c.kind == super::ConversationType::Private)
        );
        let sequence = json["conversations"][0]["messages"][0]["sequence"]
            .as_str()
            .unwrap();
        assert_eq!(sequence, snapshot.conversations[0].messages[0].sequence);
        assert_eq!(
            json["conversations"][0]["messages"][0]["sequence"],
            sequence
        );
        let time = json["conversations"][0]["messages"][0]["time"]
            .as_str()
            .unwrap();
        assert!(time.as_bytes()[..2].iter().all(u8::is_ascii_digit));
        assert_eq!(&time[2..3], ":");
        assert!(time.as_bytes()[3..].iter().all(u8::is_ascii_digit));
        assert!(!serialized.contains("peer_key"));
        assert!(!serialized.contains("secret-peer-key"));
        assert!(!serialized.contains("account"));
        assert!(!serialized.contains("private-account"));
        assert!(!serialized.contains("private-msgid"));
        assert!(!serialized.contains("chatlogs"));
        assert!(!serialized.contains("ISO-2022-JP"));
        assert!(!serialized.contains("METADATA"));
        assert!(!serialized.contains("private.example/avatar"));
        assert!(!serialized.contains("secret.example"));
        assert!(!serialized.contains("transcript"));
        assert!(!serialized.contains("password"));
        assert!(!serialized.contains("path"));
    }
}
