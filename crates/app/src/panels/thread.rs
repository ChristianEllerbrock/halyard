//! Thread panel: one task's agent conversation, with a follow-up input.
#![allow(dead_code)] // until the shell opens thread panels

use crate::state::{AppModel, CenterView, ModelEvent};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::dock::Panel;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::text::TextView;
use gpui_kit::gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use orch_core::model::{AgentEvent, AgentEventKind, TaskId, TaskState};

const TOOL_OUTPUT_MAX: usize = 4000;
const SUMMARY_MAX: usize = 80;

enum Item {
    User(String),
    Assistant(String),
    Thinking {
        text: String,
        open: bool,
    },
    Tool {
        id: String,
        name: String,
        summary: String,
        input: String,
        output: Option<String>,
        done: bool,
        is_error: bool,
        open: bool,
    },
    Session(String),
    Result {
        success: bool,
        cost_usd: Option<f64>,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    Error(String),
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max).collect();
        t.push('…');
        t
    }
}

pub struct ThreadPanel {
    task: TaskId,
    items: Vec<Item>,
    seen: std::collections::HashSet<u64>,
    scroll: ScrollHandle,
    input: Entity<InputState>,
    send_error: Option<String>,
    focus_handle: FocusHandle,
}

impl ThreadPanel {
    pub fn task(&self) -> TaskId {
        self.task
    }

    pub fn new(task: TaskId, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        let input = cx.new(|cx| InputState::new(window, cx));
        let mut this = Self {
            task,
            items: Vec::new(),
            seen: Default::default(),
            scroll: ScrollHandle::new(),
            input: input.clone(),
            send_error: None,
            focus_handle: cx.focus_handle(),
        };
        for e in model.read(cx).events(task) {
            this.push_event(e);
        }
        this.scroll.scroll_to_bottom();
        this.sync_enabled(window, cx);

        cx.subscribe_in(
            &model,
            window,
            move |this, _, ev: &ModelEvent, window, cx| {
                match ev {
                    ModelEvent::Agent(e) if e.task_id == this.task => {
                        let at_bottom = this.at_bottom();
                        if this.push_event(e.clone()) && at_bottom {
                            this.scroll.scroll_to_bottom();
                        }
                    }
                    ModelEvent::TaskChanged(t) if *t == this.task => {
                        this.sync_enabled(window, cx);
                    }
                    _ => return,
                }
                cx.notify();
            },
        )
        .detach();

        cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.send(window, cx);
            }
        })
        .detach();
        this
    }

    fn at_bottom(&self) -> bool {
        let max = self.scroll.max_offset();
        let off = self.scroll.offset();
        f32::from(max.y) <= 0. || f32::from(-off.y) >= f32::from(max.y) - 8.
    }

    fn can_send(&self, cx: &App) -> bool {
        AppModel::global(cx)
            .read(cx)
            .task(self.task)
            .is_some_and(|t| t.state == TaskState::Review)
    }

    fn sync_enabled(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let enabled = self.can_send(cx);
        self.input.update(cx, |i, cx| i.set_disabled(!enabled, cx));
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let task = self.task;
        let model = AppModel::global(cx);
        match model.update(cx, |m, _| m.send_message(task, text)) {
            Ok(()) => {
                self.send_error = None;
                self.input.update(cx, |i, cx| i.set_value("", window, cx));
            }
            Err(e) => self.send_error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    /// Fold one event into the item list. Returns false if it was already present.
    fn push_event(&mut self, e: AgentEvent) -> bool {
        if !self.seen.insert(e.seq) {
            return false;
        }
        match e.kind {
            AgentEventKind::SessionStarted { session_id, .. } => {
                self.items
                    .push(Item::Session(session_id.chars().take(8).collect()));
            }
            AgentEventKind::UserMessage { text } => self.items.push(Item::User(text)),
            AgentEventKind::Text { text, delta } => match self.items.last_mut() {
                Some(Item::Assistant(prev)) if delta => prev.push_str(&text),
                _ => self.items.push(Item::Assistant(text)),
            },
            AgentEventKind::Thinking { text, delta } => match self.items.last_mut() {
                Some(Item::Thinking { text: prev, .. }) if delta => prev.push_str(&text),
                _ => self.items.push(Item::Thinking { text, open: false }),
            },
            AgentEventKind::ToolStart { id, name, input } => {
                let summary = input
                    .as_object()
                    .and_then(|o| o.values().find_map(|v| v.as_str()))
                    .or_else(|| input.as_str())
                    .map(|s| truncate(&s.replace('\n', " "), SUMMARY_MAX))
                    .unwrap_or_default();
                self.items.push(Item::Tool {
                    id,
                    name,
                    summary,
                    input: format!("{input:#}"),
                    output: None,
                    done: false,
                    is_error: false,
                    open: false,
                });
            }
            AgentEventKind::ToolEnd {
                id,
                output,
                is_error: err,
                ..
            } => {
                for it in self.items.iter_mut().rev() {
                    if let Item::Tool {
                        id: tid,
                        output: out,
                        done,
                        is_error,
                        ..
                    } = it
                        && *tid == id
                    {
                        *out = output.map(|o| truncate(&o, TOOL_OUTPUT_MAX));
                        *done = true;
                        *is_error = err;
                        break;
                    }
                }
            }
            AgentEventKind::Result {
                success,
                cost_usd,
                input_tokens,
                output_tokens,
                ..
            } => self.items.push(Item::Result {
                success,
                cost_usd,
                input_tokens,
                output_tokens,
            }),
            AgentEventKind::Error { message } => self.items.push(Item::Error(message)),
        }
        true
    }

    fn toggle(&mut self, ix: usize, cx: &mut Context<Self>) {
        match self.items.get_mut(ix) {
            Some(Item::Thinking { open, .. }) | Some(Item::Tool { open, .. }) => *open = !*open,
            _ => return,
        }
        cx.notify();
    }
}

fn state_dot(s: TaskState) -> &'static str {
    match s {
        TaskState::Running => "●",
        TaskState::Review | TaskState::Done => "✓",
        TaskState::Failed => "✗",
        _ => "○",
    }
}

