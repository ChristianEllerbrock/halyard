//! Tells the user that tasks wait for them while they look elsewhere: a system notification
//! per project, and on macOS their number on the Dock icon. [`Tracker`] decides what to show
//! and dismiss; [`Notifier`] feeds it from the model and does it.

use crate::state::{AppModel, ModelEvent, OpenTarget};
use gpui_kit::gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, Global, SystemNotification,
    SystemNotificationResponse, Window,
};
use orch_core::model::{Scope, TaskId};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use tokio::sync::mpsc;

/// Settings: "off" turns it off; unset is on.
const NOTIFY_KEY: &str = "notify.system";
const BADGE_KEY: &str = "notify.badge";
/// Changes this close together are told as one.
const GATHER: Duration = Duration::from_millis(500);
/// A task's title in a notification is cut to this many characters.
const TITLE_CHARS: usize = 60;

/// Why a task waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Failed,
    Credentials,
    Merge,
    Review,
}

impl Reason {
    /// Our own words: nothing an agent wrote goes into a notification besides the title.
    fn text(self) -> &'static str {
        match self {
            Reason::Failed => "failed",
            Reason::Credentials => "needs credentials",
            Reason::Merge => "ready to merge",
            Reason::Review => "waits for your review",
        }
    }
}

/// A task that waits for the user, or is in review and may come to.
#[derive(Debug, Clone)]
pub struct Standing {
    pub task: TaskId,
    pub scope: Scope,
    /// Why it waits; `None` while it does not.
    pub reason: Option<Reason>,
    pub in_review: bool,
    /// "#12", with several repositories "backend #12".
    pub label: String,
    pub title: String,
}

/// What [`Tracker::update`] wants done.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// The notification to post for each of these projects, with its body.
    pub show: Vec<(Scope, String)>,
    pub dismiss: Vec<Scope>,
    /// The number for the Dock icon, if it changed; 0 removes it.
    pub badge: Option<usize>,
}

#[derive(Debug, Clone, Copy)]
pub struct Wanted {
    pub notify: bool,
    pub badge: bool,
}

#[derive(Default)]
struct Seen {
    reason: Option<Reason>,
    /// "Waits for your review" counted already in this stay in review.
    reviewed: bool,
}

/// Remembers what waited, to tell what is new.
#[derive(Default)]
pub struct Tracker {
    /// What waits at the first look is not news.
    started: bool,
    tasks: HashMap<TaskId, Seen>,
    /// The projects with a notification of ours up.
    shown: HashSet<Scope>,
    badge: usize,
}

impl Tracker {
    /// `standing` has every task that waits or is in review, of all projects. `active`:
    /// whether Halyard's window is the active one.
    pub fn update(&mut self, standing: &[Standing], active: bool, wanted: Wanted) -> Changes {
        let mut changes = Changes::default();
        let mut before = std::mem::take(&mut self.tasks);
        // The projects with something new, and all with something waiting, in order.
        let mut news: Vec<Scope> = Vec::new();
        let mut waiting: Vec<(Scope, Vec<&Standing>)> = Vec::new();
        for s in standing {
            let mut seen = before.remove(&s.task).unwrap_or_default();
            if !s.in_review {
                seen.reviewed = false;
            }
            if let Some(reason) = s.reason {
                let new = match reason {
                    // Only for one that did not wait, once per stay.
                    Reason::Review => seen.reason.is_none() && !seen.reviewed,
                    other => seen.reason != Some(other),
                };
                if new && !news.contains(&s.scope) {
                    news.push(s.scope);
                }
                seen.reviewed |= reason == Reason::Review;
                match waiting.iter_mut().find(|(scope, _)| *scope == s.scope) {
                    Some((_, tasks)) => tasks.push(s),
                    None => waiting.push((s.scope, vec![s])),
                }
            }
            seen.reason = s.reason;
            self.tasks.insert(s.task, seen);
        }

        let still = |scope: &Scope| waiting.iter().any(|(s, _)| s == scope);
        self.shown.retain(|scope| {
            let keep = wanted.notify && !active && still(scope);
            if !keep {
                changes.dismiss.push(*scope);
            }
            keep
        });
        if self.started && wanted.notify && !active {
            for scope in news {
                if let Some((_, tasks)) = waiting.iter().find(|(s, _)| *s == scope) {
                    changes.show.push((scope, body(tasks)));
                    self.shown.insert(scope);
                }
            }
        }
        self.started = true;

        let count = waiting.iter().map(|(_, tasks)| tasks.len()).sum();
        let badge = if wanted.badge { count } else { 0 };
        if badge != self.badge {
            self.badge = badge;
            changes.badge = Some(badge);
        }
        changes
    }
}

