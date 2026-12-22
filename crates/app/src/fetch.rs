//! The remotes of the project on screen: fetched every few minutes, and Fetch, Pull and Push above
//! its Graph. The git part is in `orch_git` (`fetch.rs`, `sync.rs`); it never asks for a login.

use crate::format::relative_time;
use crate::state::AppModel;
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, Global, IntoElement, ParentElement as _, Styled as _,
    div,
};
use orch_core::model::ProjectId;
use orch_git::{FetchError, FetchInfo, Repo, ResetUndo, Sync};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, SystemTime};

/// What the settings offer, in minutes; 0 is off.
pub const INTERVALS: [u32; 4] = [0, 1, 5, 10];
const DEFAULT: u32 = 5;
/// Setting: the minutes; unset at the default.
const KEY: &str = "git.fetch_minutes";
/// How often to look whether a fetch is due.
const LOOK: Duration = Duration::from_secs(15);

/// Pull and push name the branch their button was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    Fetch,
    Pull(String),
    Push(String),
    PushTag {
        remote: String,
        tag: String,
    },
    /// On the remote and here.
    DeleteTag {
        remote: String,
        tag: String,
    },
    /// On the remote, and here if there is a `local` one.
    DeleteBranch {
        remote: String,
        branch: String,
        local: bool,
    },
}

impl Job {
    fn run(&self, repo: &Repo) -> Result<(), FetchError> {
        match self {
            Job::Fetch => repo.fetch(),
            Job::Pull(branch) => repo.fetch_upstream(branch),
            Job::Push(branch) => repo.push(branch),
            Job::PushTag { remote, tag } => repo.push_tag(remote, tag),
            Job::DeleteTag { remote, tag } => repo.delete_pushed_tag(remote, tag),
            Job::DeleteBranch {
                remote,
                branch,
                local,
            } => repo.delete_remote_branch(remote, branch, *local),
        }
    }

    /// One for a tag or branch, from a commit's menu; the others are buttons of the bar.
    fn is_from_menu(&self) -> bool {
        matches!(
            self,
            Job::PushTag { .. } | Job::DeleteTag { .. } | Job::DeleteBranch { .. }
        )
    }

    /// Whether the message of `failed` stays after this job went well: a tag that was pushed or deleted says
    /// nothing about another push, and it may have been waiting for that one.
    fn leaves(&self, failed: &Job) -> bool {
        self.is_from_menu()
            && (failed.is_from_menu() || matches!(failed, Job::Push(_)))
            && self != failed
    }
}

#[derive(Default)]
struct State {
    running: Option<Job>,
    /// When the last job from here ended, and why it failed if it did.
    ended: Option<SystemTime>,
    error: Option<(Job, FetchError)>,
    /// Those from a menu, once the running job is done.
    waiting: VecDeque<Job>,
    /// What the last job did with a tag or branch. Nothing else in the Graph shows that it worked.
    done: Option<String>,
}

impl State {
    /// Whether an automatic fetch is due; `last` is the last one by any program.
    fn due(&self, last: Option<SystemTime>, every: Duration, now: SystemTime) -> bool {
        // A time in the future (the clock was changed) does not count.
        let old = |t: Option<SystemTime>| {
            t.and_then(|t| now.duration_since(t).ok())
                .is_none_or(|age| age >= every)
        };
        // Trying a refused login again and again can lock an account: that waits for the user.
        let refused = matches!(
            self.error,
            Some((Job::Fetch | Job::Pull(_), FetchError::Login))
        );
        self.running.is_none() && !refused && old(self.ended) && old(last)
    }
}

pub struct Fetcher {
    minutes: u32,
    projects: HashMap<ProjectId, State>,
}

struct GlobalFetcher(Entity<Fetcher>);
impl Global for GlobalFetcher {}

fn parse(setting: Option<&str>) -> u32 {
    setting
        .and_then(|s| s.parse().ok())
        .filter(|m| INTERVALS.contains(m))
        .unwrap_or(DEFAULT)
}

