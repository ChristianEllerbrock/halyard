//! Left dock panel: projects with their tasks underneath.

use crate::state::{AppModel, ModelEvent};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use orch_core::model::{ProjectId, TaskId, TaskState};

const MAX_TASKS: usize = 30;
const MAX_TITLE: usize = 40;

#[allow(dead_code)]
pub struct ProjectsPanel {
    model: Entity<AppModel>,
    error: Option<String>,
    focus_handle: FocusHandle,
}

impl ProjectsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |_, _, ev: &ModelEvent, cx| {
            if !matches!(ev, ModelEvent::Agent(_)) {
                cx.notify();
            }
        })
        .detach();
        Self {
            model,
            error: None,
            focus_handle: cx.focus_handle(),
        }
    }

    fn pick_folder(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add project".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let res = this
                    .model
                    .update(cx, |m, cx| m.add_project(&path, cx).map(|_| ()));
                this.error = res.err().map(|e| format!("{e:#}"));
                cx.notify();
            });
        })
        .detach();
    }
}

fn state_color(state: TaskState, cx: &App) -> Hsla {
    let t = cx.theme();
    match state {
        TaskState::Running => t.blue,
        TaskState::Review => t.green,
        TaskState::Failed => t.red,
        TaskState::Backlog => t.muted_foreground.opacity(0.7),
        TaskState::Done | TaskState::Cancelled => t.muted_foreground.opacity(0.35),
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max).collect();
        out.push('…');
        out
    }
}

impl gpui_kit::base::dock::Panel for ProjectsPanel {
    fn closable(&self, _: &gpui_kit::gpui::App) -> bool {
        false
    }

    fn panel_name(&self) -> &'static str {
        "projects"
    }
}

impl Panel for ProjectsPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Projects".into())
    }
}

impl EventEmitter<PanelEvent> for ProjectsPanel {}

impl Focusable for ProjectsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ProjectsPanel {
    fn render_body(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let model = self.model.clone();
        let m = model.read(cx);
        let selected_project = m.selected_project();
        let selected_task = m.selected_task();

        struct TaskRow {
            id: TaskId,
            state: TaskState,
            agent: String,
            title: String,
        }
        struct ProjectRow {
            id: ProjectId,
            name: String,
            tasks: Vec<TaskRow>,
        }
        let rows: Vec<ProjectRow> = m
            .projects()
            .iter()
            .map(|p| {
                let mut tasks = m.tasks_of(p.id);
                tasks.reverse();
                ProjectRow {
                    id: p.id,
                    name: p.name.clone(),
                    tasks: tasks
                        .into_iter()
                        .take(MAX_TASKS)
                        .map(|t| TaskRow {
                            id: t.id,
                            state: t.state,
                            agent: t.agent.clone(),
                            title: truncate_chars(&t.title, MAX_TITLE),
                        })
                        .collect(),
                }
            })
            .collect();

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pl_3()
            .pr_1()
            .py_1()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("PROJECTS"),
            )
            .child(
                Button::new("add-project")
                    .ghost()
                    .compact()
                    .label("+")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.pick_folder(cx))),
            );

        let mut list = div()
            .id("projects-list")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll();

        if rows.is_empty() {
            list = list.child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child("No projects yet"),
                    )
                    .child(
                        Button::new("add-project-empty")
                            .label("Add project…")
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.pick_folder(cx)),
                            ),
                    ),
            );
        }

        for row in rows {
            let pid = row.id;
            let is_sel = selected_project == Some(pid) && selected_task.is_none();
            list = list.child(
                div()
                    .id(SharedString::from(format!("project-{pid}")))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_1()
                    .cursor_pointer()
                    .when(is_sel, |d| d.bg(theme.list_active))
                    .hover(|d| d.bg(theme.list_active.opacity(0.5)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.model.update(cx, |m, cx| m.select_project(pid, cx));
                    }))
                    .child(div().text_color(theme.muted_foreground).child("▸"))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .font_weight(gpui_kit::gpui::FontWeight::MEDIUM)
                            .child(row.name),
                    ),
            );
            for t in row.tasks {
                let tid = t.id;
                let sel = selected_task == Some(tid);
                list = list.child(
                    div()
                        .id(SharedString::from(format!("task-{tid}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .pl_6()
                        .pr_3()
                        .py_0p5()
                        .cursor_pointer()
                        .when(sel, |d| d.bg(theme.list_active))
                        .hover(|d| d.bg(theme.list_active.opacity(0.5)))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.model.update(cx, |m, cx| m.select_task(Some(tid), cx));
                        }))
                        .child(
                            div()
                                .flex_none()
                                .size(px(8.))
                                .rounded_full()
                                .bg(state_color(t.state, cx)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(t.agent),
                        )
                        .child(div().flex_1().truncate().text_sm().child(t.title)),
                );
            }
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .when_some(self.error.clone(), |d, e| {
                d.child(div().px_3().pb_1().text_xs().text_color(theme.red).child(e))
            })
            .child(list)
    }
}

impl Render for ProjectsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Side docks sit on the lighter panel surface, as in Zed.
        let body = self.render_body(cx);
        div().size_full().bg(cx.theme().sidebar).child(body)
    }
}