fn body(tasks: &[&Standing]) -> String {
    match tasks {
        [one] => {
            let reason = one.reason.map(Reason::text).unwrap_or_default();
            format!("{} {}: {reason}", one.label, short(&one.title))
        }
        several => format!("{} tasks wait for you", several.len()),
    }
}

/// A title on one line, cut if very long.
fn short(title: &str) -> String {
    let words: Vec<&str> = title
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    let line = words.join(" ");
    if line.chars().count() <= TITLE_CHARS {
        return line;
    }
    let cut: String = line.chars().take(TITLE_CHARS - 1).collect();
    format!("{}\u{2026}", cut.trim_end())
}

/// Linux notification servers may read markup in the body, and titles can be an agent's text.
fn plain(body: String) -> String {
    if cfg!(target_os = "linux") {
        body.replace('<', "\u{2039}").replace('>', "\u{203a}")
    } else {
        body
    }
}

fn tag(scope: Scope) -> String {
    scope.key("waiting")
}

#[cfg(target_os = "macos")]
fn set_dock_badge(count: usize) {
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{MainThreadMarker, NSString};
    // GPUI's thread is the main thread.
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let label = (count > 0).then(|| NSString::from_str(&count.to_string()));
    NSApplication::sharedApplication(main)
        .dockTile()
        .setBadgeLabel(label.as_deref());
}

#[cfg(not(target_os = "macos"))]
fn set_dock_badge(_count: usize) {}

/// Whether macOS was asked to let us notify and badge, which is done once per run. GPUI asks
/// too, when it first posts, but not for the badge; so ours has to come first, and nothing is
/// posted before the answer, which also keeps the first notification from being lost.
#[derive(Default)]
enum Permission {
    #[default]
    NotAsked,
    /// With what is to be posted once the user has answered.
    Asking(Vec<(Scope, String)>),
    Answered,
}

impl Permission {
    /// Takes over what `changes` would post while there is no answer. True: ask now, as
    /// this is the first time it is needed.
    fn hold(&mut self, changes: &mut Changes) -> bool {
        let needed = !changes.show.is_empty() || changes.badge.is_some_and(|n| n > 0);
        let ask = needed && matches!(self, Permission::NotAsked);
        if ask {
            *self = Permission::Asking(Vec::new());
        }
        if let Permission::Asking(held) = self {
            held.retain(|(scope, _)| !changes.dismiss.contains(scope));
            for (scope, body) in changes.show.drain(..) {
                held.retain(|(s, _)| *s != scope);
                held.push((scope, body));
            }
        }
        ask
    }

    /// The user answered, or there is nobody to ask: what to post now.
    fn answered(&mut self) -> Vec<(Scope, String)> {
        match std::mem::replace(self, Permission::Answered) {
            Permission::Asking(held) => held,
            _ => Vec::new(),
        }
    }
}

/// Ask macOS for alerts, sounds and the badge. The receiver hears of the answer; `None` if
/// there is nobody to ask.
#[cfg(target_os = "macos")]
fn ask_permission() -> Option<mpsc::UnboundedReceiver<()>> {
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_foundation::{NSBundle, NSError};
    use objc2_user_notifications::{UNAuthorizationOptions, UNUserNotificationCenter};
    // The framework aborts outside an app bundle.
    NSBundle::mainBundle().bundleIdentifier()?;
    let (answer, answered) = mpsc::unbounded_channel();
    // Called on a thread of the system's, so it only sends.
    let completion = RcBlock::new(move |granted: Bool, _: *mut NSError| {
        if !granted.as_bool() {
            tracing::info!("notifications are not allowed");
        }
        let _ = answer.send(());
    });
    UNUserNotificationCenter::currentNotificationCenter()
        .requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert
                | UNAuthorizationOptions::Sound
                | UNAuthorizationOptions::Badge,
            &completion,
        );
    Some(answered)
}

#[cfg(not(target_os = "macos"))]
fn ask_permission() -> Option<mpsc::UnboundedReceiver<()>> {
    None
}

fn post(scope: Scope, body: String, cx: &App) {
    let Some(name) = AppModel::global(cx).read(cx).scope_name(scope) else {
        return;
    };
    cx.show_system_notification(SystemNotification {
        tag: tag(scope).into(),
        title: name.into(),
        body: plain(body).into(),
        actions: Vec::new(),
    });
}

