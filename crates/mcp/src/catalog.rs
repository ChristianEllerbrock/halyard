//! The orchestrator's tools as the app shows them (Settings → Tools): read from the same
//! definitions the MCP server sends the AI, so the page cannot drift from what it sees.

use crate::tools::OrchestratorTools;
use serde_json::{Map, Value};

/// What calling a tool does, for the badge next to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolEffect {
    /// Only reads tasks, agents, output or diffs.
    Reads,
    /// Creates, starts, stops or messages tasks (agents run in their own worktrees).
    ChangesTasks,
    /// Changes the project itself; the user approves it unless the project allows auto-merge.
    NeedsApproval,
}

/// One parameter of a tool.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamDoc {
    pub name: String,
    /// JSON type, e.g. "string", "integer", "array of string".
    pub ty: String,
    pub required: bool,
    pub description: String,
}

/// One tool of the orchestrator's MCP server.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDoc {
    pub name: String,
    pub description: String,
    pub params: Vec<ParamDoc>,
    pub effect: ToolEffect,
}

/// Every tool the orchestrator gets, in a stable order: reads first, then what changes
/// tasks, then what needs approval; by name within each.
pub fn tool_catalog() -> Vec<ToolDoc> {
    let mut docs: Vec<ToolDoc> = OrchestratorTools::tool_router()
        .list_all()
        .into_iter()
        .map(|t| ToolDoc {
            effect: effect_of(&t.name),
            description: t.description.as_deref().unwrap_or_default().to_string(),
            params: params_of(&t.input_schema),
            name: t.name.into_owned(),
        })
        .collect();
    docs.sort_by(|a, b| (effect_rank(a.effect), &a.name).cmp(&(effect_rank(b.effect), &b.name)));
    docs
}

fn effect_rank(e: ToolEffect) -> u8 {
    match e {
        ToolEffect::Reads => 0,
        ToolEffect::ChangesTasks => 1,
        ToolEffect::NeedsApproval => 2,
    }
}

/// Every tool is listed here on purpose: a new tool shows as "changes tasks" until it is
/// placed, and the catalog test fails so it gets placed.
fn effect_of(name: &str) -> ToolEffect {
    match name {
        "list_agents" | "list_credentials" | "list_tasks" | "get_task" | "read_task_output"
        | "get_diff" | "wait_for_tasks" => ToolEffect::Reads,
        "merge_task" => ToolEffect::NeedsApproval,
        _ => ToolEffect::ChangesTasks,
    }
}

fn params_of(schema: &Map<String, Value>) -> Vec<ParamDoc> {
    let required: Vec<&str> = schema
        .get("required")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut params: Vec<ParamDoc> = props
        .iter()
        .map(|(name, p)| ParamDoc {
            name: name.clone(),
            ty: type_of(p),
            required: required.contains(&name.as_str()),
            description: p
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
        .collect();
    // Required first, keeping the schema's order otherwise.
    params.sort_by_key(|p| !p.required);
    params
}

/// A short type name from a property's JSON schema ("null" from `Option` is left out).
fn type_of(p: &Value) -> String {
    let base = match p.get("type") {
        Some(Value::String(t)) => t.clone(),
        Some(Value::Array(ts)) => ts
            .iter()
            .filter_map(Value::as_str)
            .filter(|t| *t != "null")
            .collect::<Vec<_>>()
            .join(" or "),
        _ => p
            .get("anyOf")
            .and_then(Value::as_array)
            .and_then(|alts| {
                alts.iter()
                    .map(type_of)
                    .find(|t| !t.is_empty() && t != "null")
            })
            .unwrap_or_else(|| "object".into()),
    };
    if base == "array"
        && let Some(items) = p.get("items")
    {
        return format!("array of {}", type_of(items));
    }
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tools placed as "changes tasks" on purpose (see `effect_of`).
    const CLASSIFIED_CHANGES: &[&str] = &[
        "create_task",
        "start_task",
        "send_message",
        "cancel_task",
        "retry_task",
        "save_handoff",
    ];

    #[test]
    fn every_tool_is_listed_with_a_description_and_placed() {
        let cat = tool_catalog();
        let names: Vec<&str> = cat.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names.len(), 14, "{names:?}");
        for t in &cat {
            assert!(!t.description.is_empty(), "{} has no description", t.name);
            if t.effect == ToolEffect::ChangesTasks {
                assert!(
                    CLASSIFIED_CHANGES.contains(&t.name.as_str()),
                    "place the new tool {} in effect_of",
                    t.name
                );
            }
        }
        assert_eq!(cat.last().unwrap().name, "merge_task");
        assert_eq!(cat.last().unwrap().effect, ToolEffect::NeedsApproval);
        assert_eq!(cat[0].effect, ToolEffect::Reads);
    }

    #[test]
    fn params_carry_types_requiredness_and_docs() {
        let cat = tool_catalog();
        let create = cat.iter().find(|t| t.name == "create_task").unwrap();
        let p = |n: &str| create.params.iter().find(|p| p.name == n).unwrap();
        assert!(p("title").required && p("title").ty == "string");
        assert!(!p("model").required && p("model").ty == "string");
        assert_eq!(p("depends_on").ty, "array of string");
        assert!(!p("start").required && p("start").ty == "boolean");
        assert!(p("agent").description.contains("list_agents"));
        assert!(create.params[0].required, "required parameters come first");
        let agents = cat.iter().find(|t| t.name == "list_agents").unwrap();
        assert!(agents.params.is_empty());
    }
}