pub fn init(cx: &mut App) {
    let minutes = parse(AppModel::global(cx).read(cx).setting(KEY).as_deref());
    let fetcher = cx.new(|cx| {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(LOOK).await;
                if this
                    .update(cx, |this: &mut Fetcher, cx| this.look(cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Fetcher {
            minutes,
            projects: HashMap::new(),
        }
    });
    cx.set_global(GlobalFetcher(fetcher));
}

impl Fetcher {
    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalFetcher>().0.clone()
    }

    pub fn minutes(&self) -> u32 {
        self.minutes
    }

    pub fn set_minutes(&mut self, minutes: u32, cx: &mut Context<Self>) -> anyhow::Result<()> {
        let value = (minutes != DEFAULT).then(|| minutes.to_string());
        AppModel::global(cx)
            .read(cx)
            .set_setting(KEY, value.as_deref())?;
        self.minutes = minutes;
        cx.notify();
        Ok(())
    }

    /// Fetch the selected project if it is time.
    fn look(&mut self, cx: &mut Context<Self>) {
        let model = AppModel::global(cx);
        let Some(project) = model.read(cx).selected_project() else {
            return;
        };
        let Some(root) = model.read(cx).project_root(project) else {
            return;
        };
        if self.minutes == 0
            && self
                .projects
                .get(&project)
                .is_none_or(|s| s.error.is_none())
        {
            return;
        }
        cx.spawn(async move |this, cx| {
            let info = cx
                .background_spawn(async move { Repo::open(&root)?.fetch_info() })
                .await;
            let Ok(info) = info else { return };
            let _ = this.update(cx, |this, cx| {
                let state = this.projects.entry(project).or_default();
                // Another program fetched since: what went wrong here is over.
                if state.error.is_some() && info.last > state.ended {
                    state.error = None;
                    cx.notify();
                }
                let every = Duration::from_secs(u64::from(this.minutes) * 60);
                if this.minutes > 0
                    && info.has_remotes
                    && state.due(info.last, every, SystemTime::now())
                {
                    this.start(project, Job::Fetch, cx);
                }
            });
        })
        .detach();
    }

    /// One job at a time for each project. While one runs, a job from a menu waits for it (it may be
    /// the automatic fetch); anything else is dropped, its button is off then.
    pub fn start(&mut self, project: ProjectId, job: Job, cx: &mut Context<Self>) {
        let Some(root) = AppModel::global(cx).read(cx).project_root(project) else {
            return;
        };
        let state = self.projects.entry(project).or_default();
        if state.running.is_some() {
            if job.is_from_menu() {
                state.waiting.push_back(job);
            }
            return;
        }
        state.running = Some(job.clone());
        state.done = None;
        cx.notify();
        // It can take minutes: a thread of its own, not one of the few for background work.
        let (tx, rx) = tokio::sync::oneshot::channel();
        let work = job.clone();
        std::thread::spawn(move || {
            let res = Repo::open(&root)
                .map_err(|e| FetchError::Other(e.to_string()))
                .and_then(|repo| work.run(&repo));
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err(FetchError::Other("it stopped unexpectedly".into())));
            let _ = this.update(cx, |this, cx| {
                let state = this.projects.entry(project).or_default();
                state.running = None;
                state.ended = Some(SystemTime::now());
                let model = AppModel::global(cx);
                let merge = match (&job, &res) {
                    (Job::Pull(branch), Ok(())) => Some(branch.clone()),
                    _ => None,
                };
                state.done = match (&job, &res) {
                    (Job::PushTag { remote, tag }, Ok(())) => {
                        Some(format!("Tag {tag} pushed to {remote}"))
                    }
                    (Job::DeleteTag { remote, tag }, Ok(())) => {
                        Some(format!("Tag {tag} deleted, also on {remote}"))
                    }
                    (
                        Job::DeleteBranch {
                            remote,
                            branch,
                            local,
                        },
                        Ok(()),
                    ) => Some(match local {
                        true => format!("Branch {branch} deleted, also on {remote}"),
                        false => format!("Branch {branch} deleted on {remote}"),
                    }),
                    _ => None,
                };
                let before = state.error.take();
                state.error = match res {
                    Err(e) => Some((job.clone(), e)),
                    Ok(()) => before.filter(|(failed, _)| job.leaves(failed)),
                };
                if merge.is_some() && model.read(cx).switching().is_some() {
                    let e = "the branch was being changed. Press Pull again.";
                    state.error = Some((job, FetchError::Other(e.into())));
                }
                cx.notify();
                // Also after a failure: one of several remotes may have answered.
                model.update(cx, |m, cx| {
                    m.repo_changed(project, cx);
                    if let Some(branch) = merge {
                        m.merge_upstream(project, branch, cx);
                    }
                });
                let state = this.projects.entry(project).or_default();
                if let Some(next) = state.waiting.pop_front() {
                    this.start(project, next, cx);
                }
            });
        })
        .detach();
    }
}