pub struct Notifier {
    tracker: Tracker,
    permission: Permission,
    window: Option<AnyWindowHandle>,
    active: bool,
    /// A look that waits for more changes.
    pending: Option<gpui_kit::gpui::Task<()>>,
}

struct GlobalNotifier(Entity<Notifier>);
impl Global for GlobalNotifier {}

pub fn init(cx: &mut App) {
    let notifier = cx.new(|cx: &mut Context<Notifier>| {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this: &mut Notifier, _, event, cx| {
            // Not the agents' output, which is frequent and changes nothing here.
            if matches!(
                event,
                ModelEvent::TaskChanged(_)
                    | ModelEvent::ReviewChanged
                    | ModelEvent::CredentialsChanged
                    | ModelEvent::MergeRequested(_)
                    | ModelEvent::ProjectsChanged
                    | ModelEvent::ProjectRemoved(_)
                    | ModelEvent::WorkspaceRemoved(_)
            ) {
                this.look_soon(cx);
            }
        })
        .detach();
        Notifier {
            tracker: Tracker::default(),
            permission: Permission::default(),
            window: None,
            active: true,
            pending: None,
        }
    });
    cx.set_global(GlobalNotifier(notifier.clone()));
    // Those an earlier run left behind.
    for scope in AppModel::global(cx).read(cx).scopes() {
        cx.dismiss_system_notification(&tag(scope)).detach();
    }
    cx.on_system_notification_response(|response, cx| clicked(&response, cx));
    notifier.update(cx, |n, cx| n.look(cx));
}

/// Follow whether the main window is the active one.
pub fn watch_window(window: &mut Window, cx: &mut App) {
    let notifier = Notifier::global(cx);
    notifier.update(cx, |this, cx| {
        this.window = Some(window.window_handle());
        this.active = window.is_window_active();
        cx.observe_window_activation(window, |this: &mut Notifier, window, cx| {
            this.active = window.is_window_active();
            this.look(cx);
        })
        .detach();
    });
}

/// A notification was clicked: to the front, and to what waits there, if it still does.
fn clicked(response: &SystemNotificationResponse, cx: &mut App) {
    cx.activate(true);
    let window = Notifier::global(cx).read(cx).window;
    if let Some(window) = window {
        // Fails only for a window that is gone.
        let _ = window.update(cx, |_, window, _| window.activate_window());
    }
    let model = AppModel::global(cx);
    let found = {
        let m = model.read(cx);
        m.scopes()
            .into_iter()
            .find(|s| tag(*s) == response.tag.as_ref())
            .map(|scope| {
                let waiting: Vec<TaskId> = m
                    .standing(cx)
                    .into_iter()
                    .filter(|s| s.scope == scope && s.reason.is_some())
                    .map(|s| s.task)
                    .collect();
                (scope, waiting)
            })
    };
    let Some((scope, waiting)) = found else {
        return;
    };
    model.update(cx, |m, cx| {
        m.select_scope(scope, cx);
        match waiting[..] {
            [] => {}
            [task] => m.select_task(Some(task), cx),
            _ => m.open(OpenTarget::Board, cx),
        }
    });
}

