//! "Rebase develop onto this commit" in the Graph's right-click menu. Runs at once, unless it
//! replaces commits that others may build on: then it asks first.

use crate::reset::Target;
use crate::state::AppModel;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::gpui::{App, ParentElement as _, Styled as _, Window, div};
use orch_git::Rewrite;
use std::rc::Rc;

/// What to know before the rebase, one sentence each; empty if there is nothing to ask.
/// `tasks` are those under way that started from the branch.
pub fn concerns(branch: &str, rewrite: Rewrite, tasks: usize) -> Vec<String> {
    let mut out = Vec::new();
    // Uncommitted changes: it will be refused, so there is nothing to decide.
    if rewrite.commits == 0 || rewrite.dirty {
        return out;
    }
    if rewrite.pushed > 0 {
        out.push(format!(
            "{} already on a remote and will be replaced by new ones. Push will then be refused: \
             it never overwrites commits there. That takes \"git push --force-with-lease\" in \
             the shell.",
            match rewrite.pushed {
                1 => format!("1 commit of {branch} is"),
                n => format!("{n} commits of {branch} are"),
            }
        ));
    }
    if tasks > 0 {
        out.push(format!(
            "{} started from {branch}. Merging {} later can bring the old commits back beside \
             the new ones.",
            match tasks {
                1 => "1 open task".to_string(),
                n => format!("{n} open tasks"),
            },
            if tasks == 1 { "it" } else { "them" }
        ));
    }
    if !out.is_empty() {
        out.push(
            "\"Undo rebase\" above the Graph takes it back, until the branch moves on or Halyard \
             quits."
                .into(),
        );
    }
    out
}

fn rebase(t: Target, cx: &mut App) {
    AppModel::global(cx).update(cx, |m, cx| {
        m.rebase_branch(t.project, t.branch, t.commit, cx)
    });
}

/// Run it: at once if there is nothing to know before, else after a dialog that says it.
pub fn ask(
    title: String,
    concerns: Vec<String>,
    window: &mut Window,
    cx: &mut App,
    run: impl Fn(&mut App) + 'static,
) {
    if concerns.is_empty() {
        // Later: the caller may be in the middle of updating what `run` updates.
        return cx.defer(run);
    }
    let run = Rc::new(run);
    window.open_alert_dialog(cx, move |alert, _, _| {
        let run = run.clone();
        alert
            .title(title.clone())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .children(concerns.iter().map(|l| div().child(l.clone()))),
            )
            .show_cancel(true)
            .ok_text("Rebase")
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, _, cx| {
                run(cx);
                true
            })
    });
}

pub fn start(t: Target, window: &mut Window, cx: &mut App) {
    let model = AppModel::global(cx).read(cx);
    let read = model.rewrite(t.project, t.commit.clone());
    let tasks = model.tasks_under_way_from(t.project, &t.branch);
    window
        .spawn(cx, async move |cx| {
            let concerns = match read.await {
                Ok(rewrite) => concerns(&t.branch, rewrite, tasks),
                Err(e) => vec![format!("Could not check which commits change: {e:#}")],
            };
            let _ = cx.update(|window, cx| {
                let title = format!("Rebase {} onto {}?", t.branch, t.short);
                ask(title, concerns, window, cx, move |cx| rebase(t.clone(), cx));
            });
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_only_when_others_may_build_on_the_commits() {
        let rewrite = |commits, pushed| Rewrite {
            commits,
            pushed,
            dirty: false,
        };
        assert!(concerns("main", rewrite(3, 0), 0).is_empty());
        // Only moves forward: no commit is replaced.
        assert!(concerns("main", rewrite(0, 0), 2).is_empty());
        let dirty = Rewrite {
            dirty: true,
            ..rewrite(3, 2)
        };
        assert!(concerns("main", dirty, 1).is_empty());
        let c = concerns("main", rewrite(3, 2), 0);
        assert!(c[0].starts_with("2 commits of main are already on a remote"));
        assert_eq!(c.len(), 2);
        let c = concerns("main", rewrite(3, 0), 1);
        assert!(c[0].starts_with("1 open task started from main. Merging it later"));
    }
}
