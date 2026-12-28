//! The dialog to write down, change or delete a note: a bug or task for the orchestrator.

use crate::state::{AppModel, ModelEvent};
use crate::zoom::zpx;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Focusable as _, ParentElement as _, Styled as _, Window, div,
};
use orch_core::model::{Note, NoteKind, ProjectId, TaskId, TaskState};
use std::cell::RefCell;
use std::rc::Rc;

struct Draft {
    kind: NoteKind,
    project: ProjectId,
    /// "Delete" was clicked once.
    deleting: bool,
    error: Option<String>,
}

/// "Add a bug or task" for the project shown, in one of its repositories.
pub fn ask_new(window: &mut Window, cx: &mut App) {
    let Some(project) = AppModel::global(cx).read(cx).selected_project() else {
        return;
    };
    ask(None, project, window, cx)
}

/// Change or delete the note `id`; nothing happens when it already became a task.
pub fn ask_edit(id: TaskId, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let project = model
        .read(cx)
        .task(id)
        .filter(|t| t.state == TaskState::Note)
        .map(|t| t.project_id);
    if let Some(project) = project {
        ask(Some(id), project, window, cx)
    }
}

fn ask(id: Option<TaskId>, project: ProjectId, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx);
    let (old, heading, repos) = {
        let m = model.read(cx);
        let task = id.and_then(|id| m.task(id));
        let heading = match task {
            Some(t) => format!("Note {}", m.task_label(t)),
            None => "Add a bug or task".to_string(),
        };
        // Only a new note can choose: its number is counted in its repository.
        let repos: Vec<(ProjectId, String)> = match (id, m.selected_workspace()) {
            (None, Some(w)) if m.several(w.into()) => m
                .scope_projects(w.into())
                .into_iter()
                .filter_map(|p| Some((p, m.project(p)?.name.clone())))
                .collect(),
            _ => Vec::new(),
        };
        (task.and_then(|t| t.note.clone()), heading, repos)
    };
    let old = old.unwrap_or(Note {
        kind: NoteKind::Bug,
        title: String::new(),
        text: String::new(),
    });
    let title = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Title")
            .default_value(old.title.clone())
    });
    let text = cx.new(|cx| {
        TextareaState::new(window, cx)
            .placeholder("What happens, what should happen, where to look\u{2026}")
            .default_value(old.text.clone())
            .rows(8)
    });
    let draft = Rc::new(RefCell::new(Draft {
        kind: old.kind,
        project,
        deleting: false,
        error: None,
    }));
    let focus = title.focus_handle(cx);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let mut kinds = div().flex().flex_row().gap_2();
        for (key, label, kind) in [
            ("note-bug", "Bug", NoteKind::Bug),
            ("note-task", "Task", NoteKind::Task),
        ] {
            let state = draft.clone();
            kinds = kinds.child(
                Button::new(key)
                    .small()
                    .label(label)
                    .when(draft.borrow().kind == kind, |b| b.primary())
                    .on_click(move |_, window, _| {
                        state.borrow_mut().kind = kind;
                        window.refresh();
                    }),
            );
        }
        let mut repo_row = div().flex().flex_row().flex_wrap().gap_2();
        for (ix, (repo, name)) in repos.iter().enumerate() {
            let (state, repo) = (draft.clone(), *repo);
            repo_row = repo_row.child(
                Button::new(("note-repo", ix))
                    .small()
                    .label(name.clone())
                    .when(draft.borrow().project == repo, |b| b.primary())
                    .on_click(move |_, window, _| {
                        state.borrow_mut().project = repo;
                        window.refresh();
                    }),
            );
        }
        let mut body =
            div()
                .flex()
                .flex_col()
                .gap_3()
                .text_sm()
                .child(div().text_color(theme.muted_foreground).child(
                    "The orchestrator plans it and picks the AI. Nothing starts before that.",
                ))
                .child(kinds)
                .when(!repos.is_empty(), |d| d.child(repo_row))
                .child(Input::new(&title))
                .child(Textarea::new(&text));
        if let Some(id) = id {
            let (m1, state) = (model.clone(), draft.clone());
            let deleting = draft.borrow().deleting;
            body = body.child(
                div().flex().flex_row().gap_2().child(
                    Button::new("note-delete")
                        .small()
                        .when(deleting, |b| b.danger())
                        .label(if deleting {
                            "Really delete it?"
                        } else {
                            "Delete note"
                        })
                        .on_click(move |_, window, cx| {
                            if !state.borrow().deleting {
                                state.borrow_mut().deleting = true;
                                window.refresh();
                                return;
                            }
                            match m1.read(cx).runtime().delete_note(id) {
                                Ok(()) => window.close_dialog(cx),
                                Err(e) => {
                                    state.borrow_mut().error = Some(format!("{e:#}"));
                                    window.refresh();
                                }
                            }
                        }),
                ),
            );
        }
        body = body.when_some(draft.borrow().error.clone(), |d, e| {
            d.child(div().text_color(theme.danger).child(e))
        });
        let (model, draft) = (model.clone(), draft.clone());
        let (title, text) = (title.clone(), text.clone());
        alert
            .title(heading.clone())
            .width(zpx(560.))
            // Escape would throw away what was typed.
            .keyboard(false)
            .child(body)
            .show_cancel(true)
            .ok_text(if id.is_some() {
                "Save"
            } else {
                "Add to Queued"
            })
            .on_ok(move |_, window, cx| {
                let note = Note {
                    kind: draft.borrow().kind,
                    title: title.read(cx).value().to_string(),
                    text: text.read(cx).value().to_string(),
                };
                let rt = model.read(cx).runtime().clone();
                let res = match id {
                    Some(id) => rt.edit_note(id, note),
                    None => rt.add_note(draft.borrow().project, note),
                };
                let done = res.is_ok();
                draft.borrow_mut().error = res.err().map(|e| format!("{e:#}"));
                window.refresh();
                done
            })
    });
    window.focus(&focus, cx);
}

/// Ask the workspace to hand the note to the orchestrator.
pub fn hand_over(id: TaskId, cx: &mut App) {
    AppModel::global(cx).update(cx, |_, cx| cx.emit(ModelEvent::HandOver(id)));
}