impl Notifier {
    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalNotifier>().0.clone()
    }

    pub fn notifies(cx: &App) -> bool {
        AppModel::global(cx).read(cx).setting(NOTIFY_KEY).as_deref() != Some("off")
    }

    pub fn badges(cx: &App) -> bool {
        AppModel::global(cx).read(cx).setting(BADGE_KEY).as_deref() != Some("off")
    }

    pub fn set_notifies(&mut self, on: bool, cx: &mut Context<Self>) -> anyhow::Result<()> {
        self.save(NOTIFY_KEY, on, cx)
    }

    pub fn set_badges(&mut self, on: bool, cx: &mut Context<Self>) -> anyhow::Result<()> {
        self.save(BADGE_KEY, on, cx)
    }

    fn save(&mut self, key: &str, on: bool, cx: &mut Context<Self>) -> anyhow::Result<()> {
        AppModel::global(cx)
            .read(cx)
            .set_setting(key, (!on).then_some("off"))?;
        self.look(cx);
        cx.notify();
        Ok(())
    }

    fn look_soon(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        self.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(GATHER).await;
            let _ = this.update(cx, |this, cx| this.look(cx));
        }));
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        let wanted = Wanted {
            notify: Self::notifies(cx),
            badge: Self::badges(cx),
        };
        let model = AppModel::global(cx);
        let standing = model.read(cx).standing(cx);
        let mut changes = self.tracker.update(&standing, self.active, wanted);
        let ask = self.permission.hold(&mut changes);
        for scope in changes.dismiss {
            cx.dismiss_system_notification(&tag(scope)).detach();
        }
        for (scope, body) in changes.show {
            post(scope, body, cx);
        }
        if let Some(count) = changes.badge {
            set_dock_badge(count);
        }
        if ask {
            self.ask(cx);
        }
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        let Some(mut answer) = ask_permission() else {
            self.go_ahead(cx);
            return;
        };
        cx.spawn(async move |this, cx| {
            if answer.recv().await.is_some() {
                let _ = this.update(cx, |this, cx| this.go_ahead(cx));
            }
        })
        .detach();
    }

    /// Post what waited for the answer, and put the count up again, which macOS may not
    /// have shown before it was allowed.
    fn go_ahead(&mut self, cx: &mut Context<Self>) {
        for (scope, body) in self.permission.answered() {
            post(scope, body, cx);
        }
        let count = self.tracker.badge;
        if count > 0 {
            // Cleared first, in case setting the same label again does nothing.
            set_dock_badge(0);
            set_dock_badge(count);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orch_core::model::{ProjectId, WorkspaceId};

    const ON: Wanted = Wanted {
        notify: true,
        badge: true,
    };

    fn project() -> Scope {
        Scope::Project(ProjectId::new())
    }

    fn standing(scope: Scope, number: u32, reason: Option<Reason>, in_review: bool) -> Standing {
        Standing {
            task: TaskId::new(),
            scope,
            reason,
            in_review,
            label: format!("#{number}"),
            title: "Fix the login".into(),
        }
    }

    fn failed(scope: Scope, number: u32) -> Standing {
        standing(scope, number, Some(Reason::Failed), false)
    }

    fn with(task: &Standing, reason: Option<Reason>) -> Standing {
        Standing {
            reason,
            ..task.clone()
        }
    }

    /// Past the first look, with nothing waiting.
    fn started() -> Tracker {
        let mut t = Tracker::default();
        assert_eq!(t.update(&[], true, ON), Changes::default());
        t
    }

    #[test]
    fn what_waits_at_the_start_only_counts() {
        let mut t = Tracker::default();
        let tasks = [failed(project(), 1)];
        let changes = t.update(&tasks, false, ON);
        assert!(changes.show.is_empty());
        assert_eq!(changes.badge, Some(1));
        assert_eq!(t.update(&tasks, false, ON), Changes::default());
    }

    #[test]
    fn one_task_is_named_with_its_reason() {
        let mut t = started();
        let scope = project();
        for (reason, text) in [
            (Reason::Failed, "failed"),
            (Reason::Merge, "ready to merge"),
            (Reason::Credentials, "needs credentials"),
            (Reason::Review, "waits for your review"),
        ] {
            let task = standing(scope, 12, Some(reason), reason == Reason::Review);
            let changes = t.update(&[task], false, ON);
            assert_eq!(
                changes.show,
                [(scope, format!("#12 Fix the login: {text}"))]
            );
        }
    }

    #[test]
    fn several_tasks_make_one_notification_per_project() {
        let mut t = started();
        let (a, b) = (project(), Scope::Workspace(WorkspaceId::new()));
        let changes = t.update(&[failed(a, 1), failed(b, 1), failed(a, 2)], false, ON);
        assert_eq!(
            changes.show,
            [
                (a, "2 tasks wait for you".to_string()),
                (b, "#1 Fix the login: failed".to_string())
            ]
        );
        assert_eq!(changes.badge, Some(3));
    }

    #[test]
    fn a_review_is_told_once_per_stay() {
        let mut t = started();
        let scope = project();
        let idle = standing(scope, 1, Some(Reason::Review), true);
        let busy = with(&idle, None);
        assert_eq!(
            t.update(std::slice::from_ref(&idle), false, ON).show.len(),
            1
        );
        let changes = t.update(std::slice::from_ref(&busy), false, ON);
        assert_eq!(changes.dismiss, [scope]);
        assert_eq!(changes.badge, Some(0));
        let changes = t.update(std::slice::from_ref(&idle), false, ON);
        assert!(changes.show.is_empty());
        assert_eq!(changes.badge, Some(1));
        // A follow-up takes it out of review; the next stay is news.
        t.update(&[], false, ON);
        assert_eq!(t.update(&[idle], false, ON).show.len(), 1);
    }

    #[test]
    fn a_new_reason_is_told() {
        let mut t = started();
        let review = standing(project(), 1, Some(Reason::Review), true);
        t.update(std::slice::from_ref(&review), false, ON);
        for reason in [Reason::Merge, Reason::Credentials] {
            let next = with(&review, Some(reason));
            assert_eq!(t.update(&[next], false, ON).show.len(), 1);
            // Declined or entered: back to what was told already.
            let changes = t.update(std::slice::from_ref(&review), false, ON);
            assert!(changes.show.is_empty());
        }
        let merge = with(&review, Some(Reason::Merge));
        assert_eq!(t.update(&[merge], false, ON).show.len(), 1);
    }

    #[test]
    fn an_active_window_dismisses_and_stays_quiet() {
        let mut t = started();
        let (a, b) = (project(), project());
        let first = failed(a, 1);
        t.update(std::slice::from_ref(&first), false, ON);
        let changes = t.update(std::slice::from_ref(&first), true, ON);
        assert_eq!(changes.dismiss, [a]);
        let both = [first, failed(b, 2)];
        let changes = t.update(&both, true, ON);
        assert_eq!(changes.show, []);
        assert_eq!(changes.badge, Some(2));
        // Seen with the window in front: not news afterwards.
        assert_eq!(t.update(&both, false, ON), Changes::default());
    }

    #[test]
    fn a_project_is_dismissed_when_nothing_of_it_waits() {
        let mut t = started();
        let (a, b) = (project(), project());
        let (one, two, three) = (failed(a, 1), failed(a, 2), failed(b, 3));
        t.update(&[one.clone(), two.clone(), three.clone()], false, ON);
        // One of two is done: the notification stays as it is.
        let changes = t.update(&[two, three.clone()], false, ON);
        assert!(changes.show.is_empty() && changes.dismiss.is_empty());
        assert_eq!(changes.badge, Some(2));
        // Removed, as with its project.
        let changes = t.update(&[three], false, ON);
        assert_eq!(changes.dismiss, [a]);
        let changes = t.update(&[], false, ON);
        assert_eq!(changes.dismiss, [b]);
        assert_eq!(changes.badge, Some(0));
    }

    #[test]
    fn settings_off_remove_what_is_shown() {
        let mut t = started();
        let scope = project();
        let tasks = [failed(scope, 1)];
        t.update(&tasks, false, ON);
        let off = Wanted {
            notify: false,
            badge: false,
        };
        let changes = t.update(&tasks, false, off);
        assert_eq!(changes.dismiss, [scope]);
        assert_eq!(changes.badge, Some(0));
        let more = [tasks[0].clone(), failed(scope, 2)];
        assert_eq!(t.update(&more, false, off), Changes::default());
        // Back on: the number returns, old news does not.
        let changes = t.update(&more, false, ON);
        assert!(changes.show.is_empty());
        assert_eq!(changes.badge, Some(2));
    }

    #[test]
    fn permission_is_asked_once_and_the_first_news_waits_for_it() {
        let (a, b) = (project(), project());
        let changes = |show: &[(Scope, &str)], dismiss: &[Scope], badge| Changes {
            show: show
                .iter()
                .map(|(s, body)| (*s, body.to_string()))
                .collect(),
            dismiss: dismiss.to_vec(),
            badge,
        };
        let mut p = Permission::default();
        // Nothing to show or count, as with both switches off.
        assert!(!p.hold(&mut changes(&[], &[a], Some(0))));
        let mut first = changes(&[(a, "one"), (b, "other")], &[], None);
        assert!(p.hold(&mut first));
        assert!(first.show.is_empty());
        // A newer one replaces the held one; a dismissed one is not posted.
        assert!(!p.hold(&mut changes(&[(a, "two")], &[b], Some(2))));
        assert_eq!(p.answered(), [(a, "two".to_string())]);
        let mut later = changes(&[(b, "three")], &[], Some(3));
        assert!(!p.hold(&mut later));
        assert_eq!(later.show.len(), 1);
        // A count alone is reason to ask, too.
        assert!(Permission::default().hold(&mut changes(&[], &[], Some(1))));
    }

    #[test]
    fn a_long_title_is_cut_to_one_line() {
        assert_eq!(short("Fix\nthe\tlogin "), "Fix the login");
        let cut = short(&"ä".repeat(200));
        assert_eq!(cut.chars().count(), TITLE_CHARS);
        assert!(cut.ends_with('\u{2026}'));
    }
}
