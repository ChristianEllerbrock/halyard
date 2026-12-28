//! "Explain" on a commit in the Graph: a dialog with an explanation by the AI chosen as
//! orchestrator. It is a run of its own (`Runtime::explain_commit`); closing the dialog stops it.

use crate::file_links::Places;
use crate::panels::linked;
use crate::state::AppModel;
use crate::zoom::zpx;
use gpui_kit::component::button::Button;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, ClipboardItem, Context, FontWeight, Global, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Task, Window, div,
};
use orch_core::model::ProjectId;
use std::collections::HashMap;

/// Explanations of this run of Halyard, with who wrote them: a commit does not change,
/// and asking again costs again.
#[derive(Default)]
struct Known(HashMap<(ProjectId, String), (Author, SharedString)>);
impl Global for Known {}

/// The AI and its model, as far as that is known.
#[derive(Clone)]
struct Author {
    agent: String,
    model: Option<String>,
}

enum State {
    /// With the answer so far.
    Running(SharedString),
    Done(Author, SharedString),
    Failed(String),
}

struct ExplainView {
    project: ProjectId,
    commit: String,
    short: String,
    subject: String,
    agent: String,
    state: State,
    /// Dropping it stops the AI.
    _run: Option<Task<()>>,
}

/// Explain a commit in a dialog.
pub fn open(
    project: ProjectId,
    (commit, short, subject): (String, String, String),
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|cx| {
        let mut view = ExplainView {
            project,
            commit,
            short,
            subject,
            agent: String::new(),
            state: State::Running("".into()),
            _run: None,
        };
        let known = cx
            .default_global::<Known>()
            .0
            .get(&(project, view.commit.clone()))
            .cloned();
        match known {
            Some((author, text)) => view.state = State::Done(author, text),
            None => view.start(cx),
        }
        view
    });
    window.open_dialog(cx, move |dialog, window, _| {
        let height = zpx(560.).min(window.viewport_size().height * 0.85);
        dialog
            .width(zpx(720.))
            .centered()
            .p_0()
            .on_ok(|_, _, _| false)
            .child(div().h(height).child(view.clone()))
    });
}

impl ExplainView {
    fn start(&mut self, cx: &mut Context<Self>) {
        self.state = State::Running("".into());
        let run = AppModel::global(cx)
            .read(cx)
            .explain_commit(self.project, self.commit.clone());
        let (agent, mut live, answer) = match run {
            Ok(run) => run,
            Err(e) => {
                self.state = State::Failed(format!("{e:#}"));
                cx.notify();
                return;
            }
        };
        self.agent = agent;
        self._run = Some(cx.spawn(async move |this, cx| {
            // Ends when the run does.
            while let Some(text) = live.recv().await {
                let shown = this.update(cx, |this, cx| {
                    this.state = State::Running(text.into());
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
            let answer = answer.await;
            let _ = this.update(cx, |this, cx| {
                this.state = match answer {
                    Ok(answer) => {
                        let text = SharedString::from(answer.text);
                        let author = Author {
                            agent: this.agent.clone(),
                            model: answer.model,
                        };
                        cx.default_global::<Known>().0.insert(
                            (this.project, this.commit.clone()),
                            (author.clone(), text.clone()),
                        );
                        State::Done(author, text)
                    }
                    Err(e) => State::Failed(format!("{e:#}")),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for ExplainView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let (text, running, error) = match &self.state {
            State::Running(text) => (text.clone(), true, None),
            State::Done(_, text) => (text.clone(), false, None),
            State::Failed(e) => ("".into(), false, Some(e.clone())),
        };
        let done = matches!(self.state, State::Done(..));
        let places = AppModel::global(cx)
            .read(cx)
            .project_root(self.project)
            .map(|root| Places::of_project(self.project, root))
            .unwrap_or_default();
        let status = match &self.state {
            State::Running(_) => format!("{} is looking at the commit\u{2026}", self.agent),
            State::Done(by, _) => match &by.model {
                Some(model) => {
                    let model = AppModel::global(cx).read(cx).model_label(&by.agent, model);
                    format!("Explained by {} \u{b7} {model}", by.agent)
                }
                None => format!("Explained by {} \u{b7} its default model", by.agent),
            },
            State::Failed(_) => "No explanation".to_string(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .text_color(theme.foreground)
            .child(
                // The dialog's close button is on the right of this row.
                div()
                    .flex_none()
                    .h(zpx(40.))
                    .pl_4()
                    .pr(zpx(44.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex_none()
                            .font_family(theme.mono_font_family.clone())
                            .text_xs()
                            .text_color(muted)
                            .child(self.short.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.subject.clone()),
                    ),
            )
            .child(
                div()
                    .id("explanation")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p_4()
                    .when(!text.is_empty(), |d| {
                        d.child(linked::markdown("explanation-text", text.clone(), &places))
                    })
                    .children(error.map(|e| div().text_color(theme.danger).child(e))),
            )
            .child(
                div()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .when(running, |d| d.child(Spinner::new().small()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(status),
                    )
                    .when(done, |d| {
                        d.child(
                            Button::new("copy-explanation")
                                .small()
                                .label("Copy")
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        text.to_string(),
                                    ))
                                }),
                        )
                    })
                    .when(!running, |d| {
                        d.child(
                            Button::new("explain-again")
                                .small()
                                .label(if done { "Explain again" } else { "Try again" })
                                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                        )
                    }),
            )
    }
}
