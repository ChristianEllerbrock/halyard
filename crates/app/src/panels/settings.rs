//! The AIs page of the settings dialog: configured agents (can they be the
//! orchestrator? connect/disconnect them).
//! The orchestrator agent is chosen on the toolbar's Start orchestrator button.

use crate::panels::settings_ui as ui;
use crate::state::{AppModel, ModelEvent};
use crate::zoom::zpx;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::Theme;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, ClickEvent, Context, Div, Entity, FocusHandle, Focusable, FontWeight, IntoElement,
    ParentElement as _, Render, SharedString, Styled as _, Window, div,
};
use orch_agents::mcp_link::McpLink;
use orch_agents::models::Models;
use orch_core::model::{AgentKind, AgentMode, AgentSpec, Difficulty};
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
    /// The models the CLI accepts; None while loading.
    models: Option<Result<Models, String>>,
    /// Why the default model could not be saved.
    model_error: Option<String>,
}

pub struct SettingsPanel {
    model: Entity<AppModel>,
    cards: HashMap<String, Card>,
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
            focus_handle: cx.focus_handle(),
        };
        for agent in this.model.read(cx).agents() {
            this.load_models(agent.name.clone(), cx);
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

    /// Read in the background which models an AI accepts, for its default-model menu.
    fn load_models(&mut self, name: String, cx: &mut Context<Self>) {
        let job = self.model.read(cx).models_async(name.clone());
        cx.spawn(async move |this, cx| {
            let models = job.await;
            let _ = this.update(cx, |this, cx| {
                this.cards.entry(name).or_default().models = Some(models);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_model(
        &mut self,
        agent: &str,
        slot: Option<Difficulty>,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let res = self.model.update(cx, |m, _| match slot {
            None => m.set_default_model(agent, model.as_deref()),
            Some(d) => m.set_difficulty_model(agent, d, model.as_deref()),
        });
        self.cards.entry(agent.to_string()).or_default().model_error =
            res.err().map(|e| e.to_string());
        cx.notify();
    }

    /// The rows of the AI's model menus: its default model, and the models for tasks by
    /// difficulty.
    fn model_rows(&self, agent: &AgentSpec, theme: &Theme, cx: &mut Context<Self>) -> Vec<Div> {
        let mut rows: Vec<Div> = [
            None,
            Some(Difficulty::Hard),
            Some(Difficulty::Medium),
            Some(Difficulty::Easy),
        ]
        .into_iter()
        .map(|slot| self.model_row(agent, slot, theme, cx))
        .collect();
        if let Some(e) = self
            .cards
            .get(&agent.name)
            .and_then(|c| c.model_error.clone())
        {
            rows.push(ui::block().child(ui::error(e, theme)));
        }
        rows
    }

    /// One model setting (`slot`: the default model, or the one for tasks of a difficulty) with
    /// a menu of the models the CLI lists.
    fn model_row(
        &self,
        agent: &AgentSpec,
        slot: Option<Difficulty>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = theme.muted_foreground;
        let card = self.cards.get(&agent.name);
        let m = self.model.read(cx);
        let (current, title, unset, tip) = match slot {
            None => (
                m.default_model(&agent.name),
                "Default model",
                "CLI default",
                "The model this AI runs on when nothing else picks one",
            ),
            Some(Difficulty::Hard) => (
                m.difficulty_model(&agent.name, Difficulty::Hard),
                "Hard tasks",
                "Default model",
                "For tasks the orchestrator marks hard: open design questions, bugs of unknown \
                 cause, architecture",
            ),
            Some(Difficulty::Medium) => (
                m.difficulty_model(&agent.name, Difficulty::Medium),
                "Medium tasks",
                "Default model",
                "For tasks the orchestrator marks medium, the normal case: clear features and \
                 fixes",
            ),
            Some(Difficulty::Easy) => (
                m.difficulty_model(&agent.name, Difficulty::Easy),
                "Easy tasks",
                "Default model",
                "For tasks the orchestrator marks easy: mechanical, small, well specified",
            ),
        };
        let label = match &current {
            Some(name) => m.model_label(&agent.name, name),
            None => unset.into(),
        };
        let mut note = None;
        let control = match card.and_then(|c| c.models.as_ref()) {
            None => div()
                .text_color(muted)
                .child(format!("{label} \u{b7} loading models\u{2026}"))
                .into_any_element(),
            Some(Err(e)) => div()
                .text_color(theme.red)
                .child(format!("Cannot read the models: {e}"))
                .into_any_element(),
            Some(Ok(models)) => {
                let names: Vec<(String, String)> = models
                    .names
                    .iter()
                    .map(|n| (n.clone(), models.label(n)))
                    .collect();
                let this = cx.entity().downgrade();
                let name = agent.name.clone();
                if slot.is_none() {
                    note = models
                        .unknown
                        .as_ref()
                        .map(|why| format!("(model list unavailable: {why})"));
                }
                Button::new(model_menu_id(&agent.name, slot))
                    .small()
                    .outline()
                    .label(label)
                    .dropdown_caret(true)
                    .tooltip(tip)
                    .dropdown_menu(move |mut menu, _, _| {
                        let named = names.iter().cloned();
                        let options = std::iter::once((None, unset.to_string()))
                            .chain(named.map(|(name, text)| (Some(name), text)));
                        for (option, text) in options {
                            let (this, name) = (this.clone(), name.clone());
                            menu = menu.item(
                                PopupMenuItem::new(text)
                                    .checked(option == current)
                                    .on_click(move |_, _, cx| {
                                        let option = option.clone();
                                        let _ = this.update(cx, |this, cx| {
                                            this.set_model(&name, slot, option, cx)
                                        });
                                    }),
                            );
                        }
                        menu
                    })
                    .into_any_element()
            }
        };
        let mut text = ui::label(title, None, theme);
        if let Some(note) = note {
            text = text.child(ui::explanation(note, theme));
        }
        ui::row(text, control).py(zpx(8.))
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
}

/// The element id of one AI's model menu. Agent names are unique (agents.toml is refused
/// otherwise), and the slot comes first, so no name can make two ids the same.
fn model_menu_id(agent: &str, slot: Option<Difficulty>) -> SharedString {
    SharedString::from(format!("model:{slot:?}:{agent}"))
}

fn kind_label(kind: AgentKind) -> &'static str {
    match kind {
        AgentKind::Claude => "Claude Code",
        AgentKind::Grok => "grok",
        AgentKind::Agy => "Antigravity",
        AgentKind::Copilot => "GitHub Copilot",
    }
}

/// What the AI is, in one line: its description, with the kind before it unless the
/// description names that already.
fn subtitle(kind: AgentKind, description: &str) -> String {
    let kind = kind_label(kind);
    if description.is_empty() {
        kind.into()
    } else if description.to_lowercase().contains(&kind.to_lowercase()) {
        description.into()
    } else {
        format!("{kind} \u{b7} {description}")
    }
}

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

        let mut col = ui::column().child(ui::title("AIs", None, &theme));

        for (ix, agent) in agents.iter().enumerate() {
            let card = self.cards.get(&agent.name);
            let link = card.and_then(|c| c.link.clone());
            let confirm = card.and_then(|c| c.confirm.as_ref());
            let busy = confirm.is_some_and(|c| c.running);
            let mode = match agent.mode {
                AgentMode::Headless => "headless",
                AgentMode::Interactive => "interactive",
                AgentMode::Acp => "ACP",
            };
            let (status, status_color) = match &link {
                None => ("Checking\u{2026}".to_string(), muted),
                Some(l) => {
                    let (t, tone) = status_text(l);
                    (t, tone_color(tone))
                }
            };

            // A status too long to stand beside the name wraps to a line of its own.
            let header = ui::block()
                .flex_row()
                .flex_wrap()
                .items_start()
                .justify_between()
                .gap_x(zpx(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(zpx(2.))
                        .flex_1()
                        .min_w(zpx(240.))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(agent.name.clone()),
                        )
                        .child(
                            div()
                                .text_color(muted)
                                .child(subtitle(agent.kind, &agent.description)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .font_family(theme.mono_font_family.clone())
                                .child(format!("{} \u{b7} {mode}", agent.command)),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        .text_xs()
                        .text_color(status_color)
                        .child(status),
                );
            let mut rows = vec![header];
            rows.extend(self.model_rows(agent, &theme, cx));

            // The outcome of the last command, the buttons and the confirm box.
            let mut actions = Vec::new();
            if let Some((text, ok)) = card.and_then(|c| c.result.clone()) {
                actions.push(
                    div()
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
                let mut row = div().flex().gap_2();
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
                actions.push(row);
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
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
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
                        .when(busy, |d| {
                            d.child(div().text_color(muted).child("Running\u{2026}"))
                        }),
                );
                actions.push(b);
            }
            if !actions.is_empty() {
                rows.push(ui::block().children(actions));
            }
            col = col.child(ui::card(rows, &theme));
        }

        ui::page("settings-panel")
            .text_color(theme.foreground)
            .child(col)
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
    fn subtitles_name_the_kind_once() {
        assert_eq!(
            subtitle(AgentKind::Claude, "Claude Code (Anthropic)"),
            "Claude Code (Anthropic)"
        );
        assert_eq!(subtitle(AgentKind::Grok, "Grok Build"), "Grok Build");
        assert_eq!(
            subtitle(AgentKind::Agy, "Google"),
            "Antigravity \u{b7} Google"
        );
        assert_eq!(subtitle(AgentKind::Copilot, ""), "GitHub Copilot");
    }

    #[test]
    fn model_menu_ids_are_distinct() {
        let agents = ["claude", "grok", "agy", "claude:None", "None:claude"];
        let slots = [
            None,
            Some(Difficulty::Hard),
            Some(Difficulty::Medium),
            Some(Difficulty::Easy),
        ];
        let ids: std::collections::HashSet<SharedString> = agents
            .iter()
            .flat_map(|a| slots.iter().map(|s| model_menu_id(a, *s)))
            .collect();
        assert_eq!(ids.len(), agents.len() * slots.len());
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
