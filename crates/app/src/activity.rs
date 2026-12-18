// SPDX-License-Identifier: MPL-2.0
//! What someone did in a channel, as a fact: who, and what changed.
//!
//! A backend's adapter reads its protocol and states the fact; the words the
//! conversation shows ([`ActivityChange::text`]) and the lines a conversation
//! log may keep ([`ActivityChange::log`]) are made here from that one fact,
//! never by the adapter. Neither depends on the log settings or on the
//! display language: whether a line is written is decided by the host that
//! writes it.

use crate::events::{ActivityLevel, ActivityLog, LogKind};

/// A rank (`+o`, `-v`) given to or taken from `target`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleChange {
    pub granted: bool,
    /// The mode letter of the rank.
    pub mode: char,
    pub target: String,
}

/// What the actor did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityChange {
    Joined {
        /// The actor's `user@host`, when the server gave it.
        mask: Option<String>,
    },
    Left {
        reason: Option<String>,
    },
    Quit {
        reason: Option<String>,
    },
    /// The actor's old nickname is the actor; `to` is the new one.
    NickChanged {
        to: String,
    },
    ModeChanged {
        /// The change as received (`+ooo a b c`).
        modes: String,
        /// The rank changes whose targets are certain.
        roles: Vec<RoleChange>,
    },
    /// `target` was removed from the channel by the actor; `own` is set when
    /// that is us.
    Kicked {
        target: String,
        reason: Option<String>,
        own: bool,
    },
    /// The server refused our join.
    JoinFailed {
        banned: bool,
        reason: String,
    },
}

impl ActivityChange {
    /// How much attention it needs.
    pub fn level(&self) -> ActivityLevel {
        match self {
            Self::JoinFailed { .. } => ActivityLevel::JoinFailed,
            Self::Kicked { .. } => ActivityLevel::Alert,
            _ => ActivityLevel::Note,
        }
    }

    /// The line the conversation shows.
    pub fn text(&self, actor: &str) -> String {
        fn with_detail(actor: &str, action: &str, detail: &Option<String>) -> String {
            match detail.as_deref().filter(|detail| !detail.is_empty()) {
                Some(detail) => format!("{actor} {action} ({detail})"),
                None => format!("{actor} {action}"),
            }
        }

        match self {
            Self::Joined { mask } => with_detail(actor, "has joined", mask),
            Self::Left { reason } => with_detail(actor, "has left", reason),
            Self::Quit { reason } => with_detail(actor, "has quit", reason),
            Self::NickChanged { to } => format!("{actor} is now known as {to}"),
            Self::ModeChanged { modes, .. } => format!("{actor} has changed mode: {modes}"),
            Self::Kicked {
                reason, own: true, ..
            } => with_detail("You were kicked from the channel by", actor, reason),
            Self::Kicked { target, reason, .. } => {
                with_detail(&format!("{target} was kicked by"), actor, reason)
            }
            Self::JoinFailed { banned, reason } => {
                if *banned {
                    format!("Cannot join: you are banned from this channel ({reason})")
                } else {
                    format!("Cannot join: {reason}")
                }
            }
        }
    }

