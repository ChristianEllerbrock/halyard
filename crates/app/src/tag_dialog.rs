//! "Create tag" in the Graph's right-click menu, "Push tag v1.0 to origin" and "Delete tag v1.0",
//! with their dialogs. What talks to the remote is a job of `fetch.rs`, so the bar above the Graph
//! shows how it went.

use crate::fetch::{Fetcher, Job};
use crate::state::AppModel;
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Focusable as _, ParentElement as _, Styled as _, Window, div,
};
use orch_core::model::ProjectId;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// The commit to tag, and the remote its tags can be pushed to.
#[derive(Clone)]
pub struct Target {
    pub project: ProjectId,
    pub commit: String,
    pub short: String,
    pub remote: Option<String>,
}

/// The menu entries for a commit that has `tags`.
pub fn menu(mut menu: PopupMenu, target: &Target, tags: &[String]) -> PopupMenu {
    let t = target.clone();
    menu = menu.item(
        PopupMenuItem::new("Create tag\u{2026}")
            .icon(IconName::Tag)
            .on_click(move |_, window, cx| ask(t.clone(), window, cx)),
    );
    for tag in tags {
        let Some(remote) = &target.remote else { break };
        let (project, remote, tag) = (target.project, remote.clone(), tag.clone());
        menu = menu.item(
            PopupMenuItem::new(format!("Push tag {tag} to {remote}"))
                .icon(IconName::ArrowUpFromLine)
                .on_click(move |_, _, cx| push(project, remote.clone(), tag.clone(), cx)),
        );
    }
    for tag in tags {
        let (target, tag) = (target.clone(), tag.clone());
        menu = menu.item(
            PopupMenuItem::new(format!("Delete tag {tag}\u{2026}"))
                .icon(IconName::Trash)
                .on_click(move |_, window, cx| ask_delete(target.clone(), tag.clone(), window, cx)),
        );
    }
    menu
}

/// What deleting a tag means, for the dialog; `also` when it goes on the remote, too.
fn consequence(remote: Option<&str>, also: bool) -> String {
    match remote {
        None => "Only the tag goes, with its message if it has one. The commit stays.".into(),
        Some(remote) if also => format!(
            "The tag is deleted here and on {remote}. Others who have fetched it keep their copy. \
             The commit stays."
        ),
        Some(remote) => format!(
            "The tag is deleted only here. If {remote} has it, the next fetch brings it back. \
             The commit stays."
        ),
    }
}

/// "Delete tag v1.0?" It is not deleted on the remote unless that is ticked.
fn ask_delete(target: Target, tag: String, window: &mut Window, cx: &mut App) {
    let also = Rc::new(Cell::new(false));
    let error = Rc::new(RefCell::new(None::<String>));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let remote = target.remote.clone();
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .when_some(remote.clone(), |d, remote| {
                let also = also.clone();
                d.child(
                    Checkbox::new("tag-delete-remote")
                        .checked(also.get())
                        .label(format!("Also delete it on {remote}"))
                        .on_click(move |on, window, _| {
                            also.set(*on);
                            window.refresh();
                        }),
                )
            })
            .child(consequence(remote.as_deref(), also.get()))
            .when_some(error.borrow().clone(), |d, e| {
                d.child(div().text_color(theme.danger).child(e))
            });
        let (project, tag) = (target.project, tag.clone());
        let (also, error) = (also.clone(), error.clone());
        alert
            .title(format!("Delete tag {tag}?"))
            .width(zpx(480.))
            .child(body)
            .show_cancel(true)
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                if let Some(remote) = remote.clone().filter(|_| also.get()) {
                    let tag = tag.clone();
                    Fetcher::global(cx).update(cx, |f, cx| {
                        f.start(project, Job::DeleteTag { remote, tag }, cx)
                    });
                    return true;
                }
                let job = AppModel::global(cx).read(cx);
                let job = job.delete_tag(project, tag.clone());
                close_after(job, project, error.clone(), window, cx);
                false // closed once the tag is gone
            })
    });
}

