//! How the thread shows a tool call: what kind of tool it is (the CLIs name the same
//! tools differently), a short label, and the parts worth showing (file content, a diff, a
//! command's output). Pure functions, so they are tested without a window.

use serde_json::Value;

/// What a tool does, whatever the CLI calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Read,
    Write,
    Edit,
    Run,
    Search,
    List,
    Fetch,
    Plan,
    /// Starts a sub-agent.
    Agent,
    Other,
}

impl ToolKind {
    /// Tools that only look around; runs of them are grouped into one line.
    pub fn is_quiet(self) -> bool {
        matches!(self, ToolKind::Read | ToolKind::Search | ToolKind::List)
    }
}

/// A tool call, readied for display.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    pub kind: ToolKind,
    /// The verb shown first: "Read", "Run", or the tool's own name for unknown tools.
    pub label: String,
    /// What it acts on: a path, a command, a pattern.
    pub target: Option<String>,
    /// The file it touches, as the CLI gave it (absolute or relative to the worktree).
    pub path: Option<String>,
    /// A written file's new content, or what a sub-agent was asked.
    pub content: Option<String>,
    /// An edit's replaced and replacing text.
    pub old: Option<String>,
    pub new: Option<String>,
    /// A plan's steps: (title, status).
    pub steps: Vec<(String, String)>,
    /// Pretty-printed input, for tools we do not know.
    pub raw: Option<String>,
}

fn field(input: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| input.get(*k).and_then(Value::as_str))
        .map(str::to_string)
}

const PATH_KEYS: &[&str] = &[
    "file_path",
    "path",
    "Path",
    "target_file",
    "AbsolutePath",
    "TargetFile",
    "notebook_path",
];

/// Whether the tool keeps the agent's list of steps.
pub fn is_plan(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "todowrite" | "update_steps" | "update_plan"
    )
}

/// Classify a tool call by its name and input.
pub fn classify(name: &str, input: &Value) -> ToolInfo {
    let lower = name.to_ascii_lowercase();
    let kind = match lower.as_str() {
        "read" | "read_file" | "view_file" | "view" | "notebookread" => ToolKind::Read,
        "write" | "write_file" | "create" | "create_file" | "write_to_file" => ToolKind::Write,
        "edit"
        | "multiedit"
        | "edit_file"
        | "search_replace"
        | "str_replace"
        | "replace_file_content"
        | "notebookedit" => ToolKind::Edit,
        "bash" | "run_command" | "run_terminal_cmd" | "shell" | "exec" => ToolKind::Run,
        "grep" | "rg" | "search" | "codebase_search" | "grep_search" | "find_by_name" => {
            ToolKind::Search
        }
        "glob" | "ls" | "list_dir" | "list_directory" => ToolKind::List,
        "webfetch" | "web_fetch" | "websearch" | "web_search" | "read_url_content" => {
            ToolKind::Fetch
        }
        "agent" | "task" | "spawn_subagent" | "invoke_subagent" => ToolKind::Agent,
        _ if is_plan(name) => ToolKind::Plan,
        _ => ToolKind::Other,
    };
    let path = field(input, PATH_KEYS);
    let mut info = ToolInfo {
        kind,
        label: String::new(),
        target: None,
        path: None,
        content: None,
        old: None,
        new: None,
        steps: Vec::new(),
        raw: None,
    };
    match kind {
        ToolKind::Read => {
            info.label = "Read".into();
            info.path = path;
        }
        ToolKind::Write => {
            info.label = "Write".into();
            info.path = path;
            info.content = field(input, &["content", "contents", "CodeContent", "file_text"]);
        }
        ToolKind::Edit => {
            info.label = "Edit".into();
            info.path = path;
            info.old = field(input, &["old_string", "old_str", "TargetContent"]);
            info.new = field(input, &["new_string", "new_str", "ReplacementContent"]);
            // MultiEdit: show its edits one after another.
            if info.old.is_none()
                && let Some(edits) = input.get("edits").and_then(Value::as_array)
            {
                let part = |k: &str| {
                    edits
                        .iter()
                        .filter_map(|e| e.get(k).and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                info.old = Some(part("old_string"));
                info.new = Some(part("new_string"));
            }
        }
        ToolKind::Run => {
            info.label = "Run".into();
            info.target = field(input, &["command", "CommandLine", "cmd"]);
        }
        ToolKind::Search => {
            info.label = "Search".into();
            let what = field(input, &["pattern", "query", "Query", "Pattern", "regex"]);
            info.target = match (what, path) {
                (Some(w), Some(p)) => Some(format!("{w}  in {p}")),
                (w, p) => w.or(p),
            };
        }
        ToolKind::List => {
            info.label = "List".into();
            info.target = field(
                input,
                &[
                    "pattern",
                    "target_directory",
                    "path",
                    "DirectoryPath",
                    "glob",
                ],
            );
        }
        ToolKind::Fetch => {
            info.label = if lower.contains("search") {
                "Search the web"
            } else {
                "Fetch"
            }
            .into();
            info.target = field(input, &["url", "Url", "query"]);
        }
        ToolKind::Plan => {
            info.label = "Update plan".into();
            let list = input
                .get("todos")
                .or_else(|| input.get("steps"))
                .or_else(|| input.get("plan"))
                .and_then(Value::as_array);
            info.steps = list
                .into_iter()
                .flatten()
                .filter_map(|s| {
                    let title = field(s, &["content", "title", "step", "text"])?;
                    let status = field(s, &["status"]).unwrap_or_default();
                    Some((title, status))
                })
                .collect();
        }
        ToolKind::Agent => {
            info.label = "Sub-agent".into();
            info.content = field(input, &["prompt"]);
            info.target = field(input, &["description", "name", "prompt"]);
        }
        ToolKind::Other => {
            info.label = name.to_string();
            info.target = input
                .as_object()
                .and_then(|o| o.values().find_map(Value::as_str))
                .or_else(|| input.as_str())
                .map(str::to_string);
            if !input.is_null() && input.as_object().is_none_or(|o| !o.is_empty()) {
                info.raw = serde_json::to_string_pretty(input).ok();
            }
        }
    }
    if info.target.is_none() {
        info.target = info.path.clone();
    }
    info.target = info
        .target
        .map(|t| t.lines().next().unwrap_or_default().trim().to_string())
        .filter(|t| !t.is_empty());
    info
}

/// `path` relative to `base` when it lies inside it, else relative to any task worktree
/// (`…/.halyard/worktrees/<id>/`): a merged task's worktree is gone, its paths are not.
pub fn relative<'a>(path: &'a str, base: Option<&str>) -> &'a str {
    const WORKTREES: &str = ".halyard/worktrees/";
    let rest = base
        .and_then(|b| path.strip_prefix(b.trim_end_matches('/')))
        .filter(|r| r.is_empty() || r.starts_with('/'))
        .or_else(|| {
            let after = &path[path.find(WORKTREES)? + WORKTREES.len()..];
            Some(after.find('/').map_or("", |i| &after[i..]))
        });
    match rest.map(|r| r.trim_start_matches('/')) {
        Some("") => ".",
        Some(r) => r,
        None => path,
    }
}

