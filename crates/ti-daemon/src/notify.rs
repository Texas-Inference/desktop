//! Opt-in fail-closed notification adapter configuration for `ti-daemon`
//! (Slack Socket Mode / Telegram; RFC-1 Section 8.3, Ticket L6).
//!
//! Inbound commands from any unpaired sender ID are refused by default.

use serde::{Deserialize, Serialize};

use crate::pairing::constant_time_eq_str;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyChannel {
    Telegram,
    SlackSocketMode,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelAllowlist {
    pub enabled: bool,
    pub paired_sender_ids: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotifyConfig {
    pub telegram: ChannelAllowlist,
    pub slack_socket_mode: ChannelAllowlist,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyAuthError {
    ChannelDisabled,
    UnpairedSender,
}

impl NotifyConfig {
    /// Fail-closed check: returns `Ok(())` ONLY when the channel is explicitly
    /// enabled and `sender_id` matches a configured paired sender ID in
    /// constant time.
    pub fn authorize_sender(
        &self,
        channel: NotifyChannel,
        sender_id: &str,
    ) -> Result<(), NotifyAuthError> {
        let allowlist = match channel {
            NotifyChannel::Telegram => &self.telegram,
            NotifyChannel::SlackSocketMode => &self.slack_socket_mode,
        };
        if !allowlist.enabled {
            return Err(NotifyAuthError::ChannelDisabled);
        }
        let sender = sender_id.trim();
        if sender.is_empty() {
            return Err(NotifyAuthError::UnpairedSender);
        }
        let mut matched = false;
        for allowed in &allowlist.paired_sender_ids {
            if constant_time_eq_str(allowed.trim(), sender) {
                matched = true;
            }
        }
        if matched {
            Ok(())
        } else {
            Err(NotifyAuthError::UnpairedSender)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_adapter_fails_closed_on_disabled_and_unpaired_senders() {
        let cfg = NotifyConfig::default();
        assert_eq!(
            cfg.authorize_sender(NotifyChannel::Telegram, "12345"),
            Err(NotifyAuthError::ChannelDisabled)
        );

        let enabled = NotifyConfig {
            telegram: ChannelAllowlist {
                enabled: true,
                paired_sender_ids: vec!["user-42".into()],
            },
            slack_socket_mode: ChannelAllowlist::default(),
        };
        assert_eq!(
            enabled.authorize_sender(NotifyChannel::Telegram, "user-42"),
            Ok(())
        );
        assert_eq!(
            enabled.authorize_sender(NotifyChannel::Telegram, "attacker-99"),
            Err(NotifyAuthError::UnpairedSender)
        );
        assert_eq!(
            enabled.authorize_sender(NotifyChannel::SlackSocketMode, "user-42"),
            Err(NotifyAuthError::ChannelDisabled)
        );
    }
}
