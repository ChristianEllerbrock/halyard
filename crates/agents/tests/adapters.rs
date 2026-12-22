//! Fixture-driven tests: recorded real CLI output must normalize to the expected events.

use orch_agents::{AgentAdapter, RunRequest, adapter_for};
use orch_core::model::{AgentEventKind as K, AgentKind, AgentMode, AgentSpec};
use std::path::PathBuf;

const ALL: [AgentKind; 4] = [
    AgentKind::Claude,
    AgentKind::Grok,
    AgentKind::Agy,
    AgentKind::Copilot,
];

fn spec(kind: AgentKind, cmd: &str) -> AgentSpec {
    AgentSpec {
        name: cmd.into(),
        kind,
        command: cmd.into(),
        mode: AgentMode::Headless,
        extra_args: vec!["--model".into(), "m1".into()],
        auto_approve: true,
        description: String::new(),
    }
}

fn parse_fixture(adapter: &dyn AgentAdapter, file: &str) -> Vec<K> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(file);
    let text = std::fs::read_to_string(path).unwrap();
    let mut p = adapter.new_parser();
    text.lines().flat_map(|l| p.parse_line(l)).collect()
}

fn summary(events: &[K]) -> Vec<&'static str> {
    events
        .iter()
        .map(|e| match e {
            K::SessionStarted { .. } => "session",
            K::UserMessage { .. } => "user",
            K::Text { .. } => "text",
            K::Thinking { .. } => "thinking",
            K::ToolStart { .. } => "tool_start",
            K::ToolEnd { .. } => "tool_end",
            K::Subagent { .. } => "subagent",
            K::SubagentStarted { .. } => "subagent_started",
            K::SubagentEnded { .. } => "subagent_ended",
            K::Result { .. } => "result",
            K::Error { .. } => "error",
        })
        .collect()
}

fn final_result(events: &[K]) -> (bool, Option<String>) {
    match events.last() {
        Some(K::Result { success, text, .. }) => (*success, text.clone()),
        other => panic!("last event not a result: {other:?}"),
    }
}