fn explain(job: &Job, error: &FetchError) -> String {
    let (not, button) = match job {
        Job::Fetch => ("Not fetched", "Fetch"),
        Job::Pull(_) => ("Not pulled", "Pull"),
        Job::Push(_) => ("Not pushed", "Push"),
        Job::PushTag { tag, .. } => (&*format!("Tag {tag} not pushed"), "Push"),
        Job::DeleteTag { tag, .. } => (&*format!("Tag {tag} not deleted"), "Push"),
        Job::DeleteBranch { branch, .. } => (&*format!("Branch {branch} not deleted"), "Push"),
    };
    match error {
        FetchError::Login if job.is_from_menu() => format!(
            "{not}: the remote refused the login, or git has none for it. Push once in a terminal, \
             then right-click the commit to try again."
        ),
        FetchError::Login => format!(
            "{not}: the remote refused the login, or git has none for it. {button} once in a \
             terminal, then press {button}."
        ),
        FetchError::Offline => format!("{not}: the remote can't be reached."),
        FetchError::Other(e) => format!("{not}: {e}"),
    }
}

fn commits(n: usize) -> String {
    match n {
        1 => "1 commit".into(),
        n => format!("{n} commits"),
    }
}

/// Tooltip of the Pull button, and whether it can be pressed. Also with nothing known to pull: it
/// fetches first.
fn pull_tip(sync: Option<&Sync>) -> (String, bool) {
    match sync {
        None => ("No branch is checked out".into(), false),
        Some(Sync {
            upstream: None,
            branch,
            ..
        }) => (format!("\"{branch}\" has no remote branch yet"), false),
        Some(Sync {
            upstream: Some(from),
            branch,
            behind,
            ..
        }) => {
            let what = match behind {
                0 => "the newest commits".to_string(),
                n => commits(*n),
            };
            (format!("Get {what} of {from} into \"{branch}\""), true)
        }
    }
}

/// Tooltip of the Push button, and whether it can be pressed.
fn push_tip(sync: Option<&Sync>) -> (String, bool) {
    let Some(sync) = sync else {
        return ("No branch is checked out".into(), false);
    };
    match &sync.push {
        Err(why) => (why.clone(), false),
        Ok(to) if to.new => (
            format!("Push \"{}\" to {} as a new branch", sync.branch, to.remote),
            true,
        ),
        Ok(to) if to.commits == 0 => (
            format!("{}/{} has all your commits", to.remote, to.branch),
            false,
        ),
        Ok(to) => (
            format!(
                "Push {} to {}/{}",
                commits(to.commits),
                to.remote,
                to.branch
            ),
            true,
        ),
    }
}

