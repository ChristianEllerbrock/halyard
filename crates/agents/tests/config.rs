use orch_agents::config::{builtin_agents, kind_binary, load};
use orch_core::model::{AgentKind, AgentMode};
use std::path::PathBuf;

fn tmp(name: &str, content: Option<&str>) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("orch-cfg-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("agents.toml");
    let _ = std::fs::remove_file(&p);
    if let Some(c) = content {
        std::fs::write(&p, c).unwrap();
    }
    p
}

#[test]
fn missing_or_empty_file_gives_builtins() {
    let b = builtin_agents();
    assert_eq!(
        b.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        ["claude", "grok", "agy", "copilot"]
    );
    assert!(
        b.iter()
            .all(|a| a.auto_approve && a.mode == AgentMode::Headless)
    );
    assert_eq!(load(&tmp("missing", None)).unwrap(), b);
    assert_eq!(load(&tmp("empty", Some(""))).unwrap(), b);
}

#[test]
fn parses_full_and_minimal_entries() {
    let p = tmp(
        "full",
        Some(
            r#"
[[agent]]
name = "opus"
kind = "claude"
command = "/opt/claude"
mode = "interactive"
extra_args = ["--model", "opus"]
auto_approve = false
description = "big"

[[agent]]
name = "g"
kind = "grok"
"#,
        ),
    );
    let a = load(&p).unwrap();
    assert_eq!(a.len(), 2);
    assert_eq!(a[0].command, "/opt/claude");
    assert_eq!(a[0].mode, AgentMode::Interactive);
    assert!(!a[0].auto_approve);
    assert_eq!(a[0].extra_args, ["--model", "opus"]);
    assert_eq!(a[1].command, "grok");
    assert_eq!(a[1].kind, AgentKind::Grok);
    assert!(a[1].auto_approve);
    assert_eq!(kind_binary(AgentKind::Agy), "agy");
}

#[test]
fn rejects_duplicates_bad_kind_and_empty_names() {
    let dup = tmp(
        "dup",
        Some("[[agent]]\nname=\"a\"\nkind=\"agy\"\n[[agent]]\nname=\"a\"\nkind=\"grok\"\n"),
    );
    assert!(load(&dup).unwrap_err().to_string().contains('a'));
    assert!(load(&tmp("kind", Some("[[agent]]\nname=\"a\"\nkind=\"gpt\"\n"))).is_err());
    assert!(load(&tmp("noname", Some("[[agent]]\nname=\"\"\nkind=\"agy\"\n"))).is_err());
    assert!(load(&tmp("bad", Some("[[agent"))).is_err());
}

#[test]
fn acp_mode_parses_and_agy_has_an_acp_server() {
    let p = tmp(
        "acp",
        Some("[[agent]]\nname = \"agy-acp\"\nkind = \"agy\"\nmode = \"acp\"\n"),
    );
    let a = load(&p).unwrap();
    assert_eq!(a[0].mode, AgentMode::Acp);
    let req = orch_agents::RunRequest {
        cwd: "/w".into(),
        ..Default::default()
    };
    let cmd = orch_agents::adapter_for(a[0].clone())
        .acp_command(&req)
        .unwrap();
    assert_eq!(cmd.program, "agy");
    assert_eq!(cmd.args, ["acp", "--dangerously-skip-permissions"]);
    // CLIs without an ACP server say so.
    let mut grok = a[0].clone();
    grok.kind = AgentKind::Grok;
    assert!(orch_agents::adapter_for(grok).acp_command(&req).is_none());
}
