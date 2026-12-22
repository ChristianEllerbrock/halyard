//! Fetching the remotes of the project on screen: every few minutes, and with the button above
//! its Graph. The fetch itself is `orch_git::Repo::fetch`; it never asks for a login.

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
use orch_git::{FetchError, FetchInfo, Repo, ResetUndo};
use std::collections::HashMap;
use std::time::{Duration, SystemTime};

/// What the settings offer, in minutes; 0 is off.
pub const INTERVALS: [u32; 4] = [0, 1, 5, 10];
const DEFAULT: u32 = 5;
/// Setting: the minutes; unset at the default.
const KEY: &str = "git.fetch_minutes";
/// How often to look whether a fetch is due.
const LOOK: Duration = Duration::from_secs(15);

#[derive(Default)]
struct State {
    running: bool,
    /// When the last fetch from here ended, and why it failed if it did.
    ended: Option<SystemTime>,
    error: Option<FetchError>,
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
        !self.running && self.error != Some(FetchError::Login) && old(self.ended) && old(last)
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
                    this.fetch(project, cx);
                }
            });
        })
        .detach();
    }

    pub fn fetch(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let Some(root) = AppModel::global(cx).read(cx).project_root(project) else {
            return;
        };
        let state = self.projects.entry(project).or_default();
        if state.running {
            return;
        }
        state.running = true;
        cx.notify();
        // It can take minutes: a thread of its own, not one of the few for background work.
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let res = Repo::open(&root)
                .map_err(|e| FetchError::Other(e.to_string()))
                .and_then(|repo| repo.fetch());
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            let res = rx
                .await
                .unwrap_or_else(|_| Err(FetchError::Other("it stopped unexpectedly".into())));
            let _ = this.update(cx, |this, cx| {
                let state = this.projects.entry(project).or_default();
                state.running = false;
                state.ended = Some(SystemTime::now());
                state.error = res.err();
                cx.notify();
                // Also after a failure: one of several remotes may have answered.
                AppModel::global(cx).update(cx, |m, cx| m.repo_changed(project, cx));
            });
        })
        .detach();
    }
}

fn explain(error: &FetchError) -> String {
    match error {
        FetchError::Login => "Not fetched: the remote refused the login, or git has none for it. \
             Fetch once in a terminal, then press Fetch."
            .into(),
        FetchError::Offline => "Not fetched: the remote can't be reached.".into(),
        FetchError::Other(e) => format!("Not fetched: {e}"),
    }
}

/// The bar above a Graph: the Fetch button, and when the last fetch was or why it failed.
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
            } else {
                "Undo reset"
            })
            .tooltip(if r.is_discard() {
                "Bring the discarded changes back".to_string()
            } else {
                format!("Put {} back to {short}, as before the reset", r.branch)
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
    let running = state.is_some_and(|s| s.running);
    let error = state.and_then(|s| s.error.as_ref());
    let (text, color) = match (running, error, info.last) {
        (true, ..) => ("Fetching\u{2026}".into(), theme.muted_foreground),
        (_, Some(e @ FetchError::Offline), _) => (explain(e), theme.muted_foreground),
        (_, Some(e), _) => (explain(e), theme.warning),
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
            .children(info.has_remotes.then(|| {
                Button::new("fetch")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .label("Fetch")
                    .tooltip(tip)
                    .disabled(running)
                    .on_click(move |_, _, cx| {
                        Fetcher::global(cx).update(cx, |f, cx| f.fetch(project, cx))
                    })
            }))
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
        let state = |ended, error| State {
            running: false,
            ended,
            error,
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
            running: true,
            ..Default::default()
        };
        assert!(!running.due(None, every, now));
    }
}
