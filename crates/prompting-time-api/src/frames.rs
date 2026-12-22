use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{CommandError, HostEvent, PROTOCOL_VERSION, Request, Response};

/// The close code of a server that refuses a client's `Hello`, or a frame it can't read. Its reason
/// is `update_reason`'s.
pub const CLOSE_UPDATE: u16 = 4000;
/// What to do when the cloud instance is the older side.
pub const UPDATE_CLOUD: &str =
    "update the cloud instance with `prompting-time-server upgrade --image <ref>`";

/// The reason a server closes with `CLOSE_UPDATE`: the protocol version it speaks.
pub fn update_reason() -> String {
    format!("protocol {PROTOCOL_VERSION}")
}

/// What a client says when a server closes with `CLOSE_UPDATE` and `reason`: to update itself when
/// the server speaks a later version, else the server, which speaks an earlier one, or is an
/// earlier build of the same one that couldn't read a frame.
pub fn update_message(reason: &str) -> String {
    // Servers before `update_reason` closed with "update Prompting Time", and spoke version 1.
    let theirs = reason
        .strip_prefix("protocol ")
        .and_then(|version| version.parse().ok())
        .unwrap_or(1);
    if theirs > PROTOCOL_VERSION {
        "The cloud instance runs a newer version: update Prompting Time.".to_owned()
    } else {
        format!("The cloud instance runs an older version: {UPDATE_CLOUD}.")
    }
}

/// What a client sends a server over its WebSocket, one JSON frame per text message.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, Type)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ClientFrame {
    /// The first frame. A server that speaks another `PROTOCOL_VERSION` closes the socket with
    /// `CLOSE_UPDATE` and `update_reason`.
    Hello { protocol_version: u32 },
    /// Runs `request`; its `Reply`, and any `Progress`, carry the same `id`.
    Call { id: u64, request: Request },
}

/// What a server sends a client over its WebSocket, one JSON frame per text message.
#[derive(Debug, Deserialize, Serialize, Type)]
#[serde(tag = "frame", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "a reply is as large as its response, and each frame is sent once and dropped"
)]
pub enum ServerFrame {
    /// The answer to a `Hello` with this server's protocol version.
    Welcome,
    /// The result of the call with this `id`. Calls run at once, so replies can arrive in any
    /// order.
    Reply {
        id: u64,
        result: Result<Response, CommandError>,
    },
    /// A line a plugin action reports while the call with this `id` runs.
    Progress { id: u64, line: String },
    /// A change on the server: the client refetches what it names.
    Event(HostEvent),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppInvalidation, ListConversationsRequest};

    #[test]
    fn frames_encode_with_their_name_and_decode_back() {
        let call = ClientFrame::Call {
            id: 7,
            request: Request::ListConversations(ListConversationsRequest {
                cursor: None,
                limit: 20,
            }),
        };
        let encoded = serde_json::to_value(&call).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({
                "frame": "call",
                "id": 7,
                "request": {"command": "list_conversations", "request": {"cursor": null, "limit": 20}}
            })
        );
        assert_eq!(
            serde_json::from_value::<ClientFrame>(encoded).unwrap(),
            call
        );

        let conversation_id = prompting_time_core::domain::ConversationId::new();
        let event = ServerFrame::Event(HostEvent::Changed(AppInvalidation::Conversation {
            conversation_id,
        }));
        let encoded = serde_json::to_value(&event).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({
                "frame": "event",
                "event": "changed",
                "change": {"kind": "conversation", "conversationId": conversation_id.to_string()}
            })
        );
        assert!(matches!(
            serde_json::from_value(encoded).unwrap(),
            ServerFrame::Event(HostEvent::Changed(AppInvalidation::Conversation { conversation_id: decoded }))
                if decoded == conversation_id
        ));

        let reply = ServerFrame::Reply {
            id: 8,
            result: Err(CommandError {
                code: "not-found".into(),
                message: "Not found.".to_owned(),
                action: None,
            }),
        };
        let decoded = serde_json::from_str(&serde_json::to_string(&reply).unwrap()).unwrap();
        assert!(matches!(
            decoded,
            ServerFrame::Reply { id: 8, result: Err(CommandError { code, .. }) } if code == "not-found"
        ));
        let unit = serde_json::to_string(&ServerFrame::Reply {
            id: 9,
            result: Ok(Response::Unit(())),
        })
        .unwrap();
        assert!(matches!(
            serde_json::from_str(&unit).unwrap(),
            ServerFrame::Reply {
                id: 9,
                result: Ok(Response::Unit(()))
            }
        ));
    }
}