/// A tool's output, made readable: grok wraps results in JSON (`{"success": {...}}`); the
/// text inside is pulled out. Anything else is returned as is.
pub fn clean_output(output: &str) -> String {
    let trimmed = output.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[')) {
        return output.to_string();
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return output.to_string();
    };
    fn find(v: &Value) -> Option<String> {
        const KEYS: &[&str] = &[
            "tool_output_for_prompt",
            "output",
            "stdout",
            "text",
            "content",
            "result",
            "Content",
        ];
        match v {
            Value::Object(o) => {
                for k in KEYS {
                    if let Some(s) = o.get(*k).and_then(Value::as_str)
                        && !s.trim().is_empty()
                    {
                        return Some(s.to_string());
                    }
                }
                o.values().find_map(find)
            }
            Value::Array(a) => {
                let parts: Vec<String> = a.iter().filter_map(find).collect();
                (!parts.is_empty()).then(|| parts.join("\n"))
            }
            _ => None,
        }
    }
    find(&v).unwrap_or_else(|| serde_json::to_string_pretty(&v).unwrap_or_default())
}

/// The first `max` lines of `text` and how many lines it has.
pub fn head(text: &str, max: usize) -> (String, usize) {
    let total = text.lines().count();
    if total <= max {
        (text.trim_end().to_string(), total)
    } else {
        (text.lines().take(max).collect::<Vec<_>>().join("\n"), total)
    }
}

/// One line of an edit's diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Removed(String),
    Added(String),
}

/// A line diff from `old` to `new`.
pub fn diff_lines(old: &str, new: &str) -> Vec<DiffLine> {
    use similar::{ChangeTag, TextDiff};
    TextDiff::from_lines(old, new)
        .iter_all_changes()
        .map(|c| {
            let text = c.value().trim_end_matches('\n').to_string();
            match c.tag() {
                ChangeTag::Equal => DiffLine::Same(text),
                ChangeTag::Delete => DiffLine::Removed(text),
                ChangeTag::Insert => DiffLine::Added(text),
            }
        })
        .collect()
}