fn tool_ids_match(events: &[K]) {
    let starts: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let K::ToolStart { id, .. } = e {
                Some(id)
            } else {
                None
            }
        })
        .collect();
    let ends: Vec<_> = events
        .iter()
        .filter_map(|e| {
            if let K::ToolEnd { id, .. } = e {
                Some(id)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(starts.len(), 1, "one tool call in fixture");
    assert_eq!(starts, ends, "ToolEnd ids match ToolStart ids");
}

#[test]
fn claude_fixture() {
    let a = adapter_for(spec(AgentKind::Claude, "claude"));
    let ev = parse_fixture(a.as_ref(), "claude_basic.jsonl");
    assert_eq!(
        summary(&ev),
        ["session", "tool_start", "tool_end", "text", "result"]
    );
    match &ev[0] {
        K::SessionStarted { session_id, model } => {
            assert_eq!(session_id, "51f60976-2ebe-4d0d-8442-178cfff80752");
            assert_eq!(model.as_deref(), Some("claude-opus-5-5"));
        }
        e => panic!("{e:?}"),
    }
    match &ev[1] {
        K::ToolStart { name, input, .. } => {
            assert_eq!(name, "Write");
            assert!(input.get("file_path").is_some());
        }
        e => panic!("{e:?}"),
    }
    match &ev[2] {
        K::ToolEnd {
            output, is_error, ..
        } => {
            assert!(!is_error);
            assert!(output.as_deref().unwrap().contains("File created"));
        }
        e => panic!("{e:?}"),
    }
    tool_ids_match(&ev);
    assert_eq!(final_result(&ev), (true, Some("DONE".into())));
    if let Some(K::Result {
        cost_usd,
        input_tokens,
        output_tokens,
        ..
    }) = ev.last()
    {
        assert!(cost_usd.unwrap() > 0.0);
        assert_eq!(*input_tokens, Some(4));
        assert_eq!(*output_tokens, Some(112));
    }
}

#[test]
fn grok_fixture() {
    let a = adapter_for(spec(AgentKind::Grok, "grok"));
    let ev = parse_fixture(a.as_ref(), "grok_basic.jsonl");
    let s = summary(&ev);
    assert_eq!(s.first(), Some(&"session"));
    assert_eq!(s[1], "user");
    assert!(s.contains(&"thinking"));
    assert_eq!(s.iter().filter(|x| **x == "text").count(), 2);
    tool_ids_match(&ev);
    assert!(
        ev.iter()
            .all(|e| !matches!(e, K::Thinking { delta: false, .. })),
        "grok thinking is delta-streamed"
    );
    match ev
        .iter()
        .find(|e| matches!(e, K::ToolStart { .. }))
        .unwrap()
    {
        K::ToolStart { name, input, .. } => {
            assert_eq!(name, "write");
            assert!(
                input.is_object(),
                "arguments JSON string was parsed: {input}"
            );
        }
        _ => unreachable!(),
    }
    let (ok, text) = final_result(&ev);
    assert!(ok);
    assert!(text.unwrap().ends_with("DONE"));
    match ev.last() {
        Some(K::Result {
            input_tokens,
            output_tokens,
            ..
        }) => {
            assert_eq!(*input_tokens, Some(12462));
            assert_eq!(*output_tokens, Some(189));
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn agy_fixture() {
    let a = adapter_for(spec(AgentKind::Agy, "agy"));
    let ev = parse_fixture(a.as_ref(), "agy_basic.jsonl");
    assert_eq!(
        summary(&ev),
        [
            "session",
            "tool_start",
            "tool_end",
            "text",
            "text",
            "result"
        ]
    );
    match &ev[0] {
        K::SessionStarted { session_id, .. } => {
            assert_eq!(session_id, "ecead8c9-8767-4b5c-a8ff-431749bd6de6")
        }
        e => panic!("{e:?}"),
    }
    tool_ids_match(&ev);
    assert_eq!(final_result(&ev), (true, Some("DONE\n".into())));
    match ev.last() {
        Some(K::Result {
            input_tokens,
            output_tokens,
            ..
        }) => {
            assert_eq!(*input_tokens, Some(11666));
            assert_eq!(*output_tokens, Some(316));
        }
        e => panic!("{e:?}"),
    }
}

#[test]
fn parsers_never_panic_on_garbage() {
    for kind in ALL {
        let a = adapter_for(spec(kind, "x"));
        let mut p = a.new_parser();
        assert!(p.parse_line("").is_empty());
        assert!(p.parse_line("   ").is_empty());
        assert!(matches!(
            p.parse_line("{not json").as_slice(),
            [K::Error { .. }]
        ));
        assert!(p.parse_line(r#"{"type":"something_new"}"#).is_empty());
        assert!(p.parse_line(r#"{"event":"something_new"}"#).is_empty());
        // wrong shapes for known types must not panic
        for l in [
            r#"{"type":"assistant","message":null}"#,
            r#"{"type":"assistant","message":{"content":"str"}}"#,
            r#"{"type":"result"}"#,
            r#"{"type":"tool_call","subtype":"started"}"#,
            r#"{"event":"step_update","step_update":5}"#,
            r#"{"event":"result"}"#,
            r#"[1,2,3]"#,
            r#""just a string""#,
        ] {
            let _ = p.parse_line(l);
        }
    }
}

fn req() -> RunRequest {
    RunRequest {
        prompt: "do X".into(),
        cwd: "/work/wt".into(),
        resume_session: Some("S1".into()),
        mcp_config: Some("/tmp/mcp.json".into()),
        system_prompt: Some("You orchestrate.".into()),
        model: None,
        extra_dirs: vec![],
    }
}

#[test]
fn extra_folders_come_before_another_flag() {
    for kind in ALL {
        let a = adapter_for(spec(kind, "x"));
        let r = RunRequest {
            extra_dirs: vec!["/src/api".into(), "/src/web".into()],
            ..req()
        };
        for c in [a.headless_command(&r), a.interactive_command(&r)] {
            assert!(has_pair(&c.args, "--add-dir", "/src/api"), "{:?}", c.args);
            let last = c.args.iter().position(|a| a == "/src/web").unwrap();
            // claude would take a prompt that follows as one more folder.
            assert!(c.args[last + 1].starts_with("--"), "{:?}", c.args);
        }
    }
}

#[test]
fn a_task_model_is_passed_after_the_agents_own_args() {
    for kind in ALL {
        let spec = AgentSpec {
            name: "x".into(),
            kind,
            command: "x".into(),
            mode: AgentMode::Headless,
            extra_args: vec!["--model".into(), "configured".into()],
            auto_approve: true,
            description: String::new(),
        };
        let a = orch_agents::adapter_for(spec);
        let mut r = req();
        r.model = Some("opus".into());
        let args = a.headless_command(&r).args;
        let last = args.iter().rposition(|x| x == "--model").unwrap();
        assert_eq!(args[last + 1], "opus", "{kind:?}");
        let none = a.headless_command(&req()).args;
        assert_eq!(
            none.iter().filter(|x| *x == "--model").count(),
            1,
            "{kind:?}"
        );
    }
}

fn has_pair(args: &[String], flag: &str, val: &str) -> bool {
    args.windows(2).any(|w| w[0] == flag && w[1] == val)
}

#[test]
fn claude_commands() {
    let a = adapter_for(spec(AgentKind::Claude, "claude"));
    let c = a.headless_command(&req());
    assert_eq!(c.program, "claude");
    assert_eq!(c.cwd, PathBuf::from("/work/wt"));
    assert!(has_pair(&c.args, "-p", "do X"));
    assert!(has_pair(&c.args, "--output-format", "stream-json"));
    assert!(c.args.contains(&"--verbose".into()));
    assert!(has_pair(&c.args, "--permission-mode", "bypassPermissions"));
    assert!(has_pair(&c.args, "--resume", "S1"));
    assert!(has_pair(&c.args, "--mcp-config", "/tmp/mcp.json"));
    assert!(has_pair(
        &c.args,
        "--append-system-prompt",
        "You orchestrate."
    ));
    assert!(has_pair(&c.args, "--model", "m1"));
    let i = a.interactive_command(&req());
    assert!(!i.args.contains(&"-p".into()) && !i.args.contains(&"--output-format".into()));
    assert_eq!(i.args.last().map(String::as_str), Some("do X"));
}

#[test]
fn grok_commands() {
    let a = adapter_for(spec(AgentKind::Grok, "grok"));
    let c = a.headless_command(&req());
    assert!(has_pair(&c.args, "-p", "do X"));
    assert!(has_pair(&c.args, "--cwd", "/work/wt"));
    assert!(c.args.contains(&"--always-approve".into()));
    assert!(has_pair(&c.args, "--resume", "S1"));
    assert!(has_pair(&c.args, "--rules", "You orchestrate."));
    assert!(!c.args.iter().any(|x| x.contains("mcp")));
}

#[test]
fn agy_commands() {
    let a = adapter_for(spec(AgentKind::Agy, "agy"));
    let c = a.headless_command(&req());
    assert!(c.args.contains(&"--dangerously-skip-permissions".into()));
    assert!(has_pair(&c.args, "--conversation", "S1"));
    let p_idx = c.args.iter().position(|x| x == "-p").unwrap();
    assert_eq!(c.args[p_idx + 1], "You orchestrate.\n\ndo X");
    let i = a.interactive_command(&req());
    assert!(
        has_pair(&i.args, "-i", "You orchestrate.\n\ndo X")
            || i.args.iter().any(|x| x.ends_with("do X"))
    );
}

#[test]
fn no_auto_approve_omits_flags() {
    for (kind, flag) in [
        (AgentKind::Claude, "bypassPermissions"),
        (AgentKind::Grok, "--always-approve"),
        (AgentKind::Agy, "--dangerously-skip-permissions"),
        (AgentKind::Copilot, "--allow-all"),
    ] {
        let mut s = spec(kind, "x");
        s.auto_approve = false;
        let c = adapter_for(s).headless_command(&RunRequest {
            prompt: "p".into(),
            ..Default::default()
        });
        assert!(!c.args.iter().any(|a| a == flag), "{kind:?}");
    }
}

#[test]
fn grok_drops_nameless_placeholder_tool_calls() {
    let mut p = adapter_for(spec(AgentKind::Grok, "grok")).new_parser();
    let started = r#"{"type":"tool_call","subtype":"started","call_id":"c2","tool_call":{"function":{"name":"","arguments":null}}}"#;
    let done =
        r#"{"type":"tool_call","subtype":"completed","call_id":"c2","tool_call":{"function":{}}}"#;
    assert!(p.parse_line(started).is_empty());
    assert!(p.parse_line(done).is_empty());
    // A named call afterwards still comes through, start and end.
    let s = r#"{"type":"tool_call","subtype":"started","call_id":"c3","tool_call":{"function":{"name":"glob","arguments":"{}"}}}"#;
    let e = r#"{"type":"tool_call","subtype":"completed","call_id":"c3","tool_call":{"function":{"name":"glob","result":{"success":{}}}}}"#;
    assert_eq!(p.parse_line(s).len(), 1);
    assert_eq!(p.parse_line(e).len(), 1);
}

#[test]
fn copilot_fixture() {
    let a = adapter_for(spec(AgentKind::Copilot, "copilot"));
    let ev = parse_fixture(a.as_ref(), "copilot_basic.jsonl");
    assert_eq!(
        summary(&ev),
        [
            "session",
            "tool_start",
            "tool_end",
            "tool_start",
            "tool_end",
            "text",
            "result"
        ]
    );
    assert!(matches!(&ev[0], K::SessionStarted { model: Some(m), .. } if m == "claude-sonnet-5.5"));
    assert!(matches!(&ev[1], K::ToolStart { name, input, .. }
        if name == "view" && input["path"] == "/work/repo/hello.txt"));
    assert!(
        matches!(&ev[2], K::ToolEnd { output: Some(o), is_error: false, .. }
        if o.contains("heron"))
    );
    assert_eq!(final_result(&ev), (true, Some("heron".into())));
    assert!(matches!(
        ev.last(),
        Some(K::Result {
            output_tokens: Some(190),
            cost_usd: None,
            ..
        })
    ));
}

#[test]
fn copilot_failure_and_resume() {
    let a = adapter_for(spec(AgentKind::Copilot, "copilot"));
    let mut p = a.new_parser();
    let mut ev = Vec::new();
    // The caller knows the id of a session it resumes: it is not reported again.
    for l in [
        r#"{"type":"session.resume","data":{"selectedModel":"m"}}"#,
        r#"{"type":"session.model_change","data":{"newModel":"m"}}"#,
        r#"{"type":"session.error","data":{"message":"Model \"x\" is not available."}}"#,
        r#"{"type":"result","sessionId":"S1","exitCode":1}"#,
    ] {
        ev.extend(p.parse_line(l));
    }
    assert_eq!(summary(&ev), ["error", "result"]);
    let (ok, text) = final_result(&ev);
    assert!(!ok && text.unwrap().contains("not available"));
}

#[test]
fn copilot_commands() {
    let a = adapter_for(spec(AgentKind::Copilot, "copilot"));
    let c = a.headless_command(&req());
    assert!(has_pair(&c.args, "-p", "You orchestrate.\n\ndo X"));
    assert!(has_pair(&c.args, "--output-format", "json"));
    assert!(c.args.contains(&"--allow-all".into()));
    assert!(c.args.contains(&"--resume=S1".into()));
    assert!(has_pair(
        &c.args,
        "--additional-mcp-config",
        "@/tmp/mcp.json"
    ));
    let i = a.interactive_command(&req());
    assert!(has_pair(&i.args, "-i", "You orchestrate.\n\ndo X"));
    assert!(!i.args.contains(&"-p".into()) && !i.args.contains(&"--no-ask-user".into()));
}

/// The tools a sub-agent used, by the call that started it.
fn subagent_tools(events: &[K]) -> Vec<(&str, &str)> {
    let mut tools = Vec::new();
    for e in events {
        if let K::Subagent { id, event } = e
            && let K::ToolStart { name, .. } = &**event
        {
            tools.push((id.as_str(), name.as_str()));
        }
    }
    tools
}

fn ids(events: &[K], of: fn(&K) -> Option<&String>) -> Vec<&str> {
    events
        .iter()
        .filter_map(of)
        .map(|s| s.as_str())
        .collect::<Vec<_>>()
}

fn starts<'a>(events: &'a [K], tool: &str) -> Vec<&'a str> {
    let id = |e: &'a K| match e {
        K::ToolStart { id, name, .. } if name == tool => Some(id.as_str()),
        _ => None,
    };
    events.iter().filter_map(id).collect()
}

fn started(e: &K) -> Option<&String> {
    match e {
        K::SubagentStarted { id } => Some(id),
        _ => None,
    }
}

fn ended(e: &K) -> Option<&String> {
    match e {
        K::SubagentEnded {
            id, success: true, ..
        } => Some(id),
        _ => None,
    }
}

#[test]
fn claude_subagents_are_kept_apart() {
    let a = adapter_for(spec(AgentKind::Claude, "claude"));
    let ev = parse_fixture(&*a, "claude_subagents.jsonl");
    let calls = starts(&ev, "Agent");
    assert_eq!(calls.len(), 2);
    assert_eq!(ids(&ev, started), calls);
    assert_eq!(ids(&ev, ended), calls);
    assert_eq!(
        subagent_tools(&ev),
        [(calls[0], "Read"), (calls[1], "Read")]
    );
    // The agent itself read nothing.
    assert!(starts(&ev, "Read").is_empty());
    let reports: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            K::SubagentEnded { text, .. } => text.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(reports, ["alpha", "beta"]);
}

#[test]
fn copilot_subagents_are_kept_apart() {
    let a = adapter_for(spec(AgentKind::Copilot, "copilot"));
    let ev = parse_fixture(&*a, "copilot_subagents.jsonl");
    let calls = starts(&ev, "task");
    assert_eq!(calls.len(), 2);
    assert_eq!(ids(&ev, started), calls);
    assert_eq!(ids(&ev, ended), calls);
    assert_eq!(
        subagent_tools(&ev),
        [(calls[0], "view"), (calls[1], "view")]
    );
    assert!(starts(&ev, "view").is_empty());
    // Neither its model nor its answer is taken for the agent's.
    let models: Vec<_> = ev
        .iter()
        .filter_map(|e| match e {
            K::SessionStarted { model, .. } => model.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(models, ["claude-sonnet-5.5"]);
    let (ok, text) = final_result(&ev);
    assert!(ok && text.unwrap().starts_with("The two words are"));
}

#[test]
fn agy_subagents_show_their_start() {
    let a = adapter_for(spec(AgentKind::Agy, "agy"));
    let ev = parse_fixture(&*a, "agy_subagents.jsonl");
    assert_eq!(starts(&ev, "invoke_subagent"), ["step-2-0", "step-3-0"]);
    assert_eq!(
        summary(&ev),
        ["tool_start", "tool_end", "tool_start", "tool_end"]
    );
    assert!(matches!(&ev[0], K::ToolStart { input, .. }
        if input["description"] == "File A Reader" && input["prompt"].is_string()));
}
