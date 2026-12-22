//! "Delete branch old" in the Graph's right-click menu, with its dialog. What talks to the remote
//! is a job of `fetch.rs`, so the bar above the Graph shows how it went.

use crate::fetch::{Fetcher, Job};
use crate::state::AppModel;
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{App, ParentElement as _, Styled as _, Window, div};
use orch_core::model::ProjectId;
use orch_git::BranchLoss;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// A branch that can be deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Without the remote's name.
    pub name: String,
    pub local: bool,
    /// A remote that has it, as of the last fetch.
    pub remote: Option<String>,
}

impl Target {
    /// As its label in the Graph: `old`, or `origin/old` if it is only there.
    fn label(&self) -> String {
        match &self.remote {
            Some(remote) if !self.local => format!("{remote}/{}", self.name),
            _ => self.name.clone(),
        }
    }
}

pub fn menu(mut menu: PopupMenu, project: ProjectId, targets: &[Target]) -> PopupMenu {
    for t in targets {
        let t = t.clone();
        menu = menu.item(
            PopupMenuItem::new(format!("Delete branch {}\u{2026}", t.label()))
                .icon(IconName::Trash)
                .on_click(move |_, window, cx| ask(project, t.clone(), window, cx)),
        );
    }
    menu
}

/// What happens to the branch; `also` when it goes on the remote, too.
fn consequence(t: &Target, also: bool) -> String {
    match &t.remote {
        None => "The branch is deleted. No remote has it.".into(),
        Some(remote) if !t.local => {
            format!("The branch is deleted on {remote}, for everyone who uses it.")
        }
        Some(remote) if also => {
            format!("The branch is deleted here and on {remote}, for everyone who uses it.")
        }
        Some(remote) => format!(
            "The branch is deleted only here. {remote}/{} stays.",
            t.name
        ),
    }
}

/// What happens to its commits.
fn commits(lost: usize) -> String {
    match lost {
        0 => "No commits are lost: other branches or tags have them all.".into(),
        1 => "1 commit is on no other branch or tag and will be lost.".into(),
        n => format!("{n} commits are on no other branch or tag and will be lost."),
    }
}

fn tasks(name: &str, tasks: usize) -> Option<String> {
    let (what, them) = match tasks {
        0 => return None,
        1 => ("1 open task".to_string(), "it"),
        n => (format!("{n} open tasks"), "them"),
    };
    Some(format!(
        "{what} started from {name}. Without the branch there is nothing to merge {them} into."
    ))
}

/// "Delete branch old?" It is not deleted on the remote unless that is ticked.
fn ask(project: ProjectId, t: Target, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx).read(cx);
    let local = t.local.then(|| t.name.clone());
    let remote = t.remote.as_ref().map(|r| format!("{r}/{}", t.name));
    let loss = model.branch_loss(project, local, remote);
    let open = if t.local {
        model.tasks_under_way_from(project, &t.name)
    } else {
        0
    };
    window
        .spawn(cx, async move |cx| {
            let loss = loss.await.map_err(|e| format!("{e:#}"));
            let _ = cx.update(|window, cx| dialog(project, t, loss, open, window, cx));
        })
        .detach();
}

fn dialog(
    project: ProjectId,
    t: Target,
    loss: Result<BranchLoss, String>,
    open: usize,
    window: &mut Window,
    cx: &mut App,
) {
    let also = Rc::new(Cell::new(false));
    let error = Rc::new(RefCell::new(None::<String>));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let theme = cx.theme().clone();
        let there = also.get() || !t.local;
        let (lost, warn) = match &loss {
            Ok(l) => {
                let n = if there { l.both } else { l.here };
                (commits(n), n > 0)
            }
            Err(e) => (
                format!("Could not check whether commits will be lost: {e}"),
                true,
            ),
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_3()
            .text_sm()
            .when_some(t.remote.clone().filter(|_| t.local), |d, remote| {
                let also = also.clone();
                d.child(
                    Checkbox::new("branch-delete-remote")
                        .checked(also.get())
                        .label(format!("Also delete it on {remote}"))
                        .on_click(move |on, window, _| {
                            also.set(*on);
                            window.refresh();
                        }),
                )
            })
            .child(consequence(&t, also.get()))
            .child(div().when(warn, |d| d.text_color(theme.yellow)).child(lost))
            .children(tasks(&t.name, open).map(|l| div().text_color(theme.yellow).child(l)))
            .when_some(error.borrow().clone(), |d, e| {
                d.child(div().text_color(theme.danger).child(e))
            });
        let (t, error) = (t.clone(), error.clone());
        alert
            .title(format!("Delete branch {}?", t.label()))
            .width(zpx(480.))
            .child(body)
            .show_cancel(true)
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                if let Some(remote) = t.remote.clone().filter(|_| there) {
                    let job = Job::DeleteBranch {
                        remote,
                        branch: t.name.clone(),
                        local: t.local,
                    };
                    Fetcher::global(cx).update(cx, |f, cx| f.start(project, job, cx));
                    return true;
                }
                let model = AppModel::global(cx).read(cx);
                let job = model.delete_branch(project, t.name.clone());
                crate::tag_dialog::close_after(job, project, error.clone(), window, cx);
                false // closed once the branch is gone
            })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_goes() {
        let mut t = Target {
            name: "old".into(),
            local: true,
            remote: Some("origin".into()),
        };
        assert_eq!(t.label(), "old");
        assert!(consequence(&t, false).ends_with("origin/old stays."));
        assert!(consequence(&t, true).contains("here and on origin"));
        t.local = false;
        assert_eq!(t.label(), "origin/old");
        assert!(consequence(&t, false).contains("deleted on origin"));
        assert!(commits(0).starts_with("No commits"));
        assert!(commits(2).starts_with("2 commits are"));
        assert_eq!(tasks("old", 0), None);
        assert!(tasks("old", 1).unwrap().ends_with("merge it into."));
    }
}