    /// What a conversation log records for it: joins, parts, quits, nick
    /// changes, kicks and rank changes. Other modes and refused joins are not
    /// kept.
    pub fn log(&self, actor: &str) -> Vec<ActivityLog> {
        let detail = |reason: &Option<String>| reason.clone().unwrap_or_default();
        let (kind, body) = match self {
            Self::Joined { .. } => (LogKind::Join, String::new()),
            Self::Left { reason } => (LogKind::Part, detail(reason)),
            Self::Quit { reason } => (LogKind::Quit, detail(reason)),
            Self::NickChanged { to } => (LogKind::Nick, to.clone()),
            Self::Kicked { target, reason, .. } => {
                let body = match reason.as_deref().filter(|reason| !reason.is_empty()) {
                    Some(reason) => format!("{target} {reason}"),
                    None => target.clone(),
                };
                (LogKind::Kick, body)
            }
            Self::ModeChanged { roles, .. } => {
                return roles
                    .iter()
                    .map(|change| {
                        let sign = if change.granted { '+' } else { '-' };
                        ActivityLog {
                            kind: LogKind::Mode,
                            nick: actor.to_owned(),
                            body: format!("{sign}{} {}", change.mode, change.target),
                        }
                    })
                    .collect();
            }
            Self::JoinFailed { .. } => return Vec::new(),
        };
        vec![ActivityLog {
            kind,
            nick: actor.to_owned(),
            body,
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_uses_english_phrases_with_optional_details() {
        let text = |actor: &str, change: ActivityChange| change.text(actor);
        assert_eq!(
            text(
                "kaeru",
                ActivityChange::Joined {
                    mask: Some("~kaeru@host".into())
                }
            ),
            "kaeru has joined (~kaeru@host)"
        );
        assert_eq!(
            text("kaeru", ActivityChange::Left { reason: None }),
            "kaeru has left"
        );
        assert_eq!(
            text(
                "kaeru",
                ActivityChange::Quit {
                    reason: Some("bye".into())
                }
            ),
            "kaeru has quit (bye)"
        );
        assert_eq!(
            text("kaeru", ActivityChange::NickChanged { to: "tepeu".into() }),
            "kaeru is now known as tepeu"
        );
        assert_eq!(
            text(
                "tepeu",
                ActivityChange::ModeChanged {
                    modes: "+o kaeru".into(),
                    roles: Vec::new()
                }
            ),
            "tepeu has changed mode: +o kaeru"
        );
        let kicked = |own| ActivityChange::Kicked {
            target: "kaeru".into(),
            reason: Some("spam".into()),
            own,
        };
        assert_eq!(text("op", kicked(false)), "kaeru was kicked by op (spam)");
        assert_eq!(
            text("op", kicked(true)),
            "You were kicked from the channel by op (spam)"
        );
        let refused = |banned| ActivityChange::JoinFailed {
            banned,
            reason: "Cannot join channel (+b)".into(),
        };
        assert_eq!(
            text("server", refused(true)),
            "Cannot join: you are banned from this channel (Cannot join channel (+b))"
        );
        assert_eq!(
            text("server", refused(false)),
            "Cannot join: Cannot join channel (+b)"
        );
    }

    #[test]
    fn the_log_keeps_joins_parts_kicks_and_rank_changes_only() {
        let kinds = |change: ActivityChange| -> Vec<(LogKind, String)> {
            change
                .log("bob")
                .into_iter()
                .map(|line| (line.kind, line.body))
                .collect()
        };
        assert_eq!(
            kinds(ActivityChange::Joined { mask: None }),
            [(LogKind::Join, String::new())]
        );
        assert_eq!(
            kinds(ActivityChange::Left {
                reason: Some("bye".into())
            }),
            [(LogKind::Part, "bye".into())]
        );
        assert_eq!(
            kinds(ActivityChange::Kicked {
                target: "erin".into(),
                reason: Some("spam".into()),
                own: false
            }),
            [(LogKind::Kick, "erin spam".into())]
        );
        assert_eq!(
            kinds(ActivityChange::ModeChanged {
                modes: "+o frank +b x -v gina".into(),
                roles: vec![
                    RoleChange {
                        granted: true,
                        mode: 'o',
                        target: "frank".into()
                    },
                    RoleChange {
                        granted: false,
                        mode: 'v',
                        target: "gina".into()
                    },
                ]
            }),
            [
                (LogKind::Mode, "+o frank".into()),
                (LogKind::Mode, "-v gina".into())
            ]
        );
        assert!(
            kinds(ActivityChange::ModeChanged {
                modes: "+k [redacted]".into(),
                roles: Vec::new()
            })
            .is_empty()
        );
        assert!(
            kinds(ActivityChange::JoinFailed {
                banned: false,
                reason: "full".into()
            })
            .is_empty()
        );
    }
}
