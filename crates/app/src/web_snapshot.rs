// SPDX-License-Identifier: MPL-2.0
//! Protocol-independent, read-only state exposed to external presentations.

use cayenchat_model::{Member, Message};

use crate::{AppState, ConnectionStatus};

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
    pub sequence: u64,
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
                        name: network.name.clone(),
                        status,
                        messages: self
                            .server_messages(network.id)
                            .iter()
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
                    messages: conversation.messages.iter().map(message).collect(),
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
        sequence: message.sequence,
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
    use cayenchat_model::{Member, NetworkId};

    use crate::{AppState, ConnectionStatus, Kind, MessageMeta, NetworkConfig, Unread, test_rules};

    #[test]
    fn snapshot_maps_display_fields_and_omits_protocol_and_host_values() {
        let network = NetworkId(7);
        let mut state = AppState::with_networks(vec![NetworkConfig {
            id: network,
            name: "Local".into(),
            channels: vec!["#room".into()],
            name_rule: test_rules::ASCII,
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
            MessageMeta::default(),
            Unread::Leave,
        );

        let snapshot = state.web_snapshot();
        assert_eq!(snapshot.networks[0].status, super::NetworkStatus::Online);
        assert_eq!(snapshot.conversations[0].name, "#room");
        assert_eq!(snapshot.conversations[0].topic, "Welcome");
        assert_eq!(snapshot.conversations[0].members[0].nickname, "alice");
        assert_eq!(snapshot.conversations[0].messages[0].text, "hello");
        let json = serde_json::to_value(&snapshot).unwrap();
        let serialized = json.to_string();
        assert_eq!(json["networks"][0]["status"]["state"], "online");
        assert_eq!(json["conversations"][0]["kind"], "channel");
        let time = json["conversations"][0]["messages"][0]["time"]
            .as_str()
            .unwrap();
        assert!(time.as_bytes()[..2].iter().all(u8::is_ascii_digit));
        assert_eq!(&time[2..3], ":");
        assert!(time.as_bytes()[3..].iter().all(u8::is_ascii_digit));
        assert!(!serialized.contains("peer_key"));
        assert!(!serialized.contains("account"));
        assert!(!serialized.contains("password"));
        assert!(!serialized.contains("path"));
    }
}
