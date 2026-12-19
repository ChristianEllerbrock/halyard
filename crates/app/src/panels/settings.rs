//! Center tab: configured agents (can they be the orchestrator? connect/disconnect them)
//! and the orchestrator agent of the selected project.

use crate::state::{AppModel, ModelEvent};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px,
};
use orch_agents::mcp_link::McpLink;
use orch_core::model::{AgentKind, AgentMode, AgentSpec};
use std::collections::HashMap;

/// Which color a status line gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Green,
    Yellow,
    Red,
    Muted,
}

fn status_text(link: &McpLink) -> (String, Tone) {
    match link {
        McpLink::Builtin => ("Ready as orchestrator".into(), Tone::Green),
        McpLink::Connected => (
            "Connected \u{2014} can be the orchestrator".into(),
            Tone::Green,
        ),
        McpLink::NotConnected => (
            "Not connected \u{2014} connect it to use it as orchestrator".into(),
            Tone::Muted,
        ),
        McpLink::Outdated { command } => (
            format!("Connected to another Halyard build ({command}) \u{2014} reconnect"),
            Tone::Yellow,
        ),
        McpLink::Unknown(msg) => (msg.clone(), Tone::Red),
    }
}

/// The command as the user would type it: parts with spaces are single-quoted.
fn shell_join(cmd: &[String]) -> String {
    cmd.iter()
        .map(|p| {
            if p.contains(' ') {
                format!("'{}'", p.replace('\'', "'\\''"))
            } else {
                p.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Connect,
    Disconnect,
}

struct Confirm {
    action: Action,
    cmd: Vec<String>,
    running: bool,
}

#[derive(Default)]
struct Card {
    /// None while loading.
    link: Option<McpLink>,
    confirm: Option<Confirm>,
    /// Outcome of the last command: (text, ok).
    result: Option<(String, bool)>,
}

pub struct SettingsPanel {
    model: Entity<AppModel>,
    cards: HashMap<String, Card>,
    project_error: Option<String>,
    focus_handle: FocusHandle,
}

impl SettingsPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        let model = AppModel::global(cx);
        cx.subscribe(&model, |_, _, ev: &ModelEvent, cx| {
            if matches!(
                ev,
                ModelEvent::ProjectsChanged | ModelEvent::SelectionChanged
            ) {
                cx.notify();
            }
        })
        .detach();
        let mut this = Self {
            model,
            cards: HashMap::new(),
            project_error: None,
            focus_handle: cx.focus_handle(),
        };
        for agent in this.model.read(cx).agents() {
            this.reload(agent, cx);
        }
        this
    }

    /// Re-read one agent's status in the background.
    fn reload(&mut self, agent: AgentSpec, cx: &mut Context<Self>) {
        let name = agent.name.clone();
        self.cards.entry(name.clone()).or_default().link = None;
        let job = self.model.read(cx).agent_link_async(agent);
        cx.spawn(async move |this, cx| {
            let link = job.await;
            let _ = this.update(cx, |this, cx| {
                this.cards.entry(name).or_default().link = Some(link);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn ask(&mut self, agent: &AgentSpec, action: Action, cx: &mut Context<Self>) {
        let cmd = match action {
            Action::Connect => AppModel::connect_command(agent),
            Action::Disconnect => AppModel::disconnect_command(agent),
        };
        let card = self.cards.entry(agent.name.clone()).or_default();
        if card.confirm.as_ref().is_some_and(|c| c.running) {
            return;
        }
        match cmd {
            Some(cmd) => {
                card.confirm = Some(Confirm {
                    action,
                    cmd,
                    running: false,
                });
                card.result = None;
            }
            None => {
                card.result = Some(("No command available for this agent".into(), false));
            }
        }
        cx.notify();
    }

    fn cancel(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(card) = self.cards.get_mut(name)
            && card.confirm.as_ref().is_some_and(|c| !c.running)
        {
            card.confirm = None;
            cx.notify();
        }
    }

    fn run(&mut self, agent: AgentSpec, cx: &mut Context<Self>) {
        let Some(confirm) = self
            .cards
            .get_mut(&agent.name)
            .and_then(|c| c.confirm.as_mut())
        else {
            return;
        };
        if confirm.running {
            return;
        }
        confirm.running = true;
        let job = self
            .model
            .read(cx)
            .run_link_command_async(confirm.cmd.clone());
        let name = agent.name.clone();
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |this, cx| {
                let card = this.cards.entry(name).or_default();
                card.confirm = None;
                card.result = Some(match res {
                    Ok(out) => {
                        let out = out.trim();
                        if out.is_empty() {
                            ("Done".to_string(), true)
                        } else {
                            (format!("Done\n{out}"), true)
                        }
                    }
                    Err(e) => (e, false),
                });
                this.reload(agent, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn set_orchestrator(
        &mut self,
        project: orch_core::model::ProjectId,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let res = self
            .model
            .update(cx, |m, cx| m.set_orchestrator_agent(project, name, cx));
        self.project_error = res.err().map(|e| format!("{e:#}"));
        cx.notify();
    }
}

fn kind_label(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "Claude Code",
        AgentKind::Grok => "grok",
        AgentKind::Agy => "Antigravity",
    }
}

fn section_title(text: String, color: Hsla) -> Div {
    div()
        .px_2()
        .pt_3()
        .pb_1()
        .text_xs()
        .text_color(color)
        .child(text)
}

impl gpui_kit::base::dock::Panel for SettingsPanel {
    fn panel_name(&self) -> &'static str {
        "settings"
    }
}

impl Panel for SettingsPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Settings".into())
    }
}

impl EventEmitter<PanelEvent> for SettingsPanel {}

impl Focusable for SettingsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let tone_color = |t: Tone| match t {
            Tone::Green => theme.green,
            Tone::Yellow => theme.yellow,
            Tone::Red => theme.red,
            Tone::Muted => muted,
        };
        let agents = self.model.read(cx).agents();

        let mut col = div()
            .w_full()
            .max_w(px(720.))
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(section_title("Agents".into(), muted));

        for (ix, agent) in agents.iter().enumerate() {
            let card = self.cards.get(&agent.name);
            let link = card.and_then(|c| c.link.clone());
            let confirm = card.and_then(|c| c.confirm.as_ref());
            let busy = confirm.is_some_and(|c| c.running);
            let mode = match agent.mode {
                AgentMode::Headless => "headless",
                AgentMode::Interactive => "interactive",
            };
            let (status, status_color) = match &link {
                None => ("Checking\u{2026}".to_string(), muted),
                Some(l) => {
                    let (t, tone) = status_text(l);
                    (t, tone_color(tone))
                }
            };

            let mut el = div()
                .flex()
                .flex_col()
                .gap_1()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.sidebar)
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_2()
                        .child(
                            div()
                                .font_weight(gpui_kit::gpui::FontWeight::SEMIBOLD)
                                .child(agent.name.clone()),
                        )
                        .child(div().text_color(muted).child(kind_label(agent.kind)))
                        .child(div().text_color(muted).child(mode)),
                );
            if !agent.description.is_empty() {
                el = el.child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(agent.description.clone()),
                );
            }
            el = el
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .font_family(theme.mono_font_family.clone())
                        .child(agent.command.clone()),
                )
                .child(div().text_sm().text_color(status_color).child(status));

            if let Some((text, ok)) = card.and_then(|c| c.result.clone()) {
                el = el.child(
                    div()
                        .text_sm()
                        .text_color(if ok { muted } else { theme.red })
                        .child(text),
                );
            }

            // Buttons.
            let (can_connect, can_reconnect, can_disconnect) = match &link {
                Some(McpLink::NotConnected) => (true, false, false),
                Some(McpLink::Outdated { .. }) => (false, true, true),
                Some(McpLink::Connected) => (false, false, true),
                _ => (false, false, false),
            };
            if (can_connect || can_reconnect || can_disconnect) && confirm.is_none() {
                let mut row = div().flex().gap_2().pt_1();
                if can_connect || can_reconnect {
                    let a = agent.clone();
                    row = row.child(
                        Button::new(("connect", ix))
                            .small()
                            .label(if can_reconnect {
                                "Reconnect"
                            } else {
                                "Connect"
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.ask(&a, Action::Connect, cx)
                            })),
                    );
                }
                if can_disconnect {
                    let a = agent.clone();
                    row = row.child(
                        Button::new(("disconnect", ix))
                            .small()
                            .label("Disconnect")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.ask(&a, Action::Disconnect, cx)
                            })),
                    );
                }
                el = el.child(row);
            }

            // Confirm box.
            if let Some(c) = confirm {
                let intro = match c.action {
                    Action::Connect => format!(
                        "This adds a \u{201c}halyard\u{201d} MCP server to {}'s own configuration by running:",
                        agent.name
                    ),
                    Action::Disconnect => format!(
                        "This removes the \u{201c}halyard\u{201d} MCP server from {}'s configuration by running:",
                        agent.name
                    ),
                };
                let mut b = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .mt_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(div().text_sm().child(intro))
                    .child(
                        div()
                            .p_2()
                            .rounded_sm()
                            .bg(theme.muted)
                            .text_xs()
                            .font_family(theme.mono_font_family.clone())
                            .child(shell_join(&c.cmd)),
                    );
                if c.action == Action::Connect {
                    b = b.child(div().text_xs().text_color(muted).child(format!(
                        "It stores no secret. Only orchestrators started by Halyard can use it; other {0} sessions, including Halyard's workers, get no tools from it.",
                        agent.name
                    )));
                }
                let run_agent = agent.clone();
                let name = agent.name.clone();
                b = b.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(("run", ix))
                                .small()
                                .primary()
                                .label("Run")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.run(run_agent.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new(("cancel", ix))
                                .small()
                                .ghost()
                                .label("Cancel")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.cancel(&name, cx)
                                })),
                        )
                        .when_running(busy, muted),
                );
                el = el.child(b);
            }
            col = col.child(el);
        }

        // Project section.
        let model = self.model.read(cx);
        let project = model
            .selected_project()
            .and_then(|id| model.project(id).cloned());
        if let Some(p) = project {
            col = col.child(section_title(format!("Orchestrator for {}", p.name), muted));
            let mut row = div().flex().flex_wrap().gap_2();
            for (ix, agent) in agents.iter().enumerate() {
                let name = agent.name.clone();
                let id = p.id;
                let mut b = Button::new(("orch-agent", ix))
                    .small()
                    .label(agent.name.clone())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.set_orchestrator(id, &name, cx)
                    }));
                b = if agent.name == p.orchestrator_agent {
                    b.primary()
                } else {
                    b.ghost()
                };
                row = row.child(b);
            }
            col = col.child(row).child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child("Takes effect the next time you start the orchestrator."),
            );
            let not_ready = self
                .cards
                .get(&p.orchestrator_agent)
                .and_then(|c| c.link.as_ref())
                .is_some_and(|l| !l.is_ready());
            if not_ready {
                col = col.child(div().text_xs().text_color(theme.yellow).child(format!(
                    "{} is not connected yet \u{2014} connect it above first.",
                    p.orchestrator_agent
                )));
            }
            if let Some(e) = &self.project_error {
                col = col.child(div().text_sm().text_color(theme.red).child(e.clone()));
            }
        }

        div()
            .id("settings-panel")
            .size_full()
            .bg(theme.background)
            .overflow_y_scroll()
            .text_sm()
            .text_color(theme.foreground)
            .flex()
            .justify_center()
            .child(col)
    }
}

trait RunningHint {
    fn when_running(self, running: bool, color: Hsla) -> Self;
}

impl RunningHint for Div {
    fn when_running(self, running: bool, color: Hsla) -> Self {
        if running {
            self.child(div().text_color(color).child("Running\u{2026}"))
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_join_quotes_spaces() {
        let cmd = vec![
            "grok".to_string(),
            "mcp".into(),
            "/Applications/My App/halyard".into(),
        ];
        assert_eq!(shell_join(&cmd), "grok mcp '/Applications/My App/halyard'");
        assert_eq!(shell_join(&[]), "");
    }

    #[test]
    fn status_texts() {
        assert_eq!(status_text(&McpLink::Builtin).1, Tone::Green);
        assert_eq!(status_text(&McpLink::Connected).1, Tone::Green);
        assert_eq!(status_text(&McpLink::NotConnected).1, Tone::Muted);
        let (t, tone) = status_text(&McpLink::Outdated {
            command: "/x/halyard".into(),
        });
        assert_eq!(tone, Tone::Yellow);
        assert!(t.contains("/x/halyard"));
        assert_eq!(
            status_text(&McpLink::Unknown("boom".into())),
            ("boom".to_string(), Tone::Red)
        );
    }
}
