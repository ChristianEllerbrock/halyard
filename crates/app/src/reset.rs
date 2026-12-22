//! "Reset develop to this commit" in the Graph's right-click menu. A hard reset asks first and
//! says what is lost; the others keep every change.

use crate::state::AppModel;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::gpui::{App, ParentElement as _, Styled as _, Window, div};
use orch_core::model::ProjectId;
use orch_git::ResetMode;
use orch_runtime::ResetLoss;

/// The branch checked out in `project` and the commit it is to be reset to.
#[derive(Clone)]
pub struct Target {
    pub project: ProjectId,
    pub branch: String,
    pub commit: String,
    pub short: String,
}

/// The three ways to reset, for the submenu.
pub fn menu(mut menu: PopupMenu, target: &Target) -> PopupMenu {
    for (label, mode) in [
        ("Soft \u{2013} keep all changes", ResetMode::Soft),
        (
            "Mixed \u{2013} keep working copy but reset index",
            ResetMode::Mixed,
        ),
        ("Hard \u{2013} discard all changes", ResetMode::Hard),
    ] {
        let t = target.clone();
        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
            if mode == ResetMode::Hard {
                ask_hard(t.clone(), window, cx)
            } else {
                reset(t.clone(), mode, cx)
            }
        }));
    }
    menu
}

fn reset(t: Target, mode: ResetMode, cx: &mut App) {
    AppModel::global(cx).update(cx, |m, cx| {
        m.reset_branch(t.project, t.branch, t.commit, mode, cx)
    });
}

/// What a hard reset takes away, one sentence each.
fn explain(branch: &str, loss: &ResetLoss) -> Vec<String> {
    let mut out = Vec::new();
    if loss.commits > 0 {
        out.push(format!(
            "{branch} loses {}. Commits that are on no other branch disappear from the Graph.",
            match loss.commits {
                1 => "1 commit".to_string(),
                n => format!("{n} commits"),
            }
        ));
    }
    if !loss.files.is_empty() {
        out.push(format!(
            "Uncommitted changes in {} are discarded: {}",
            match loss.files.len() {
                1 => "1 file".to_string(),
                n => format!("{n} files"),
            },
            orch_runtime::list_some(&loss.files, 5)
        ));
    }
    out.push(
        match (out.is_empty(), loss.undoable) {
            (true, _) => "Nothing is lost: there are no later commits and no uncommitted changes.",
            (_, true) => {
                "\"Undo reset\" above the Graph brings this back, until the branch moves on or \
                 Halyard quits."
            }
            (_, false) => "This can't be undone: some of the files have merge conflicts.",
        }
        .into(),
    );
    out
}

fn ask_hard(t: Target, window: &mut Window, cx: &mut App) {
    let read = AppModel::global(cx)
        .read(cx)
        .hard_reset_loss(t.project, t.commit.clone());
    window
        .spawn(cx, async move |cx| {
            let lost = match read.await {
                Ok(loss) => explain(&t.branch, &loss),
                Err(e) => vec![format!("Could not check what is lost: {e:#}")],
            };
            let _ = cx.update(|window, cx| {
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let t = t.clone();
                    alert
                        .title(format!("Reset {} to {} (hard)?", t.branch, t.short))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .text_sm()
                                .children(lost.iter().map(|l| div().child(l.clone()))),
                        )
                        .show_cancel(true)
                        .ok_text("Discard and reset")
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            reset(t.clone(), ResetMode::Hard, cx);
                            true
                        })
                });
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_a_hard_reset_takes_away() {
        let mut loss = ResetLoss {
            commits: 0,
            files: vec![],
            undoable: true,
        };
        assert!(explain("main", &loss)[0].starts_with("Nothing is lost"));
        (loss.commits, loss.files) = (2, vec!["a.rs".into()]);
        let l = explain("main", &loss);
        assert!(l[0].starts_with("main loses 2 commits."));
        assert_eq!(l[1], "Uncommitted changes in 1 file are discarded: a.rs");
        assert!(l[2].contains("Undo reset"));
        loss.undoable = false;
        assert!(explain("main", &loss)[2].starts_with("This can't be undone"));
    }
}