/// Close the dialog once `job` has deleted something in `project`, or say in it why not.
pub(crate) fn close_after(
    job: impl Future<Output = Result<(), String>> + 'static,
    project: ProjectId,
    error: Rc<RefCell<Option<String>>>,
    window: &mut Window,
    cx: &mut App,
) {
    window
        .spawn(cx, async move |cx| {
            let res = job.await;
            let _ = cx.update(|window, cx| {
                match res {
                    Ok(()) => window.close_dialog(cx),
                    Err(e) => *error.borrow_mut() = Some(e),
                }
                window.refresh();
                AppModel::global(cx).update(cx, |m, cx| m.repo_changed(project, cx));
            });
        })
        .detach();
}

fn push(project: ProjectId, remote: String, tag: String, cx: &mut App) {
    Fetcher::global(cx).update(cx, |f, cx| {
        f.start(project, Job::PushTag { remote, tag }, cx)
    });
}

struct Draft {
    push: bool,
    /// The tag is being created.
    busy: bool,
    /// Cancelled while it was being created.
    closed: bool,
    error: Option<String>,
}

fn ask(target: Target, window: &mut Window, cx: &mut App) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, e.g. v1.0"));
    let message = cx.new(|cx| {
        TextareaState::new(window, cx)
            .placeholder("Message (optional)")
            .rows(5)
    });
    let draft = Rc::new(RefCell::new(Draft {
        push: target.remote.is_some(),
        busy: false,
        closed: false,
        error: None,
    }));
    let focus = name.focus_handle(cx);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let state = draft.borrow();
        let annotated = !message.read(cx).value().trim().is_empty();
        let kind = if annotated {
            "Annotated tag: keeps the message, your name and the date."
        } else {
            "Without a message: a lightweight tag, only a name for the commit."
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .child(Input::new(&name))
            .child(Textarea::new(&message))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(kind),
            )
            .when_some(target.remote.clone(), |d, remote| {
                let draft = draft.clone();
                d.child(
                    Checkbox::new("tag-push")
                        .checked(state.push)
                        .label(format!("Push the tag to {remote}"))
                        .on_click(move |on, window, _| {
                            draft.borrow_mut().push = *on;
                            window.refresh();
                        }),
                )
            })
            .when_some(state.error.clone(), |d, e| {
                d.child(div().text_color(theme.danger).child(e))
            });
        let ok = match (state.busy, state.push) {
            (true, _) => "Creating\u{2026}",
            (_, true) => "Create and push",
            (_, false) => "Create",
        };
        let (cancelled, draft, target) = (draft.clone(), draft.clone(), target.clone());
        let (name, message) = (name.clone(), message.clone());
        alert
            .title(format!("Create a tag at {}", target.short))
            .width(zpx(480.))
            // Escape would throw away what was typed.
            .keyboard(false)
            .child(body)
            .show_cancel(true)
            .ok_text(ok)
            .on_cancel(move |_, _, _| {
                cancelled.borrow_mut().closed = true;
                true
            })
            .on_ok(move |_, window, cx| {
                if !draft.borrow().busy {
                    let name = name.read(cx).value().trim().to_string();
                    let message = message.read(cx).value().to_string();
                    create(target.clone(), name, message, draft.clone(), window, cx);
                }
                false // closed once the tag is there
            })
    });
    window.focus(&focus, cx);
}

fn create(
    target: Target,
    name: String,
    message: String,
    draft: Rc<RefCell<Draft>>,
    window: &mut Window,
    cx: &mut App,
) {
    draft.borrow_mut().busy = true;
    window.refresh();
    let project = target.project;
    let job =
        AppModel::global(cx)
            .read(cx)
            .create_tag(project, name.clone(), target.commit, message);
    window
        .spawn(cx, async move |cx| {
            let res = job.await;
            let _ = cx.update(|window, cx| {
                let (closed, to) = {
                    let mut d = draft.borrow_mut();
                    d.busy = false;
                    let to = target.remote.filter(|_| d.push && !d.closed);
                    d.error = res.as_ref().err().cloned();
                    (d.closed, to)
                };
                window.refresh();
                if res.is_err() {
                    return;
                }
                if !closed {
                    window.close_dialog(cx);
                }
                AppModel::global(cx).update(cx, |m, cx| m.repo_changed(project, cx));
                if let Some(remote) = to {
                    push(project, remote, name, cx);
                }
            });
        })
        .detach();
}
