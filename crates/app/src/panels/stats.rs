//! Center tab: one project's token and cost totals, per agent, per model and per task.

use crate::format::fmt_tokens;
use crate::state::{AppModel, CenterView, OpenTarget};
use crate::stats::{self, Row};
use crate::zoom::zpx;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Theme;
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};
use orch_core::model::ProjectId;

/// Width of each number column.
const NUM_W: f32 = 72.;
/// The name column never gets narrower than this; a narrow tab scrolls instead.
const LABEL_MIN_W: f32 = 180.;

pub struct StatsPanel {
    project: ProjectId,
    model: Entity<AppModel>,
    focus_handle: FocusHandle,
}

impl StatsPanel {
    pub fn project(&self) -> ProjectId {
        self.project
    }

    pub fn new(project: ProjectId, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&model, |_, _, cx| cx.notify()).detach();
        Self {
            project,
            model,
            focus_handle: cx.focus_handle(),
        }
    }

    fn view(&self) -> CenterView {
        CenterView::Target(OpenTarget::Stats {
            project: self.project,
        })
    }
}

impl gpui_kit::base::dock::Panel for StatsPanel {
    fn panel_name(&self) -> &'static str {
        "stats"
    }

    fn dump(&self, _: &App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::ProjectInfo {
                project: self.project,
            },
        )
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(self.view(), active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(self.view(), false, cx);
    }
}

impl Panel for StatsPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            SharedString::from(self.model.read(cx).repo_tab(self.project, "Stats")),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for StatsPanel {}

impl Focusable for StatsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn heading(theme: &Theme, text: &'static str) -> impl IntoElement {
    div()
        .pt_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text)
}

fn tile(theme: &Theme, label: &'static str, value: String) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w(zpx(110.))
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(value),
        )
}

fn num(theme: &Theme, text: String, muted: bool) -> impl IntoElement {
    div()
        .w(zpx(NUM_W))
        .flex_none()
        .flex()
        .justify_end()
        .text_color(if muted {
            theme.muted_foreground
        } else {
            theme.foreground
        })
        .child(text)
}

/// A table row: a label, then right-aligned numbers.
fn table_row(
    theme: &Theme,
    label: AnyElement,
    cells: Vec<(String, bool)>,
    header: bool,
) -> impl IntoElement {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .text_sm()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .min_w(zpx(LABEL_MIN_W))
                .overflow_hidden()
                .child(label),
        );
    if header {
        row = row.text_xs();
    }
    for (text, muted) in cells {
        row = row.child(num(theme, text, muted || header));
    }
    row
}

fn group_table(theme: &Theme, first: &'static str, rows: &[Row]) -> impl IntoElement {
    let header = table_row(
        theme,
        div()
            .text_color(theme.muted_foreground)
            .truncate()
            .child(first)
            .into_any_element(),
        ["Tasks", "Finished", "Failed", "Tokens", "Cost"]
            .iter()
            .map(|s| (s.to_string(), true))
            .collect(),
        true,
    );
    let mut table = div().flex().flex_col().child(header);
    for r in rows {
        table = table.child(table_row(
            theme,
            div()
                .text_color(theme.foreground)
                .truncate()
                .child(r.label.clone())
                .into_any_element(),
            vec![
                (r.tasks.to_string(), false),
                (r.finished.to_string(), false),
                (r.failed.to_string(), r.failed == 0),
                (fmt_tokens(r.tokens), r.tokens == 0),
                (stats::cost_text(r), r.priced == 0),
            ],
            false,
        ));
    }
    table
}

impl Render for StatsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = div()
            .id("stats")
            .size_full()
            .bg(theme.background)
            .overflow_scroll()
            .track_focus(&self.focus_handle);
        let m = self.model.read(cx);
        let Some(p) = m.project(self.project) else {
            return root.child(
                div()
                    .p_6()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("This project was removed."),
            );
        };
        let name = p.name.clone();
        let s = stats::compute(m.tasks_of(self.project), |t| m.task_model(t));

        let mut body = div()
            .max_w(zpx(820.))
            .min_w(zpx(LABEL_MIN_W + 5. * NUM_W + 120.))
            .p_6()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Stats"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(name),
                    ),
            );

        if s.total.tasks == 0 {
            return root.child(body.child(
                div().text_sm().text_color(theme.muted_foreground).child(
                    "No tasks yet. Totals show up here once the orchestrator creates tasks.",
                ),
            ));
        }

        body = body
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_3()
                    .child(tile(&theme, "Tasks", s.total.tasks.to_string()))
                    .child(tile(&theme, "Finished", s.total.finished.to_string()))
                    .child(tile(&theme, "Failed", s.total.failed.to_string()))
                    .child(tile(&theme, "Tokens", fmt_tokens(s.total.tokens)))
                    .child(tile(&theme, "Cost", stats::cost_text(&s.total))),
            )
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                "Totals of the worker tasks, not the orchestrator. Cost appears only for \
                 tasks whose CLI reports it (Claude Code does; grok and agy report tokens only, \
                 Copilot only the tokens it writes). \
                 Finished means in review or done.",
            ))
            .child(heading(&theme, "BY AGENT"))
            .child(group_table(&theme, "Agent", &s.by_agent))
            .child(heading(&theme, "BY MODEL"))
            .child(group_table(&theme, "Agent \u{b7} model", &s.by_model));

        if !s.top.is_empty() {
            let mut list = div().flex().flex_col().child(table_row(
                &theme,
                div()
                    .text_color(theme.muted_foreground)
                    .child("Task")
                    .into_any_element(),
                vec![
                    ("Agent".into(), true),
                    ("Tokens".into(), true),
                    ("Cost".into(), true),
                ],
                true,
            ));
            for (i, t) in s.top.iter().enumerate() {
                let id = t.id;
                let model = self.model.clone();
                list = list.child(
                    div()
                        .id(("top-task", i))
                        .cursor_pointer()
                        .hover(|d| d.bg(theme.list_hover))
                        .on_click(move |_, _, cx| {
                            model.update(cx, |m, cx| m.select_task(Some(id), cx));
                        })
                        .child(table_row(
                            &theme,
                            div()
                                .text_color(theme.foreground)
                                .truncate()
                                .child(t.title.clone())
                                .into_any_element(),
                            vec![
                                (t.agent.clone(), true),
                                (fmt_tokens(t.tokens), t.tokens == 0),
                                (
                                    t.cost
                                        .map(|c| format!("${c:.2}"))
                                        .unwrap_or_else(|| "\u{2014}".into()),
                                    t.cost.is_none(),
                                ),
                            ],
                            false,
                        )),
                );
            }
            body = body.child(heading(&theme, "MOST TOKENS")).child(list);
        }

        root.child(body)
    }
}