/// For a group of quiet tools: "Read 3 files, searched 2 times".
pub fn group_summary(kinds: &[ToolKind]) -> String {
    let count = |k: ToolKind| kinds.iter().filter(|x| **x == k).count();
    let mut parts = Vec::new();
    let plural = |n: usize, one: &str, many: &str| {
        if n == 1 {
            one.to_string()
        } else {
            format!("{n} {many}")
        }
    };
    let reads = count(ToolKind::Read);
    if reads > 0 {
        parts.push(format!("read {}", plural(reads, "1 file", "files")));
    }
    let searches = count(ToolKind::Search);
    if searches > 0 {
        parts.push(format!("searched {}", plural(searches, "once", "times")));
    }
    let lists = count(ToolKind::List);
    if lists > 0 {
        parts.push(format!("listed {}", plural(lists, "1 folder", "folders")));
    }
    let mut s = parts.join(", ");
    if let Some(first) = s.get(..1) {
        s = first.to_uppercase() + &s[1..];
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_clis_tools_are_recognized() {
        let cases = [
            (
                "Bash",
                json!({"command": "git status --short\nmore"}),
                ToolKind::Run,
                "git status --short",
            ),
            (
                "run_command",
                json!({"CommandLine": "ls"}),
                ToolKind::Run,
                "ls",
            ),
            (
                "Read",
                json!({"file_path": "/w/hello.js"}),
                ToolKind::Read,
                "/w/hello.js",
            ),
            (
                "read_file",
                json!({"Path": "/w/a.ts"}),
                ToolKind::Read,
                "/w/a.ts",
            ),
            (
                "grep",
                json!({"pattern": "TODO", "path": "src"}),
                ToolKind::Search,
                "TODO  in src",
            ),
            (
                "glob",
                json!({"target_directory": "LICENSE*"}),
                ToolKind::List,
                "LICENSE*",
            ),
            (
                "web_fetch",
                json!({"url": "https://x"}),
                ToolKind::Fetch,
                "https://x",
            ),
            (
                "spawn_subagent",
                json!({"prompt": "Read a.txt and report", "description": "Read a.txt"}),
                ToolKind::Agent,
                "Read a.txt",
            ),
        ];
        for (name, input, kind, target) in cases {
            let i = classify(name, &input);
            assert_eq!(i.kind, kind, "{name}");
            assert_eq!(i.target.as_deref(), Some(target), "{name}");
        }
    }

    #[test]
    fn writes_and_edits_keep_their_content() {
        let w = classify("write", &json!({"file_path": "/w/L", "content": "MIT\n"}));
        assert_eq!(
            (w.kind, w.content.as_deref()),
            (ToolKind::Write, Some("MIT\n"))
        );
        let e = classify(
            "search_replace",
            &json!({"file_path": "/w/h.js", "old_string": "Hello", "new_string": "Hi"}),
        );
        assert_eq!(e.kind, ToolKind::Edit);
        assert_eq!(
            (e.old.as_deref(), e.new.as_deref()),
            (Some("Hello"), Some("Hi"))
        );
        let m = classify(
            "MultiEdit",
            &json!({"file_path": "f", "edits": [{"old_string": "a", "new_string": "b"}, {"old_string": "c", "new_string": "d"}]}),
        );
        assert_eq!(
            (m.old.as_deref(), m.new.as_deref()),
            (Some("a\nc"), Some("b\nd"))
        );
    }

    #[test]
    fn plans_list_their_steps() {
        let p = classify(
            "update_steps",
            &json!({"steps": [{"title": "Copy", "status": "in_progress"}, {"title": "Test", "status": "pending"}]}),
        );
        assert_eq!(p.kind, ToolKind::Plan);
        assert_eq!(p.steps[0], ("Copy".into(), "in_progress".into()));
        let t = classify(
            "TodoWrite",
            &json!({"todos": [{"content": "A", "status": "completed"}]}),
        );
        assert_eq!(t.steps, [("A".to_string(), "completed".to_string())]);
    }

    #[test]
    fn unknown_tools_show_pretty_input() {
        let o = classify("mystery", &json!({"x": "y"}));
        assert_eq!(o.label, "mystery");
        assert!(o.raw.unwrap().contains("\"x\": \"y\""));
        assert!(classify("web_fetch", &json!({})).raw.is_none());
    }

    #[test]
    fn grok_outputs_are_unwrapped() {
        let s = r#"{"success":{"type":"SearchReplace","EditsApplied":{"tool_output_for_prompt":"The file was written"}}}"#;
        assert_eq!(clean_output(s), "The file was written");
        assert_eq!(clean_output("plain text"), "plain text");
        let fetched = r#"{"success":[{"type":"content","content":{"type":"text","text":"page"}}]}"#;
        assert_eq!(clean_output(fetched), "page");
    }

    #[test]
    fn paths_are_shown_relative_to_the_worktree() {
        assert_eq!(
            relative("/r/.halyard/w/1/src/a.js", Some("/r/.halyard/w/1")),
            "src/a.js"
        );
        assert_eq!(relative("/other/a.js", Some("/r")), "/other/a.js");
        assert_eq!(relative("a.js", None), "a.js");
        assert_eq!(
            relative("/r/.halyard/worktrees/fa37/src/x.md", None),
            "src/x.md"
        );
    }

    #[test]
    fn diffs_mark_changed_lines() {
        let d = diff_lines("a\nb\nc\n", "a\nB\nc\n");
        assert_eq!(
            d,
            [
                DiffLine::Same("a".into()),
                DiffLine::Removed("b".into()),
                DiffLine::Added("B".into()),
                DiffLine::Same("c".into()),
            ]
        );
    }

    #[test]
    fn groups_are_summarized() {
        use ToolKind::*;
        assert_eq!(
            group_summary(&[Read, Read, Search]),
            "Read 2 files, searched once"
        );
        assert_eq!(group_summary(&[List]), "Listed 1 folder");
        assert_eq!(head("1\n2\n3\n", 2), ("1\n2".to_string(), 3));
    }
}