/// The bar above a Graph: Fetch, Pull and Push for the branch checked out, and when the last fetch was or why it failed.
/// On the right "Undo reset" for the last reset, if it can be undone. Nothing for a repository
/// without either.
pub fn bar(
    project: ProjectId,
    info: &FetchInfo,
    reset: Option<&ResetUndo>,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    if !info.has_remotes && reset.is_none() {
        return None;
    }
    let undo = reset.map(|r| {
        let short: String = r.from.chars().take(7).collect();
        Button::new("undo-reset")
            .ghost()
            .xsmall()
            .icon(IconName::Undo2)
            .label(if r.is_discard() {
                "Undo discard"
            } else if r.is_rebase() {
                "Undo rebase"
            } else {
                "Undo reset"
            })
            .tooltip(if r.is_discard() {
                "Bring the discarded changes back".to_string()
            } else {
                let what = if r.is_rebase() { "rebase" } else { "reset" };
                format!("Put {} back to {short}, as before the {what}", r.branch)
            })
            .disabled(AppModel::global(cx).read(cx).switching().is_some())
            .on_click(move |_, _, cx| {
                AppModel::global(cx).update(cx, |m, cx| m.undo_reset(project, cx))
            })
    });
    let theme = cx.theme();
    let fetcher = Fetcher::global(cx);
    let fetcher = fetcher.read(cx);
    let state = fetcher.projects.get(&project);
    let running = state.and_then(|s| s.running.as_ref());
    let busy = running.is_some() || AppModel::global(cx).read(cx).switching().is_some();
    let error = state.and_then(|s| s.error.as_ref());
    let (text, color) = match (running, error, info.last) {
        (Some(job), ..) => {
            let text = match job {
                Job::Fetch => "Fetching\u{2026}",
                Job::Pull(_) => "Pulling\u{2026}",
                Job::Push(_) => "Pushing\u{2026}",
                Job::PushTag { tag, .. } => &format!("Pushing tag {tag}\u{2026}"),
                Job::DeleteTag { tag, .. } => &format!("Deleting tag {tag}\u{2026}"),
                Job::DeleteBranch { branch, .. } => &format!("Deleting branch {branch}\u{2026}"),
            };
            (text.to_string(), theme.muted_foreground)
        }
        (_, Some((job, e @ FetchError::Offline)), _) => (explain(job, e), theme.muted_foreground),
        (_, Some((job, e)), _) => (explain(job, e), theme.warning),
        (_, None, _) if let Some(text) = state.and_then(|s| s.done.clone()) => {
            (text, theme.muted_foreground)
        }
        (_, None, Some(t)) => {
            let ago = relative_time(&chrono::DateTime::<chrono::Utc>::from(t).to_rfc3339());
            (format!("Last fetch {ago}"), theme.muted_foreground)
        }
        (_, None, None) => (String::new(), theme.muted_foreground),
    };
    let tip = match fetcher.minutes {
        0 => "Get the newest state of the remote branches".to_string(),
        1 => "Get the newest state of the remote branches (also done every minute)".into(),
        m => format!("Get the newest state of the remote branches (also done every {m} minutes)"),
    };
    let sync = info.sync.as_ref();
    let button = move |id: &'static str, icon, label: String, tip: String, on: bool, job: Job| {
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(icon)
            .label(label)
            .tooltip(tip)
            .disabled(busy || !on)
            .on_click(move |_, _, cx| {
                Fetcher::global(cx).update(cx, |f, cx| f.start(project, job.clone(), cx))
            })
    };
    let count = |name: &str, n: usize| match n {
        0 => name.to_string(),
        n => format!("{name} {n}"),
    };
    let branch = sync.map(|s| s.branch.clone()).unwrap_or_default();
    let buttons = info.has_remotes.then(|| {
        let (pull, can_pull) = pull_tip(sync);
        let (push, can_push) = push_tip(sync);
        let behind = sync.map_or(0, |s| s.behind);
        let ahead = sync
            .and_then(|s| s.push.as_ref().ok())
            .map_or(0, |to| to.commits);
        [
            button(
                "fetch",
                IconName::RefreshCw,
                "Fetch".into(),
                tip,
                true,
                Job::Fetch,
            ),
            button(
                "pull",
                IconName::ArrowDownToLine,
                count("Pull", behind),
                pull,
                can_pull,
                Job::Pull(branch.clone()),
            ),
            button(
                "push",
                IconName::ArrowUpFromLine,
                count("Push", ahead),
                push,
                can_push,
                Job::Push(branch),
            ),
        ]
    });
    Some(
        div()
            .flex_none()
            .h(zpx(28.))
            .px(zpx(6.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .children(buttons.into_iter().flatten())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(color)
                    .child(text),
            )
            .children(undo),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_offered_intervals_are_used() {
        assert_eq!(parse(None), 5);
        assert_eq!(parse(Some("0")), 0);
        assert_eq!(parse(Some("7")), 5);
    }

    #[test]
    fn fetches_when_nobody_did_for_a_while() {
        let now = SystemTime::now();
        let ago = |s| Some(now - Duration::from_secs(s));
        let every = Duration::from_secs(300);
        let state = |ended, error: Option<FetchError>| State {
            running: None,
            ended,
            error: error.map(|e| (Job::Fetch, e)),
            ..Default::default()
        };
        assert!(state(None, None).due(None, every, now));
        assert!(
            !state(None, None).due(ago(10), every, now),
            "another program did"
        );
        assert!(state(ago(400), None).due(ago(400), every, now));
        // Offline: again after the interval. A refused login: not by itself.
        assert!(!state(ago(10), Some(FetchError::Offline)).due(None, every, now));
        assert!(state(ago(400), Some(FetchError::Offline)).due(None, every, now));
        assert!(!state(ago(400), Some(FetchError::Login)).due(None, every, now));
        let running = State {
            running: Some(Job::Fetch),
            ..Default::default()
        };
        assert!(!running.due(None, every, now));
        // A login that may only not push does not stop the fetches.
        let push = State {
            error: Some((Job::Push("main".into()), FetchError::Login)),
            ..Default::default()
        };
        assert!(push.due(None, every, now));
    }

    #[test]
    fn a_pushed_tag_does_not_hide_another_push_that_failed() {
        let tag = |name: &str| Job::PushTag {
            remote: "origin".into(),
            tag: name.into(),
        };
        assert!(tag("v2").leaves(&tag("v1")));
        assert!(tag("v2").leaves(&Job::Push("main".into())));
        assert!(!tag("v1").leaves(&tag("v1")), "the second try worked");
        assert!(!tag("v1").leaves(&Job::Fetch));
        assert!(!Job::Fetch.leaves(&tag("v1")));
        let delete = Job::DeleteTag {
            remote: "origin".into(),
            tag: "v1".into(),
        };
        assert!(delete.leaves(&Job::Push("main".into())));
        assert!(!delete.leaves(&delete.clone()));
        let branch = Job::DeleteBranch {
            remote: "origin".into(),
            branch: "old".into(),
            local: true,
        };
        assert!(branch.leaves(&delete) && branch.leaves(&Job::Push("main".into())));
    }
}
