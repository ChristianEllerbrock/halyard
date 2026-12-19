//! Kanban board of the selected project's tasks.
// Not wired into the workspace yet.

use crate::format::fmt_tokens;
use crate::state::{AppModel, CenterView, Lane, ModelEvent, OpenTarget};
use chrono::Utc;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, font, px,
};
use orch_core::model::{AgentEventKind, Task, TaskId, TaskState};
// serde_json is not a direct dependency of this crate; reuse gpui's re-export.
use serde_json::Value as Json;
use std::collections::HashMap;
use std::time::Duration;

const DONE_LIMIT: usize = 10;

pub struct BoardPanel {
    model: Entity<AppModel>,
    activity: HashMap<TaskId, String>,
    focus_handle: FocusHandle,
}

impl BoardPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            if let ModelEvent::Agent(e) = event
                && let Some(line) = activity_line(&e.kind)
            {
                this.activity.insert(e.task_id, line);
            }
            cx.notify();
        })
        .detach();
        // Tick so elapsed times stay current.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            model,
            activity: HashMap::new(),
            focus_handle: cx.focus_handle(),
        }
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect()
    }
}

fn first_string(v: &Json) -> Option<&str> {
    match v {
        Json::String(s) => Some(s),
        Json::Array(a) => a.iter().find_map(first_string),
        Json::Object(o) => o.values().find_map(first_string),
        _ => None,
    }
}

fn activity_line(kind: &AgentEventKind) -> Option<String> {
    match kind {
        AgentEventKind::ToolStart { name, input, .. } => {
            let short = first_string(input)
                .map(|s| truncate(s, 40))
                .unwrap_or_default();
            Some(format!("⚙ {name} {short}").trim_end().to_string())
        }
        AgentEventKind::Text { text, .. } => text
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(|l| truncate(l, 60)),
        AgentEventKind::Result { success, .. } => Some(if *success {
            "✓ finished".into()
        } else {
            "✗ failed".into()
        }),
        AgentEventKind::Error { message } => Some(format!("! {message}")),
        _ => None,
    }
}

fn elapsed(task: &Task) -> String {
    let mins = (Utc::now() - task.created_at).num_minutes().max(0);
    if mins >= 60 {
        format!("{}h {}m", mins / 60, mins % 60)
    } else {
        format!("{mins}m")
    }
}

impl gpui_kit::base::dock::Panel for BoardPanel {
    fn closable(&self, _: &gpui_kit::gpui::App) -> bool {
        false
    }

    fn panel_name(&self) -> &'static str {
        "board"
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(CenterView::Target(OpenTarget::Board), active, cx);
    }
}

impl Panel for BoardPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            self.tab_label(cx).unwrap_or_default(),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for BoardPanel {}

impl Focusable for BoardPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BoardPanel {
    fn card(&self, task: &Task, merge_pending: bool, cx: &mut Context<Self>) -> AnyElement {
        let id = task.id;
        let theme = cx.theme();
        let selected = self.model.read(cx).selected_task() == Some(id);
        let failed = task.state == TaskState::Failed;
        let activity = self
            .activity
            .get(&id)
            .cloned()
            .or_else(|| if failed { task.error.clone() } else { None })
            .unwrap_or_default();
        let border = if merge_pending {
            theme.accent_foreground
        } else if failed {
            theme.danger
        } else {
            theme.border
        };
        let model = self.model.clone();
        let mut card = div()
            .id(SharedString::from(format!("card-{id}")))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(border)
            .when_failed(failed, theme.danger)
            .bg(if selected {
                theme.accent
            } else {
                theme.secondary
            })
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                model.update(cx, |m, cx| m.select_task(Some(id), cx));
            })
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_sm()
                    .line_clamp(2)
                    .text_ellipsis()
                    .child(truncate(&task.title, 80)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .child(
                        div()
                            .px_1()
                            .rounded_sm()
                            .bg(theme.muted)
                            .child(match &task.model {
                                // The model the user (or orchestrator) chose for the task.
                                Some(m) => format!("{} \u{b7} {m}", task.agent),
                                None => task.agent.clone(),
                            }),
                    )
                    .when_some(task.branch.clone(), |el, b| {
                        el.child(
                            div()
                                .font(font(theme.mono_font_family.clone()))
                                .text_color(theme.muted_foreground)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(b),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(activity),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .when_some(task.cost_usd, |el, c| el.child(format!("${c:.2}")))
                    .when(task.cost_usd.is_none() && task.tokens.is_some(), |el| {
                        el.child(fmt_tokens(task.tokens.unwrap_or(0)))
                    })
                    .child(elapsed(task)),
            );
        if merge_pending {
            let (m1, m2) = (self.model.clone(), self.model.clone());
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.accent_foreground)
                            .child("Merge requested"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                Button::new(SharedString::from(format!("approve-{id}")))
                                    .xsmall()
                                    .primary()
                                    .label("Approve")
                                    .on_click(move |_, _, cx| {
                                        m1.update(cx, |m, cx| m.answer_merge(id, true, cx));
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("decline-{id}")))
                                    .xsmall()
                                    .label("Decline")
                                    .on_click(move |_, _, cx| {
                                        m2.update(cx, |m, cx| m.answer_merge(id, false, cx));
                                    }),
                            ),
                    ),
            );
        }
        card.into_any_element()
    }
}

/// Small helper: red-ish left border for failed cards.
trait FailedExt: gpui_kit::gpui::Styled + Sized {
    fn when_failed(mut self, failed: bool, color: gpui_kit::gpui::Hsla) -> Self {
        if failed {
            self.style().border_widths.left = Some(px(3.).into());
            let _ = color;
        }
        self
    }
}
impl<T: gpui_kit::gpui::Styled + Sized> FailedExt for T {}

impl Render for BoardPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let Some(project) = model.selected_project() else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(cx.theme().muted_foreground)
                .child("Add a project to get started")
                .into_any_element();
        };
        let mut tasks: Vec<(Task, bool)> = model
            .tasks_of(project)
            .into_iter()
            .map(|t| (t.clone(), model.merge_pending(t.id)))
            .collect();
        let empty = tasks.is_empty();
        tasks.sort_by_key(|(t, _)| t.created_at);

        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let mut lanes = div()
            .id("board-lanes")
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_x_scroll();
        for lane in Lane::ALL {
            let mut items: Vec<&(Task, bool)> = tasks
                .iter()
                .filter(|(t, mp)| Lane::of(t, *mp) == lane)
                .collect();
            let count = items.len();
            if lane == Lane::Done {
                items.sort_by_key(|(t, _)| std::cmp::Reverse(t.updated_at));
                items.truncate(DONE_LIMIT);
            }
            let cards: Vec<_> = items
                .into_iter()
                .map(|(t, mp)| self.card(t, *mp, cx))
                .collect();
            lanes = lanes.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(150.))
                    .h_full()
                    .border_r_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .child(div().font_weight(FontWeight::BOLD).child(lane.title()))
                            .child(
                                div()
                                    .px_1()
                                    .rounded_sm()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(count.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("lane-{lane:?}")))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .flex_1()
                            .min_h_0()
                            .p_2()
                            .overflow_y_scroll()
                            .children(cards),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(lanes)
            .when(empty, |el| {
                el.child(
                    div()
                        .p_2()
                        .text_sm()
                        .text_color(muted)
                        .child("Start the orchestrator and describe a goal."),
                )
            })
            .into_any_element()
    }
}

impl BoardPanel {
    fn tab_label(&self, _: &App) -> Option<SharedString> {
        Some("Board".into())
    }
}
