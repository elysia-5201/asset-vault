use super::config::estimate_tokens;
use serde_json::{json, Value};

pub(super) fn estimate_messages_tokens(llm_messages: &[Value]) -> u64 {
    let mut est = 0u64;
    for m in llm_messages {
        if let Some(s) = m.get("content").and_then(|v| v.as_str()) {
            est += estimate_tokens(s);
        } else if let Some(arr) = m.get("content").and_then(|v| v.as_array()) {
            for part in arr {
                if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                    est += estimate_tokens(t);
                } else if part.get("type").and_then(|v| v.as_str()) == Some("image_url") {
                    est += 1024;
                }
            }
        }
        if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tcs {
                if let Some(args) = tc.pointer("/function/arguments").and_then(|v| v.as_str()) {
                    est += estimate_tokens(args);
                }
            }
        }
    }
    est
}

fn estimate_message_text_tokens(msg: &Value) -> u64 {
    if let Some(s) = msg.get("content").and_then(|v| v.as_str()) {
        estimate_tokens(s)
    } else if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
        let mut sum = 0u64;
        for part in arr {
            if let Some(t) = part.get("text").and_then(|v| v.as_str()) {
                sum += estimate_tokens(t);
            } else if part.get("type").and_then(|v| v.as_str()) == Some("image_url") {
                sum += 1024;
            }
        }
        sum
    } else {
        0
    }
}

pub(super) fn estimate_goal_section_tokens(goal_json: Option<&str>) -> u64 {
    let Some(raw_goal) = goal_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return 0;
    };
    let Ok(goal) = serde_json::from_str::<Value>(raw_goal) else {
        return 0;
    };
    let phase = goal
        .get("phase")
        .and_then(|v| v.as_str())
        .unwrap_or("active");
    if phase == "complete" {
        return 0;
    }
    let objective = goal
        .get("objective")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if objective.is_empty() {
        return 0;
    }
    let mut lines = vec![
        "## Active Goal State".to_string(),
        format!("- Objective: {objective}"),
        format!("- Phase: {phase}"),
    ];
    if let Some(steps) = goal.get("steps").and_then(|v| v.as_array()) {
        if !steps.is_empty() {
            lines.push("- Steps:".to_string());
            for (idx, step) in steps.iter().enumerate() {
                let sid = step.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let title = step.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let status = step
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("pending");
                let note = step
                    .get("note")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if note.is_empty() {
                    lines.push(format!("  {}. [{}] {}: {}", idx + 1, status, sid, title));
                } else {
                    lines.push(format!(
                        "  {}. [{}] {}: {} ({})",
                        idx + 1,
                        status,
                        sid,
                        title,
                        note
                    ));
                }
            }
        }
    }
    lines.push(
        "- Call `update_goal` to keep step statuses and phase up to date as you make progress, and set `phase` to `\"complete\"` when finished."
            .to_string(),
    );
    estimate_tokens(&lines.join("\n"))
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn compute_context_breakdown(
    llm_messages: &[Value],
    goal_tokens: u64,
    attachments_tokens: u64,
    pruned_saved: u64,
) -> Value {
    let rest_start = if llm_messages
        .first()
        .is_some_and(|first| first.get("role").and_then(|v| v.as_str()) == Some("system"))
    {
        1
    } else {
        0
    };
    let last_user_idx = llm_messages[rest_start..]
        .iter()
        .rposition(|m| m.get("role").and_then(|v| v.as_str()) == Some("user"))
        .map(|i| rest_start + i);
    compute_context_breakdown_with_user_idx(
        llm_messages,
        goal_tokens,
        attachments_tokens,
        pruned_saved,
        last_user_idx,
    )
}

pub(super) fn compute_context_breakdown_with_user_idx(
    llm_messages: &[Value],
    goal_tokens: u64,
    attachments_tokens: u64,
    pruned_saved: u64,
    enriched_user_idx: Option<usize>,
) -> Value {
    let mut system_and_skills = 0u64;
    let mut tool_outputs = 0u64;
    let mut history = 0u64;

    let rest_start = if let Some(first) = llm_messages.first() {
        if first.get("role").and_then(|v| v.as_str()) == Some("system") {
            system_and_skills = estimate_message_text_tokens(first).saturating_sub(goal_tokens);
            1
        } else {
            0
        }
    } else {
        0
    };

    for (idx, m) in llm_messages.iter().enumerate().skip(rest_start) {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "tool" => {
                tool_outputs += estimate_message_text_tokens(m);
            }
            "assistant" => {
                history += estimate_message_text_tokens(m);
                if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
                    for tc in tcs {
                        if let Some(args) =
                            tc.pointer("/function/arguments").and_then(|v| v.as_str())
                        {
                            tool_outputs += estimate_tokens(args);
                        }
                    }
                }
            }
            "user" => {
                let mut t = estimate_message_text_tokens(m);
                if Some(idx) == enriched_user_idx {
                    t = t.saturating_sub(attachments_tokens);
                }
                history += t;
            }
            _ => {}
        }
    }

    let total_estimated =
        system_and_skills + goal_tokens + attachments_tokens + tool_outputs + history;

    json!({
        "systemAndSkills": system_and_skills,
        "goal": goal_tokens,
        "attachmentsAndReadme": attachments_tokens,
        "toolOutputs": tool_outputs,
        "history": history,
        "prunedSaved": pruned_saved,
        "totalEstimated": total_estimated,
    })
}