impl gpui_kit::base::dock::Panel for ThreadPanel {
    fn panel_name(&self) -> &'static str {
        "thread"
    }

    fn dump(&self, _: &gpui_kit::gpui::App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::ThreadInfo { task: self.task },
        )
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(CenterView::Thread(self.task), active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(CenterView::Thread(self.task), false, cx);
    }
}

impl Panel for ThreadPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            self.tab_label(cx).unwrap_or_default(),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for ThreadPanel {}

impl Focusable for ThreadPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ThreadPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let model = AppModel::global(cx);
        let task = model.read(cx).task(self.task).cloned();
        let enabled = task.as_ref().is_some_and(|t| t.state == TaskState::Review);
        let red = theme.danger;

        let header = task.as_ref().map(|t| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .font_weight(gpui_kit::gpui::FontWeight::BOLD)
                        .child(format!("{} {}", state_dot(t.state), t.title)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} · {} · {:?}",
                            t.agent,
                            t.branch.clone().unwrap_or_else(|| "no branch".into()),
                            t.state
                        )),
                )
        });

        let mut list = div().flex().flex_col().gap_2().p_3();
        for (ix, item) in self.items.iter().enumerate() {
            let row: AnyElement = match item {
                Item::User(text) => div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .child(
                        div()
                            .max_w(gpui_kit::gpui::relative(0.8))
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .bg(theme.secondary)
                            .text_color(theme.secondary_foreground)
                            .child(text.clone()),
                    )
                    .into_any_element(),
                Item::Assistant(text) => div()
                    .w_full()
                    .child(TextView::markdown(("md", ix), text.clone()))
                    .into_any_element(),
                Item::Thinking { text, open } => div()
                    .id(("think", ix))
                    .cursor_pointer()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)))
                    .child(if *open {
                        "▾ Thinking…"
                    } else {
                        "▸ Thinking…"
                    })
                    .when(*open, |d| d.child(div().pl_4().child(text.clone())))
                    .into_any_element(),
                Item::Tool {
                    name,
                    summary,
                    input,
                    output,
                    done,
                    is_error,
                    open,
                    ..
                } => {
                    let color = if *is_error { red } else { theme.foreground };
                    div()
                        .id(("tool", ix))
                        .cursor_pointer()
                        .text_sm()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(if *is_error { red } else { theme.border })
                        .text_color(color)
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle(ix, cx)))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(format!("⚙ {name}"))
                                .child(
                                    div()
                                        .flex_1()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_color(theme.muted_foreground)
                                        .child(summary.clone()),
                                )
                                .when(!*done, |d| {
                                    d.child(
                                        div().text_color(theme.muted_foreground).child("running…"),
                                    )
                                }),
                        )
                        .when(*open, |d| {
                            d.child(
                                div()
                                    .mt_1()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_xs()
                                    .child(input.clone())
                                    .when_some(output.clone(), |d, o| {
                                        d.child(
                                            div()
                                                .mt_1()
                                                .pt_1()
                                                .border_t_1()
                                                .border_color(theme.border)
                                                .child(o),
                                        )
                                    }),
                            )
                        })
                        .into_any_element()
                }
                Item::Session(id) => div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("session {id}"))
                    .into_any_element(),
                Item::Result {
                    success,
                    cost_usd,
                    input_tokens,
                    output_tokens,
                } => {
                    let mut parts = vec![if *success { "Finished" } else { "Failed" }.to_string()];
                    if let Some(c) = cost_usd {
                        parts.push(format!("${c:.4}"));
                    }
                    if input_tokens.is_some() || output_tokens.is_some() {
                        parts.push(format!(
                            "tokens {} in / {} out",
                            input_tokens.unwrap_or(0),
                            output_tokens.unwrap_or(0)
                        ));
                    }
                    div()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .border_1()
                        .border_color(if *success { theme.border } else { red })
                        .text_color(if *success { theme.foreground } else { red })
                        .bg(theme.muted)
                        .child(parts.join(" · "))
                        .into_any_element()
                }
                Item::Error(msg) => div()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .border_1()
                    .border_color(red)
                    .text_color(red)
                    .child(msg.clone())
                    .into_any_element(),
            };
            list = list.child(row);
        }

        let footer = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(theme.border)
            .when_some(self.send_error.clone(), |d, e| {
                d.child(div().text_sm().text_color(red).child(e))
            })
            .when(!enabled, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Follow-ups are possible once the agent finishes (task in review)."),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.input).disabled(!enabled)),
                    )
                    .child(
                        Button::new("send")
                            .label("Send")
                            .disabled(!enabled)
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .children(header)
            .child(
                div()
                    .id("thread-scroll")
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(list),
            )
            .child(footer)
    }
}

impl ThreadPanel {
    fn tab_label(&self, cx: &App) -> Option<SharedString> {
        let model = AppModel::global(cx);
        let name = match model.read(cx).task(self.task) {
            Some(t) => format!("{} {}", state_dot(t.state), truncate(&t.title, 30)),
            None => "Thread".to_string(),
        };
        Some(name.into())
    }
}
