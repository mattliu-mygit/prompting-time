//! What the Mac app and the cloud instance send each other changes only as `PROTOCOL_VERSION`
//! allows: a peer on another build of the same version still reads it, and `wire.ts` holds its
//! shapes, so a change that needs a new version can't go unnoticed.

use std::borrow::Cow;
use std::path::PathBuf;

use prompting_time_api::{
    ArchivedConversation, ClientFrame, ConversationPage, ConversationSummary, ExecutionProvider,
    HandoffManifest, PROTOCOL_VERSION, PluginSnapshot, Response, RoutingProfile, ServerFrame,
};
use serde_json::{Value, json};
use specta::datatype::DataType;
use specta::{Format, FormatError, Types};
use specta_typescript::Typescript;
use specta_typescript::semantic::Configuration;

/// A chat as the first build of version 1 sends it, before `remote`, `restoredFrom`, `handoff`,
/// `modelChoices`, and `context`.
fn first_summary() -> Value {
    json!({
        "instance": "local", "updatedAt": "1", "contextBudget": {"kind": "providerDefault"},
        "runContextBudget": null, "thinkingPreference": {"kind": "auto"}, "thinkingDecision": null,
        "thinkingConfiguration": null, "id": "chat", "parentId": null, "title": "Invented chat",
        "hasChildren": false, "summary": null, "capabilities": {
            "canSend": true, "canInterrupt": false, "canArchive": true, "canRoute": true,
            "canRebuildWorktree": false, "unavailableReason": null
        },
        "routingProfile": "balanced", "workspaceId": null, "archived": false, "projectRoot": null,
        "currentRunId": null, "provider": null, "runStatus": null, "rollupStatus": null,
        "newestPendingApprovalId": null
    })
}

#[test]
fn an_earlier_builds_answers_read_without_the_fields_added_since() {
    let summary: ConversationSummary = serde_json::from_value(first_summary()).unwrap();
    assert_eq!(summary.remote, None);
    assert_eq!(summary.restored_from, None);
    assert_eq!(summary.handoff, None);
    assert!(summary.model_choices.is_empty());
    assert_eq!(summary.context, None);
    // An older build's Balanced routed as Best fit does, and reads as it.
    assert_eq!(summary.routing_profile, RoutingProfile::BestFit);

    let reply = json!({"frame": "reply", "id": 1, "result": {"Ok": {
        "response": "conversation_page",
        "value": {"items": [first_summary()], "nextCursor": null, "cloud": "off"}
    }}});
    let frame: ServerFrame = serde_json::from_value(reply).unwrap();
    assert!(matches!(
        frame,
        ServerFrame::Reply { id: 1, result: Ok(Response::ConversationPage(ConversationPage { items, .. })) }
            if items == [summary]
    ));

    let archived: ArchivedConversation = serde_json::from_value(json!({
        "instance": "local", "id": "chat", "title": "Invented chat", "projectRoot": null,
        "worktreeRemoved": false, "worktreeKeptReason": null
    }))
    .unwrap();
    assert_eq!(archived.remote, None);

    let _: PluginSnapshot = serde_json::from_value(json!({
        "name": "invented", "title": "Invented", "version": "1.0.0", "description": "",
        "source": {"kind": "folder", "path": "/invented"}, "folder": "/invented",
        "stateFolder": "/state", "settingsSchema": "{}", "pageUrl": "", "openUrls": [],
        "actions": [], "prerequisites": [], "settingsError": null,
        "process": {"kind": "notRunning", "exit": null}, "status": null
    }))
    .unwrap();

    let provider: ExecutionProvider = serde_json::from_value(json!({
        "name": "fake", "title": "Fake", "version": null, "needsKey": false, "installed": true,
        "configured": false, "runsOtherProgram": false
    }))
    .unwrap();
    assert_eq!(provider.forge_key_set, None);

    let manifest: HandoffManifest = serde_json::from_value(json!({
        "formatVersion": 1, "handoffId": "move", "conversationId": "chat", "direction": "to_cloud",
        "title": "Invented chat", "cli": null, "nativeSessionId": null, "cliVersion": null,
        "files": []
    }))
    .unwrap();
    assert_eq!(manifest.repo, None);
}

#[test]
fn a_later_builds_fields_are_ignored() {
    let mut summary = first_summary();
    summary["addedLater"] = json!({"invented": true});
    let summary: ConversationSummary = serde_json::from_value(summary).unwrap();
    assert_eq!(summary.title, "Invented chat");

    let call: ClientFrame = serde_json::from_value(json!({
        "frame": "call", "id": 2, "addedLater": 1,
        "request": {"command": "list_conversations", "request": {"cursor": null, "limit": 20, "addedLater": 1}}
    }))
    .unwrap();
    assert!(matches!(call, ClientFrame::Call { id: 2, .. }));
}

/// Serde's view of the types, with 64-bit integers as `bigint` rather than refused.
struct Wire;

impl Format for Wire {
    fn map_types(&'_ self, types: &Types) -> Result<Cow<'_, Types>, FormatError> {
        let types = specta_serde::PhasesFormat.map_types(types)?;
        let types = Configuration::empty()
            .enable_lossless_bigints()
            .apply_types(&types);
        Ok(Cow::Owned(types.into_owned()))
    }

    fn map_type(&'_ self, types: &Types, dt: &DataType) -> Result<Cow<'_, DataType>, FormatError> {
        Ok(Cow::Owned(
            specta_serde::PhasesFormat.map_type(types, dt)?.into_owned(),
        ))
    }
}

#[test]
fn the_wire_is_as_wire_ts_holds() {
    let types = Types::default()
        .register::<ClientFrame>()
        .register::<ServerFrame>();
    let exported = Typescript::default()
        .header(format!("// PROTOCOL_VERSION {PROTOCOL_VERSION}"))
        .export(&types, Wire)
        .unwrap();
    // Without the doc comments, which a change to the shapes needn't touch.
    let mut in_doc = false;
    let generated: String = exported
        .lines()
        .filter(|line| {
            let line = line.trim_start();
            let doc = in_doc || line.starts_with("/**");
            in_doc = doc && !line.ends_with("*/");
            !doc
        })
        .map(|line| format!("{line}\n"))
        .collect();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("wire.ts");
    if std::env::var_os("PROMPTING_TIME_UPDATE_BINDINGS").is_some() {
        std::fs::write(&path, generated).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        generated == committed,
        "What the Mac app and the cloud instance send each other changed. Bump PROTOCOL_VERSION \
         unless an earlier and a later build both still read it (see its doc), then regenerate \
         crates/prompting-time-api/wire.ts with PROMPTING_TIME_UPDATE_BINDINGS=1 \
         cargo test -p prompting-time-api --test wire."
    );
}
