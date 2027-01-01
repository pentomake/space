use serde::{Deserialize, Serialize};

use space_proto::{
    AgentEvent, SUBAGENT_INPUT_KEEP, ToolCall, ToolDiff, UserInputAnswer, UserInputQuestion,
};

use crate::constants::MSG_INLINE_MAX;

pub const TOOL_OUTPUT_SUMMARY_MAX: usize = 160;

pub fn summarize_tool_output(text: &str) -> Option<String> {
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("```"))
        .collect();
    let stripped = kept.join("\n");
    let stripped = stripped.trim();
    if stripped.is_empty() {
        return None;
    }
    if stripped.chars().count() <= TOOL_OUTPUT_SUMMARY_MAX {
        return Some(stripped.to_owned());
    }

    let line = stripped
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or(stripped)
        .trim_end();
    let mut chars = 0usize;
    let mut end = line.len();
    for (i, _) in line.char_indices() {
        if chars == TOOL_OUTPUT_SUMMARY_MAX {
            end = i;
            break;
        }
        chars += 1;
    }
    let mut out = line[..end].to_owned();
    out.push('…');
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDiffStat {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

pub fn diff_stat(diff: &ToolDiff) -> ToolDiffStat {
    let (additions, deletions) = match &diff.old_text {
        None => (diff.new_text.lines().count() as u64, 0),
        Some(old) => {
            let text_diff = similar::TextDiff::from_lines(old.as_str(), diff.new_text.as_str());
            let mut additions = 0u64;
            let mut deletions = 0u64;
            for change in text_diff.iter_all_changes() {
                match change.tag() {
                    similar::ChangeTag::Insert => additions += 1,
                    similar::ChangeTag::Delete => deletions += 1,
                    similar::ChangeTag::Equal => {}
                }
            }
            (additions, deletions)
        }
    };
    ToolDiffStat {
        path: diff.path.clone(),
        additions,
        deletions,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MessageStatus {
    Streaming,
    Complete,
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubagentStatus {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MessagePart {
    Text {
        id: String,
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Image {
        id: String,
        path: String,
        name: String,
        mime_type: String,
    },

    Visual {
        id: String,
        path: String,
        title: String,
    },

    Reasoning {
        id: String,
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Tool {
        id: String,
        call: ToolCall,
        #[serde(default)]
        is_error: bool,

        #[serde(default)]
        resolved: bool,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<String>,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff: Option<ToolDiff>,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_ref: Option<String>,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_bytes: Option<u64>,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff_ref: Option<String>,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        diff_stats: Option<Vec<ToolDiffStat>>,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent_ref: Option<String>,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent_status: Option<SubagentStatus>,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent_tail: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Input {
        id: String,
        request_id: String,
        questions: Vec<UserInputQuestion>,
        #[serde(default)]
        resolved: bool,

        #[serde(default, skip_serializing_if = "Option::is_none")]
        answers: Option<Vec<UserInputAnswer>>,
    },
    Error {
        id: String,
        message: String,
    },

    #[serde(rename_all = "camelCase")]
    Fork {
        id: String,
        source_chat_id: String,

        source_title: String,
    },

    #[serde(rename_all = "camelCase")]
    Switch {
        id: String,
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_harness: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_harness: Option<String>,
    },
}

impl MessagePart {
    pub fn id(&self) -> &str {
        match self {
            MessagePart::Text { id, .. }
            | MessagePart::Image { id, .. }
            | MessagePart::Visual { id, .. }
            | MessagePart::Reasoning { id, .. }
            | MessagePart::Tool { id, .. }
            | MessagePart::Input { id, .. }
            | MessagePart::Error { id, .. }
            | MessagePart::Fork { id, .. }
            | MessagePart::Switch { id, .. } => id,
        }
    }

    pub fn byte_len(&self) -> usize {
        match self {
            MessagePart::Text { text, .. } | MessagePart::Reasoning { text, .. } => text.len(),
            MessagePart::Tool {
                call,
                output,
                diff,
                diff_stats,
                ..
            } => {
                serde_json::to_vec(call).map_or(0, |v| v.len())
                    + output.as_ref().map_or(0, String::len)
                    + diff
                        .as_ref()
                        .map_or(0, |d| serde_json::to_vec(d).map_or(0, |v| v.len()))
                    + diff_stats
                        .as_ref()
                        .map_or(0, |s| serde_json::to_vec(s).map_or(0, |v| v.len()))
            }
            MessagePart::Input {
                questions, answers, ..
            } => {
                serde_json::to_vec(questions).map_or(0, |v| v.len())
                    + answers
                        .as_ref()
                        .map_or(0, |a| serde_json::to_vec(a).map_or(0, |v| v.len()))
            }
            MessagePart::Image {
                id,
                path,
                name,
                mime_type,
            } => id.len() + path.len() + name.len() + mime_type.len(),
            MessagePart::Visual { id, path, title } => id.len() + path.len() + title.len(),
            MessagePart::Error { message, .. } => message.len(),
            MessagePart::Fork {
                source_chat_id,
                source_title,
                ..
            } => source_chat_id.len() + source_title.len(),
            MessagePart::Switch { from, to, .. } => from.len() + to.len(),
        }
    }
}

pub fn fold_event_into_parts(out: &mut Vec<MessagePart>, event: &AgentEvent) {
    match event {
        AgentEvent::SessionStarted { .. } | AgentEvent::Steered { .. } => {
            out.clear();
        }
        AgentEvent::TextDelta { text } => {
            if let Some(MessagePart::Text { text: tail, .. }) = out.last_mut() {
                tail.push_str(text);
            } else {
                let id = format!("t{}", out.len());
                out.push(MessagePart::Text {
                    id,
                    text: text.clone(),
                });
            }
        }
        AgentEvent::GeneratedImage {
            id,
            path,
            name,
            mime_type,
        } => {
            let image = MessagePart::Image {
                id: id.clone(),
                path: path.clone(),
                name: name.clone(),
                mime_type: mime_type.clone(),
            };
            if let Some(existing) = out.iter_mut().find(|p| p.id() == id) {
                *existing = image;
            } else {
                out.push(image);
            }
        }
        AgentEvent::Visual { id, path, title } => {
            let visual = MessagePart::Visual {
                id: id.clone(),
                path: path.clone(),
                title: title.clone(),
            };
            if let Some(existing) = out.iter_mut().find(|p| p.id() == id) {
                *existing = visual;
            } else {
                out.push(visual);
            }
        }
        AgentEvent::ReasoningDelta { text } => {
            if text.is_empty() {
                return;
            }
            if let Some(MessagePart::Reasoning { text: tail, .. }) = out.last_mut() {
                tail.push_str(text);
            } else {
                let id = format!("r{}", out.len());
                out.push(MessagePart::Reasoning {
                    id,
                    text: text.clone(),
                });
            }
        }
        AgentEvent::ToolCall { id, call } => {
            if let Some(existing) = out.iter_mut().find_map(|p| match p {
                MessagePart::Tool {
                    id: pid, call: c, ..
                } if pid == id => Some(c),
                _ => None,
            }) {
                *existing = call.clone();
            } else {
                out.push(MessagePart::Tool {
                    id: id.clone(),
                    call: call.clone(),
                    is_error: false,
                    resolved: false,
                    output: None,
                    diff: None,
                    output_ref: None,
                    output_bytes: None,
                    diff_ref: None,
                    diff_stats: None,
                    subagent_ref: None,
                    subagent_status: None,
                    subagent_tail: None,
                });
            }
        }
        AgentEvent::ToolResult {
            id,
            is_error,
            output,
            diff,
        } => {
            for p in out.iter_mut() {
                if let MessagePart::Tool {
                    id: pid,
                    is_error: e,
                    resolved,
                    output: out_slot,
                    diff: diff_slot,
                    output_bytes,
                    diff_stats,
                    ..
                } = p
                    && pid == id
                {
                    *e = *is_error;
                    *resolved = true;

                    let _ = output;
                    *out_slot = None;
                    *output_bytes = None;
                    *diff_slot = None;
                    *diff_stats = diff.as_ref().map(|d| vec![diff_stat(d)]);
                }
            }
        }
        AgentEvent::InputRequested {
            request_id,
            questions,
        } => {
            let id = format!("in-{request_id}");
            if !out.iter().any(|p| p.id() == id) {
                out.push(MessagePart::Input {
                    id,
                    request_id: request_id.clone(),
                    questions: questions.clone(),
                    resolved: false,
                    answers: None,
                });
            }
        }
        AgentEvent::InputResolved {
            request_id,
            answers,
        } => {
            for p in out.iter_mut() {
                if let MessagePart::Input {
                    request_id: rid,
                    resolved,
                    answers: recorded,
                    ..
                } = p
                    && rid == request_id
                {
                    *resolved = true;

                    if let Some(answers) = answers {
                        *recorded = Some(answers.clone());
                    }
                }
            }
        }
        AgentEvent::Error { message } => {
            let id = format!("e{}", out.len());
            out.push(MessagePart::Error {
                id,
                message: message.clone(),
            });
        }
        AgentEvent::Done { error, .. } => {
            if let Some(message) = error {
                let id = format!("e{}", out.len());
                out.push(MessagePart::Error {
                    id,
                    message: message.clone(),
                });
            }
        }

        AgentEvent::Subagent {
            parent_tool_use_id,
            event,
        } => {
            let status = match event.as_ref() {
                AgentEvent::Done { status, .. } => Some(match status {
                    space_proto::DoneStatus::Errored => SubagentStatus::Failed,
                    _ => SubagentStatus::Done,
                }),

                AgentEvent::UserMessage { .. } | AgentEvent::Steered { .. } => {
                    Some(SubagentStatus::Running)
                }
                _ => None,
            };
            for p in out.iter_mut() {
                if let MessagePart::Tool {
                    id,
                    call,
                    subagent_status,
                    ..
                } = p
                    && id == parent_tool_use_id
                    && call.is_subagent_spawn()
                {
                    match status {
                        Some(s) => *subagent_status = Some(s),

                        None if !matches!(
                            subagent_status,
                            Some(SubagentStatus::Done) | Some(SubagentStatus::Failed)
                        ) =>
                        {
                            *subagent_status = Some(SubagentStatus::Running);
                        }
                        None => {}
                    }
                }
            }
        }

        AgentEvent::AssistantMessageCompleted { .. }
        | AgentEvent::Usage { .. }
        | AgentEvent::PlanUsage { .. }
        | AgentEvent::ContextUsage { .. }
        | AgentEvent::AvailableCommands { .. }
        | AgentEvent::UserMessage { .. } => {}
    }
}

pub fn apply_sidecar_refs(chat_id: &str, parts: &mut [MessagePart]) {
    for part in parts.iter_mut() {
        if let MessagePart::Tool {
            id,
            resolved: true,
            output_ref,
            output_bytes,
            diff_ref,
            diff_stats,
            ..
        } = part
        {
            if output_ref.is_none() && output_bytes.is_some() {
                *output_ref = Some(format!("{chat_id}/{id}"));
            }
            if diff_ref.is_none() && diff_stats.is_some() {
                *diff_ref = Some(format!("{chat_id}/{id}.diff"));
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SidecarPayload {
    pub part_id: String,
    pub output: Option<String>,
    pub diff: Option<ToolDiff>,
}

pub fn sidecar_payload(event: &AgentEvent) -> Option<SidecarPayload> {
    let AgentEvent::ToolResult {
        id, output, diff, ..
    } = event
    else {
        return None;
    };
    let output = output.clone().filter(|o| !o.trim().is_empty());
    if output.is_none() && diff.is_none() {
        return None;
    }
    Some(SidecarPayload {
        part_id: id.clone(),
        output,
        diff: diff.clone(),
    })
}

pub fn sanitize_tool_call(call: &ToolCall) -> ToolCall {
    match call {
        ToolCall::WriteFile { path, .. } => ToolCall::WriteFile {
            path: path.clone(),
            content: None,
        },
        ToolCall::EditFile { path, .. } => ToolCall::EditFile {
            path: path.clone(),
            old_string: None,
            new_string: None,
        },
        ToolCall::WebFetch { url, .. } => ToolCall::WebFetch {
            url: url.clone(),
            prompt: None,
        },
        ToolCall::Mcp { server, tool, .. } => ToolCall::Mcp {
            server: server.clone(),
            tool: tool.clone(),
            input: spawn_badge(call),
        },
        ToolCall::Unknown { name, .. } => ToolCall::Unknown {
            name: name.clone(),
            input: spawn_badge(call),
        },
        other => other.clone(),
    }
}

fn spawn_badge(call: &ToolCall) -> Option<serde_json::Value> {
    if !call.is_subagent_spawn() {
        return None;
    }
    let input = match call {
        ToolCall::Unknown { input, .. } | ToolCall::Mcp { input, .. } => input.as_ref()?,
        _ => return None,
    };
    let kept: serde_json::Map<String, serde_json::Value> = SUBAGENT_INPUT_KEEP
        .iter()
        .filter_map(|key| {
            let value = input.get(key)?.as_str()?.trim();
            (!value.is_empty()).then(|| ((*key).to_owned(), serde_json::Value::from(value)))
        })
        .collect();
    (!kept.is_empty()).then(|| serde_json::Value::Object(kept))
}

pub fn continuation_id(root: &str, index: usize) -> String {
    format!("{root}#c{index}")
}

pub fn split_parts(parts: &[MessagePart]) -> Vec<Vec<MessagePart>> {
    let mut chunks: Vec<Vec<MessagePart>> = vec![Vec::new()];
    let mut current_bytes = 0usize;

    let push_part = |chunks: &mut Vec<Vec<MessagePart>>, current: &mut usize, part: MessagePart| {
        let len = part.byte_len();
        if *current > 0 && *current + len > MSG_INLINE_MAX {
            chunks.push(Vec::new());
            *current = 0;
        }
        *current += len;
        chunks.last_mut().unwrap().push(part);
    };

    for part in parts {
        let (id, text, reasoning) = match part {
            MessagePart::Text { id, text } if text.len() > MSG_INLINE_MAX => (id, text, false),
            MessagePart::Reasoning { id, text } if text.len() > MSG_INLINE_MAX => (id, text, true),
            other => {
                push_part(&mut chunks, &mut current_bytes, other.clone());
                continue;
            }
        };

        let mut start = 0usize;
        let mut piece = 0usize;
        while start < text.len() {
            let mut end = (start + MSG_INLINE_MAX).min(text.len());
            while end < text.len() && !text.is_char_boundary(end) {
                end -= 1;
            }

            if end <= start {
                end = text.len();
            }
            let sub_id = if piece == 0 {
                id.clone()
            } else {
                format!("{id}~{piece}")
            };
            let body = text[start..end].to_string();
            let sub = if reasoning {
                MessagePart::Reasoning {
                    id: sub_id,
                    text: body,
                }
            } else {
                MessagePart::Text {
                    id: sub_id,
                    text: body,
                }
            };
            push_part(&mut chunks, &mut current_bytes, sub);
            start = end;
            piece += 1;
        }
    }
    chunks
}

pub fn join_continuations(entries: Vec<Vec<MessagePart>>) -> Vec<MessagePart> {
    entries.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_delta(s: &str) -> AgentEvent {
        AgentEvent::TextDelta { text: s.into() }
    }

    #[test]
    fn reasoning_deltas_fold_into_their_own_part() {
        let mut parts = Vec::new();
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ReasoningDelta {
                text: "let me ".into(),
            },
        );
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ReasoningDelta {
                text: "think".into(),
            },
        );

        fold_event_into_parts(&mut parts, &AgentEvent::ReasoningDelta { text: "".into() });
        assert_eq!(parts.len(), 1);
        assert_eq!(
            parts[0],
            MessagePart::Reasoning {
                id: "r0".into(),
                text: "let me think".into()
            }
        );

        fold_event_into_parts(&mut parts, &text_delta("Answer"));
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ReasoningDelta {
                text: "more".into(),
            },
        );
        assert_eq!(parts.len(), 3);
        assert!(matches!(
            &parts[2],
            MessagePart::Reasoning { id, text } if id == "r2" && text == "more"
        ));
    }

    #[test]
    fn input_resolution_records_what_the_run_received() {
        let asked = |id: &str| AgentEvent::InputRequested {
            request_id: id.into(),
            questions: vec![],
        };
        let picked = vec![UserInputAnswer {
            question_id: "q".into(),
            labels: vec!["B".into()],
        }];
        let mut parts = Vec::new();
        for id in ["answered", "closed", "legacy"] {
            fold_event_into_parts(&mut parts, &asked(id));
        }
        assert!(matches!(
            &parts[0],
            MessagePart::Input { answers: None, .. }
        ));
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::InputResolved {
                request_id: "answered".into(),
                answers: Some(picked.clone()),
            },
        );
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::InputResolved {
                request_id: "closed".into(),
                answers: Some(vec![]),
            },
        );

        fold_event_into_parts(
            &mut parts,
            &AgentEvent::InputResolved {
                request_id: "legacy".into(),
                answers: None,
            },
        );
        let recorded: Vec<_> = parts
            .iter()
            .map(|p| match p {
                MessagePart::Input {
                    resolved, answers, ..
                } => (*resolved, answers.clone()),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            recorded,
            vec![(true, Some(picked)), (true, Some(vec![])), (true, None)]
        );

        let bare = MessagePart::Input {
            id: "i".into(),
            request_id: "i".into(),
            questions: vec![],
            resolved: true,
            answers: None,
        };
        assert!(parts[0].byte_len() > bare.byte_len());
    }

    #[test]
    fn oversized_reasoning_splits_like_text() {
        let big = "x".repeat(MSG_INLINE_MAX + 10);
        let parts = vec![MessagePart::Reasoning {
            id: "r0".into(),
            text: big,
        }];
        let chunks = split_parts(&parts);
        let flat = join_continuations(chunks);
        assert!(flat.len() >= 2, "{}", flat.len());
        assert!(
            flat.iter()
                .all(|p| matches!(p, MessagePart::Reasoning { .. }))
        );
        assert!(flat.iter().all(|p| p.byte_len() <= MSG_INLINE_MAX));
        assert_eq!(flat[1].id(), "r0~1");
    }

    #[test]
    fn generated_image_fold_is_ordered_atomic_and_idempotent() {
        let mut parts = vec![];
        fold_event_into_parts(&mut parts, &text_delta("before"));
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "i".into(),
                call: ToolCall::Unknown {
                    name: "Generate image".into(),
                    input: None,
                },
            },
        );
        let event = AgentEvent::GeneratedImage {
            id: "i:image".into(),
            path: "/uploads/i.png".into(),
            name: "generated.png".into(),
            mime_type: "image/png".into(),
        };
        fold_event_into_parts(&mut parts, &event);
        fold_event_into_parts(&mut parts, &text_delta("after"));
        fold_event_into_parts(&mut parts, &event);
        assert_eq!(parts.len(), 4);
        assert!(matches!(&parts[2], MessagePart::Image { id, .. } if id == "i:image"));
        assert_eq!(join_continuations(split_parts(&parts)), parts);
    }

    #[test]
    fn text_deltas_merge_until_broken_by_tool() {
        let mut parts = Vec::new();
        fold_event_into_parts(&mut parts, &text_delta("Hello "));
        fold_event_into_parts(&mut parts, &text_delta("world"));
        assert_eq!(parts.len(), 1);
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "tool-1".into(),
                call: ToolCall::Exec {
                    command: "ls".into(),
                },
            },
        );
        fold_event_into_parts(&mut parts, &text_delta("after"));
        assert_eq!(parts.len(), 3);
        match &parts[2] {
            MessagePart::Text { text, .. } => assert_eq!(text, "after"),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn session_started_resets_accumulator() {
        let mut parts = Vec::new();
        fold_event_into_parts(&mut parts, &text_delta("junk"));
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::SessionStarted {
                harness: space_proto::HarnessId::Mock,
                model: "m".into(),
                tools: vec![],
                cwd: "/".into(),
                session_id: "s".into(),
                assistant_message_id: "a".into(),
            },
        );
        assert!(parts.is_empty());
    }

    #[test]
    fn tool_call_refresh_is_idempotent() {
        let call = AgentEvent::ToolCall {
            id: "t".into(),
            call: ToolCall::Exec {
                command: "ls".into(),
            },
        };
        let mut once = Vec::new();
        fold_event_into_parts(&mut once, &call);
        let mut twice = once.clone();
        fold_event_into_parts(&mut twice, &call);
        assert_eq!(once, twice);
    }

    #[test]
    fn tool_result_marks_resolution() {
        let mut parts = Vec::new();
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "t".into(),
                call: ToolCall::Exec {
                    command: "ls".into(),
                },
            },
        );
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolResult {
                id: "t".into(),
                is_error: true,
                output: None,
                diff: None,
            },
        );
        match &parts[0] {
            MessagePart::Tool {
                is_error, resolved, ..
            } => {
                assert!(*is_error);
                assert!(*resolved);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn sanitize_strips_heavy_inputs_and_is_idempotent() {
        let call = ToolCall::WriteFile {
            path: "/x".into(),
            content: Some("secret".into()),
        };
        let clean = sanitize_tool_call(&call);
        assert_eq!(
            clean,
            ToolCall::WriteFile {
                path: "/x".into(),
                content: None
            }
        );
        assert_eq!(sanitize_tool_call(&clean), clean);
    }

    #[test]
    fn sanitize_keeps_a_spawns_model_and_drops_its_prompt() {
        let call = ToolCall::Unknown {
            name: "Agent: Explore theme system".into(),
            input: Some(serde_json::json!({
                "description": "Explore theme system",
                "subagent_type": "Explore",
                "model": "haiku",
                "prompt": "a very long private prompt",
            })),
        };
        let clean = sanitize_tool_call(&call);
        assert_eq!(
            clean,
            ToolCall::Unknown {
                name: "Agent: Explore theme system".into(),
                input: Some(serde_json::json!({
                    "model": "haiku",
                    "subagent_type": "Explore",
                })),
            }
        );
        assert_eq!(clean.subagent_model(), Some("haiku"));
        assert_eq!(sanitize_tool_call(&clean), clean);
    }

    #[test]
    fn sanitize_still_strips_a_non_spawn_carrying_a_model_argument() {
        let call = ToolCall::Unknown {
            name: "SomeTool".into(),
            input: Some(serde_json::json!({ "model": "haiku", "prompt": "secret" })),
        };
        assert_eq!(
            sanitize_tool_call(&call),
            ToolCall::Unknown {
                name: "SomeTool".into(),
                input: None,
            }
        );
    }

    #[test]
    fn sanitize_drops_a_spawn_input_that_names_nothing_worth_keeping() {
        let call = ToolCall::Unknown {
            name: "Agent".into(),
            input: Some(serde_json::json!({ "prompt": "secret", "model": "  " })),
        };
        let clean = sanitize_tool_call(&call);
        assert_eq!(
            clean,
            ToolCall::Unknown {
                name: "Agent".into(),
                input: None,
            }
        );
        assert_eq!(clean.subagent_model(), None);
    }

    #[test]
    fn split_and_join_round_trip() {
        let big = "x".repeat(MSG_INLINE_MAX * 2 + 100);
        let parts = vec![
            MessagePart::Text {
                id: "t0".into(),
                text: big.clone(),
            },
            MessagePart::Tool {
                id: "tool-1".into(),
                call: ToolCall::Exec {
                    command: "ls".into(),
                },
                is_error: false,
                resolved: true,
                output: None,
                diff: None,
                output_ref: None,
                output_bytes: None,
                diff_ref: None,
                diff_stats: None,
                subagent_ref: None,
                subagent_status: None,
                subagent_tail: None,
            },
        ];
        let chunks = split_parts(&parts);
        assert!(
            chunks.len() >= 3,
            "expected >=3 chunks, got {}",
            chunks.len()
        );
        for chunk in &chunks {
            let bytes: usize = chunk.iter().map(|p| p.byte_len()).sum();
            assert!(bytes <= MSG_INLINE_MAX, "chunk over cap: {bytes}");
        }
        let joined = join_continuations(chunks);
        let text: String = joined
            .iter()
            .filter_map(|p| match p {
                MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, big);
        assert!(matches!(joined.last().unwrap(), MessagePart::Tool { .. }));
    }

    #[test]
    fn continuation_ids_are_deterministic() {
        assert_eq!(continuation_id("m1", 1), "m1#c1");
    }

    #[test]
    fn summarize_inlines_small_outputs_and_marks_big_cuts() {
        assert_eq!(summarize_tool_output(""), None);
        assert_eq!(summarize_tool_output("  \n\t\n"), None);
        assert_eq!(summarize_tool_output("one line"), Some("one line".into()));

        assert_eq!(
            summarize_tool_output("\n\nfirst real\nsecond"),
            Some("first real\nsecond".into())
        );
        assert_eq!(
            summarize_tool_output("only line\n\n  \n"),
            Some("only line".into())
        );

        assert_eq!(
            summarize_tool_output("```console\nreal content\n```"),
            Some("real content".into())
        );
        assert_eq!(summarize_tool_output("```\n```"), None);

        let big = format!("```console\nhead line\n{}\n```", "x".repeat(300));
        assert_eq!(summarize_tool_output(&big), Some("head line…".into()));
        let long = "x".repeat(TOOL_OUTPUT_SUMMARY_MAX + 40);
        let summary = summarize_tool_output(&long).unwrap();
        assert_eq!(summary.chars().count(), TOOL_OUTPUT_SUMMARY_MAX + 1);
        assert!(summary.ends_with('…'));

        let wide = "é".repeat(TOOL_OUTPUT_SUMMARY_MAX + 5);
        let summary = summarize_tool_output(&wide).unwrap();
        assert_eq!(summary.chars().count(), TOOL_OUTPUT_SUMMARY_MAX + 1);
    }

    #[test]
    fn diff_stat_counts_line_changes() {
        let stat = diff_stat(&ToolDiff {
            path: "/w/a.rs".into(),
            old_text: Some("a\nb\nc\n".into()),
            new_text: "a\nB\nc\nd\n".into(),
        });
        assert_eq!(stat.path, "/w/a.rs");
        assert_eq!(stat.additions, 2);
        assert_eq!(stat.deletions, 1);

        let stat = diff_stat(&ToolDiff {
            path: "/w/new.rs".into(),
            old_text: None,
            new_text: "one\ntwo\n".into(),
        });
        assert_eq!((stat.additions, stat.deletions), (2, 0));
    }

    #[test]
    fn fold_strips_output_to_summary_and_diff_to_stats() {
        let mut parts = Vec::new();
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "t".into(),
                call: ToolCall::Exec {
                    command: "cargo test".into(),
                },
            },
        );
        let full = "running 42 tests\n".repeat(300);
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolResult {
                id: "t".into(),
                is_error: false,
                output: Some(full.clone()),
                diff: Some(ToolDiff {
                    path: "/w/a.rs".into(),
                    old_text: Some("a\n".into()),
                    new_text: "b\n".into(),
                }),
            },
        );
        match &parts[0] {
            MessagePart::Tool {
                output,
                output_bytes,
                diff,
                diff_stats,
                ..
            } => {
                assert_eq!(output.as_deref(), None);
                assert_eq!(*output_bytes, None);
                assert!(diff.is_none(), "inline diff text must not enter the doc");
                let stats = diff_stats.as_ref().unwrap();
                assert_eq!(stats.len(), 1);
                assert_eq!((stats[0].additions, stats[0].deletions), (1, 1));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn sidecar_refs_stamp_once_and_only_where_content_exists() {
        let mut parts = Vec::new();
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "t1".into(),
                call: ToolCall::Exec {
                    command: "ls".into(),
                },
            },
        );

        apply_sidecar_refs("chat-9", &mut parts);
        assert!(matches!(
            &parts[0],
            MessagePart::Tool {
                output_ref: None,
                diff_ref: None,
                ..
            }
        ));
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolResult {
                id: "t1".into(),
                is_error: false,
                output: Some("hello".into()),
                diff: Some(ToolDiff {
                    path: "/w/a".into(),
                    old_text: None,
                    new_text: "x\n".into(),
                }),
            },
        );
        apply_sidecar_refs("chat-9", &mut parts);
        apply_sidecar_refs("chat-9", &mut parts);
        match &parts[0] {
            MessagePart::Tool {
                output_ref,
                diff_ref,
                ..
            } => {
                assert_eq!(output_ref.as_deref(), None);
                assert_eq!(diff_ref.as_deref(), Some("chat-9/t1.diff"));
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn subagent_events_refresh_the_spawn_chip_in_place() {
        use space_proto::DoneStatus;
        let mut parts = Vec::new();
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "toolu_sub".into(),
                call: ToolCall::Unknown {
                    name: "Agent".into(),
                    input: None,
                },
            },
        );

        fold_event_into_parts(
            &mut parts,
            &AgentEvent::Subagent {
                parent_tool_use_id: "toolu_sub".into(),
                event: Box::new(AgentEvent::TextDelta {
                    text: "scanning\nfound 3 issues".into(),
                }),
            },
        );
        match &parts[0] {
            MessagePart::Tool {
                subagent_status,
                subagent_tail,
                ..
            } => {
                assert_eq!(*subagent_status, Some(SubagentStatus::Running));
                assert_eq!(*subagent_tail, None);
            }
            other => panic!("{other:?}"),
        }

        fold_event_into_parts(
            &mut parts,
            &AgentEvent::Subagent {
                parent_tool_use_id: "toolu_sub".into(),
                event: Box::new(AgentEvent::Done {
                    status: DoneStatus::Completed,
                    result: None,
                    error: None,
                    session_id: None,
                }),
            },
        );
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::Subagent {
                parent_tool_use_id: "toolu_sub".into(),
                event: Box::new(AgentEvent::TextDelta {
                    text: "late flush".into(),
                }),
            },
        );
        match &parts[0] {
            MessagePart::Tool {
                subagent_status, ..
            } => assert_eq!(*subagent_status, Some(SubagentStatus::Done)),
            other => panic!("{other:?}"),
        }

        fold_event_into_parts(
            &mut parts,
            &AgentEvent::Subagent {
                parent_tool_use_id: "toolu_sub".into(),
                event: Box::new(AgentEvent::Steered {
                    assistant_message_id: None,
                    next_assistant_message_id: None,
                }),
            },
        );
        assert!(matches!(
            &parts[0],
            MessagePart::Tool {
                subagent_status: Some(SubagentStatus::Running),
                ..
            }
        ));

        assert_eq!(parts.len(), 1);
    }

    #[test]
    fn subagent_events_never_decorate_a_non_spawn_chip() {
        use space_proto::DoneStatus;
        let mut parts = Vec::new();
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::ToolCall {
                id: "toolu_bash".into(),
                call: ToolCall::Exec {
                    command: "git clone …".into(),
                },
            },
        );
        fold_event_into_parts(
            &mut parts,
            &AgentEvent::Subagent {
                parent_tool_use_id: "toolu_bash".into(),
                event: Box::new(AgentEvent::Done {
                    status: DoneStatus::Completed,
                    result: None,
                    error: None,
                    session_id: None,
                }),
            },
        );
        match &parts[0] {
            MessagePart::Tool {
                subagent_status, ..
            } => assert_eq!(*subagent_status, None),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn sidecar_payload_carries_full_texts() {
        assert_eq!(
            sidecar_payload(&AgentEvent::TextDelta { text: "x".into() }),
            None
        );
        assert_eq!(
            sidecar_payload(&AgentEvent::ToolResult {
                id: "t".into(),
                is_error: false,
                output: Some("   \n".into()),
                diff: None,
            }),
            None,
            "blank output uploads nothing"
        );
        let payload = sidecar_payload(&AgentEvent::ToolResult {
            id: "t".into(),
            is_error: true,
            output: Some("full output".into()),
            diff: None,
        })
        .unwrap();
        assert_eq!(payload.part_id, "t");
        assert_eq!(payload.output.as_deref(), Some("full output"));
    }
}
