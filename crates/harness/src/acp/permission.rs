use serde_json::{Value, json};
use space_proto::{AccessMode, ToolCall, UserInputQuestion};

use crate::approval::{self, Action};

fn action(params: &Value) -> Option<Action> {
    match params["toolCall"]["kind"].as_str() {
        Some("read" | "search" | "think") => None,
        Some("edit" | "delete" | "move") => Some(Action::Edit),
        _ => Some(Action::Other),
    }
}

pub(super) fn allowed_without_asking(access: AccessMode, params: &Value) -> bool {
    action(params).is_none_or(|action| approval::allowed_without_asking(access, action))
}

pub(super) fn outcome(options: &[Value], allow: bool) -> Value {
    let kinds: &[&str] = if allow {
        &["allow_once"]
    } else {
        &["reject_once", "reject_always"]
    };
    let option = kinds
        .iter()
        .find_map(|kind| options.iter().find(|o| o["kind"] == *kind))
        .and_then(|o| o["optionId"].as_str());
    match option {
        Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

pub(super) fn question(agent: &str, params: &Value) -> UserInputQuestion {
    let tool = &params["toolCall"];
    match super::normalize::typed_call(tool) {
        ToolCall::Exec { command } if !command.is_empty() => approval::command(agent, &command),
        ToolCall::EditFile { path, .. } | ToolCall::WriteFile { path, .. } => {
            approval::edit(agent, &[&path])
        }
        ToolCall::ApplyPatch { path } => approval::edit(agent, &Vec::from_iter(path.as_deref())),
        _ => {
            let title = tool["title"].as_str().map(str::trim).unwrap_or_default();
            let kind = tool["kind"].as_str().unwrap_or_default();
            match (title, action(params)) {
                ("", Some(Action::Edit)) => approval::edit(agent, &[]),
                ("", _) if kind == "execute" => approval::command(agent, ""),
                ("", _) => approval::tool(agent, "a tool", None),
                (title, _) => approval::tool(agent, title, None),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn permission(tool: Value) -> Value {
        json!({ "sessionId": "s", "toolCall": tool })
    }

    #[test]
    fn modes_ask_by_tool_kind() {
        use AccessMode::*;
        let kind = |kind: &str| permission(json!({ "toolCallId": "t", "kind": kind }));
        for harmless in ["read", "search", "think"] {
            assert!(
                allowed_without_asking(Supervised, &kind(harmless)),
                "{harmless}"
            );
        }
        for edit in ["edit", "delete", "move"] {
            assert!(!allowed_without_asking(Supervised, &kind(edit)), "{edit}");
            assert!(
                allowed_without_asking(AutoAcceptEdits, &kind(edit)),
                "{edit}"
            );
        }
        for other in ["execute", "fetch", "other", "switch_mode"] {
            assert!(
                !allowed_without_asking(AutoAcceptEdits, &kind(other)),
                "{other}"
            );
            assert!(allowed_without_asking(FullAccess, &kind(other)), "{other}");
        }

        let kindless = permission(json!({ "toolCallId": "t" }));
        assert!(!allowed_without_asking(AutoAcceptEdits, &kindless));
    }

    #[test]
    fn answers_pick_the_once_options_and_never_allow_always() {
        let options = vec![
            json!({ "optionId": "always", "kind": "allow_always" }),
            json!({ "optionId": "once", "kind": "allow_once" }),
            json!({ "optionId": "never", "kind": "reject_always" }),
            json!({ "optionId": "no", "kind": "reject_once" }),
        ];
        let picked =
            |options: &[Value], allow| outcome(options, allow)["outcome"]["optionId"].clone();
        assert_eq!(picked(&options, true), "once");
        assert_eq!(picked(&options, false), "no");

        assert_eq!(
            outcome(&options[..1], true),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
        assert_eq!(picked(&options[..3], false), "never");

        assert_eq!(
            outcome(&options[..2], false),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
    }

    #[test]
    fn questions_name_the_command_or_the_files() {
        let ask = |tool| question("Antigravity", &permission(tool)).question;
        assert_eq!(
            ask(
                json!({ "kind": "execute", "title": "Run", "rawInput": { "command": "cargo test" } })
            ),
            "Antigravity wants to run `cargo test`. Allow it?"
        );
        assert_eq!(
            ask(json!({ "kind": "edit", "locations": [{ "path": "/w/src/lib.rs" }] })),
            "Antigravity wants to modify /w/src/lib.rs. Allow it?"
        );
        assert_eq!(
            ask(json!({ "kind": "delete" })),
            "Antigravity wants to modify files. Allow it?"
        );
        assert_eq!(
            ask(json!({ "kind": "fetch", "title": "Fetch https://example.com" })),
            "Antigravity wants to use Fetch https://example.com. Allow it?"
        );
        let asked = question("Antigravity", &permission(json!({ "kind": "execute" })));
        assert_eq!(asked.options, ["Yes", "No"]);
    }
}
