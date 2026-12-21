use serde::{Deserialize, Serialize};

use crate::{CommandError, HostEvent, Request, Response};

/// What a client sends a server over its WebSocket, one JSON frame per text message.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum ClientFrame {
    /// The first frame. A server that speaks another `PROTOCOL_VERSION` closes the socket with
    /// code 4000 and "update Prompting Time".
    Hello { protocol_version: u32 },
    /// Runs `request`; its `Reply`, and any `Progress`, carry the same `id`.
    Call { id: u64, request: Request },
}

/// What a server sends a client over its WebSocket, one JSON frame per text message.
#[derive(Debug, Deserialize, Serialize)]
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
