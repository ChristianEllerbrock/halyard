//! Center tab: the project's commit graph across all branches (GitKraken-style).

use crate::avatars::Avatars;
use crate::fetch::Fetcher;
use crate::format::{
    agent_color, initials, lane_color, person_color, person_key, relative_time, selection_bg,
    status_color,
};
use crate::graph::{self, Row};
use crate::graph_columns::Column;
use crate::state::{AppModel, CenterView, CommitSelection, HistoryRev, ModelEvent, OpenTarget};
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::Theme;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    Anchor, App, AppContext as _, ClickEvent, Context, Div, DragMoveEvent, ElementId, Entity,
    EventEmitter, FocusHandle, Focusable, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, PathBuilder, Pixels, Render, Role, ScrollStrategy,
    SharedString, Stateful, StatefulInteractiveElement as _, StyleRefinement, Styled as _,
    StyledImage as _, Task, UniformListScrollHandle, Window, canvas, div, img, point, px,
    uniform_list,
};
use orch_core::model::{ProjectId, Scope, TaskId, WorkspaceId};
use orch_git::{FetchInfo, FileChange, GraphCommit, RefKind, RefLabel, Repo, SwitchTo};
use std::collections::HashSet;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

const ROW_H: f32 = 28.;
const LANE_W: f32 = 18.;
/// Size of the picture before a commit message.
const AVATAR: f32 = 20.;
/// How much of the branch color is behind a branch or tag that is not checked out.
const REF_TINT: f32 = 0.35;
/// The width of the field for the name of a new branch, unless its column is wider, and the least.
const NAME_W: f32 = 220.;
const NAME_MIN_W: f32 = 140.;
const MAX_LANES: usize = 12;
const MAX_COMMITS: usize = 1000;
const WIP_ID: &str = "WIP";

/// Commits (and the optional WIP pseudo-commit on top of HEAD) as `(id, parents)` for layout.
fn with_wip(commits: &[GraphCommit], wip: bool) -> Vec<(String, Vec<String>)> {
    let mut out = Vec::with_capacity(commits.len() + 1);
    if wip {
        let head = commits
            .iter()
            .find(|c| {
                c.refs.iter().any(|r| {
                    matches!(
                        r.kind,
                        RefKind::Local { current: true } | RefKind::DetachedHead
                    )
                })
            })
            .or(commits.first());
        out.push((
            WIP_ID.to_string(),
            head.map(|c| vec![c.id.clone()]).unwrap_or_default(),
        ));
    }
    out.extend(commits.iter().map(|c| (c.id.clone(), c.parents.clone())));
    out
}

/// The commits that the one checked out contains, itself included. Newer ones come first in
/// `commits`, so one pass finds them.
fn contained(commits: &[GraphCommit]) -> HashSet<String> {
    let mut out = HashSet::new();
    for c in commits {
        let head = c.refs.iter().any(|r| {
            matches!(
                r.kind,
                RefKind::Local { current: true } | RefKind::DetachedHead
            )
        });
        if head {
            out.insert(c.id.clone());
        }
        if out.contains(&c.id) {
            out.extend(c.parents.iter().cloned());
        }
    }
    out
}

/// Why the last branch switch or reset of `project` failed, with a button to dismiss it.
pub(super) fn switch_error_note(
    project: ProjectId,
    place: &'static str,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let error = AppModel::global(cx).read(cx).switch_error(project)?;
    Some(
        div()
            .text_xs()
            .text_color(cx.theme().red)
            .child(error)
            .child(
                div().flex().child(
                    Button::new(SharedString::from(format!(
                        "switch-error-{place}-{project}"
                    )))
                    .ghost()
                    .xsmall()
                    .label("Dismiss")
                    .on_click(|_, _, cx| {
                        AppModel::global(cx).update(cx, |m, cx| m.dismiss_switch_error(cx))
                    }),
                ),
            ),
    )
}

/// Task branches are Halyard's own; nobody works on one directly.
fn is_task_branch(name: &str) -> bool {
    name.starts_with("halyard/")
}

/// The branches of a commit that can be checked out. A remote branch counts only without a
/// local one of its name: that one may be at another commit.
fn checkouts(refs: &[RefLabel], commits: &[GraphCommit]) -> Vec<(String, SwitchTo)> {
    let has_local = |name: &str| {
        commits
            .iter()
            .flat_map(|c| &c.refs)
            .any(|r| matches!(r.kind, RefKind::Local { .. }) && r.name == name)
    };
    refs.iter()
        .filter_map(|r| {
            let (name, to) = match r.kind {
                RefKind::Local { current: false } => {
                    (r.name.as_str(), SwitchTo::Local(r.name.clone()))
                }
                RefKind::Remote => {
                    let (_, name) = r.name.split_once('/')?;
                    (name, SwitchTo::Remote(r.name.clone()))
                }
                _ => return None,
            };
            if is_task_branch(name) || (r.kind == RefKind::Remote && has_local(name)) {
                return None;
            }
            Some((r.name.clone(), to))
        })
        .collect()
}

/// The branches of a commit that can be deleted: not the one checked out, nor its remote one, nor
/// those of tasks. A local one knows its remote one, wherever that is; `prefer` is the remote to
/// take when several have it.
fn deletable(
    refs: &[RefLabel],
    commits: &[GraphCommit],
    prefer: Option<&str>,
) -> Vec<crate::branch_dialog::Target> {
    let all = || commits.iter().flat_map(|c| &c.refs);
    let target = |name: &str, local, remote| crate::branch_dialog::Target {
        name: name.to_string(),
        local,
        remote,
    };
    let found = refs.iter().filter_map(|r| match r.kind {
        RefKind::Local { current: false } => {
            let remotes: Vec<&str> = all()
                .filter(|o| o.kind == RefKind::Remote)
                .filter_map(|o| o.name.split_once('/'))
                .filter(|(_, n)| *n == r.name)
                .map(|(remote, _)| remote)
                .collect();
            let remote = remotes.iter().find(|o| Some(**o) == prefer);
            let remote = remote.or(remotes.first()).map(|o| o.to_string());
            Some(target(&r.name, true, remote))
        }
        RefKind::Remote => {
            let (remote, name) = r.name.split_once('/')?;
            let is = |o: &&RefLabel| matches!(o.kind, RefKind::Local { .. }) && o.name == name;
            let here = refs.iter().any(|o| is(&o));
            let current = all().any(|o| o.kind == RefKind::Local { current: true } && is(&o));
            // On the same commit as its local one it is that one's checkbox.
            (!here && !current).then(|| target(name, false, Some(remote.to_string())))
        }
        _ => None,
    });
    found.filter(|t| !is_task_branch(&t.name)).collect()
}

/// The labels of a commit, each with the remote branches of the same name that are there too: a
/// branch and its `origin/` one are shown as one.
fn with_remotes(refs: &[RefLabel]) -> Vec<(RefLabel, Vec<String>)> {
    let local = |r: &RefLabel| matches!(r.kind, RefKind::Local { .. });
    let of = |remote: &RefLabel, name: &str| {
        remote.kind == RefKind::Remote
            && remote.name.split_once('/').is_some_and(|(_, n)| n == name)
    };
    refs.iter()
        .filter(|r| !refs.iter().any(|l| local(l) && of(r, &l.name)))
        .map(|r| {
            let remotes = refs.iter().filter(|o| local(r) && of(o, &r.name));
            (r.clone(), remotes.map(|o| o.name.clone()).collect())
        })
        .collect()
}

/// What a click that adds to the selection makes of it. `keep` is the commit that stays when two
/// are selected already; `row` is a commit's place in the list, where older ones are further down.
fn add_to_selection(
    selected: Option<&HistoryRev>,
    keep: Option<&str>,
    clicked: &str,
    row: impl Fn(&str) -> Option<usize>,
) -> HistoryRev {
    let other = match selected {
        Some(HistoryRev::Commit(id)) if id != clicked => id,
        Some(HistoryRev::Compare { base, to }) => {
            // A click on one of the two takes it out.
            if clicked == base {
                return HistoryRev::Commit(to.clone());
            }
            if clicked == to {
                return HistoryRev::Commit(base.clone());
            }
            if keep == Some(to) { to } else { base }
        }
        _ => return HistoryRev::Commit(clicked.into()),
    };
    // One that is not listed is older than all that are.
    let place = |id: &str| row(id).unwrap_or(usize::MAX);
    let (base, to) = if place(other) > place(clicked) {
        (other.as_str(), clicked)
    } else {
        (clicked, other.as_str())
    };
    HistoryRev::Compare {
        base: base.into(),
        to: to.into(),
    }
}

/// (modified incl. renamed/type changes, added incl. untracked, deleted).
fn wip_counts(files: &[FileChange]) -> (usize, usize, usize) {
    let mut m = (0, 0, 0);
    for f in files {
        match f.status {
            'A' | '?' => m.1 += 1,
            'D' => m.2 += 1,
            _ => m.0 += 1,
        }
    }
    m
}

fn fingerprint(commits: &[GraphCommit], wip: &[FileChange]) -> u64 {
    let mut h = DefaultHasher::new();
    for c in commits {
        c.id.hash(&mut h);
        for r in &c.refs {
            r.name.hash(&mut h);
            // A switch between two branches changes no name.
            matches!(r.kind, RefKind::Local { current: true }).hash(&mut h);
        }
    }
    for f in wip {
        (&f.path, f.status, f.added, f.removed).hash(&mut h);
    }
    h.finish()
}

enum Load {
    Loading,
    Error(String),
    Ready,
}

/// The field for the name of a branch to create, at the left of its commit's row.
struct NewBranch {
    commit: String,
    name: Entity<InputState>,
    /// Being created.
    busy: bool,
    /// The last try failed; the bar above the table says why.
    failed: bool,
}

pub struct HistoryPanel {
    model: Entity<AppModel>,
    /// The repository shown.
    project: ProjectId,
    /// Set for a workspace's one Graph tab, which switches between its repositories.
    workspace: Option<WorkspaceId>,
    focus_handle: FocusHandle,
    scroll: UniformListScrollHandle,
    load: Load,
    commits: Vec<GraphCommit>,
    /// The commits of the branch checked out, among `commits`.
    contained: HashSet<String>,
    wip: Vec<FileChange>,
    /// Layout of `with_wip(commits, !wip.is_empty())`.
    rows: Vec<Row>,
    fingerprint: Option<u64>,
    fetch: FetchInfo,
    generation: u64,
    _load: Option<Task<()>>,
    /// In the center tabs. A Graph docked at a side is not "what the middle shows", so it
    /// does not report its view (the workspace keeps this current).
    in_center: bool,
    /// The commit selected before a second one was added to compare them.
    first: Option<String>,
    new_branch: Option<NewBranch>,
    _poll: Task<()>,
}

impl HistoryPanel {
    /// Whose tab this is: the workspace's, or the project's.
    pub fn scope(&self) -> Scope {
        match self.workspace {
            Some(w) => w.into(),
            None => self.project.into(),
        }
    }

    /// The target whose tab this is. A workspace's stays the same when it switches
    /// repositories, so what highlights it does not depend on the one shown.
    pub fn target(&self) -> OpenTarget {
        match self.workspace {
            Some(workspace) => OpenTarget::WorkspaceHistory { workspace },
            None => OpenTarget::History {
                project: self.project,
            },
        }
    }

    fn view(&self) -> CenterView {
        CenterView::Target(self.target())
    }

    /// Whether the panel sits in the center; leaving it withdraws its view. True when it
    /// just moved into the center (its view is reported by the caller then).
    pub fn set_in_center(&mut self, in_center: bool, cx: &mut Context<Self>) -> bool {
        if self.in_center == in_center {
            return false;
        }
        self.in_center = in_center;
        if !in_center {
            AppModel::report_view(self.view(), false, cx);
        }
        in_center
    }

    /// Show another repository's history.
    pub fn set_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        self.show(self.workspace, project, cx);
    }

    /// Show `project` as the tab of `workspace`, or of the project itself: a Graph docked at
    /// a side follows the selection from one scope to another.
    pub fn show(
        &mut self,
        workspace: Option<WorkspaceId>,
        project: ProjectId,
        cx: &mut Context<Self>,
    ) {
        if self.workspace == workspace && self.project == project {
            return;
        }
        let (view, repository) = (self.view(), self.project);
        self.workspace = workspace;
        self.project = project;
        // A workspace's tab stays the same view when only the repository changes.
        if self.in_center && view != self.view() {
            AppModel::report_view(view, false, cx);
        }
        if repository == project {
            cx.notify();
            return;
        }
        self.first = None;
        self.new_branch = None;
        self.load = Load::Loading;
        self.commits.clear();
        self.contained.clear();
        self.wip.clear();
        self.rows.clear();
        self.fingerprint = None;
        self.fetch = FetchInfo::default();
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.reload(cx);
        cx.notify();
    }

    /// With `workspace`, the workspace's Graph, showing `project` or, when it is not (or no
    /// longer) one of them, the workspace's first.
    pub fn new(
        project: ProjectId,
        workspace: Option<WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = AppModel::global(cx);
        let project = workspace
            .and_then(|w| repository_shown(project, &model.read(cx).scope_projects(w.into())))
            .unwrap_or(project);
        cx.observe(&Avatars::global(cx), |_, _, cx| cx.notify())
            .detach();
        cx.observe(&Fetcher::global(cx), |_, _, cx| cx.notify())
            .detach();
        cx.subscribe_in(
            &model,
            window,
            |this, _, ev: &ModelEvent, window, cx| match ev {
                ModelEvent::SelectionChanged => {
                    // Two were clicked here: the list must not jump to one of them.
                    let two = matches!(
                        this.model.read(cx).selected_commit(),
                        Some(s) if matches!(s.rev, HistoryRev::Compare { .. })
                    );
                    if let Some(ix) = this.selected_index(cx).filter(|_| !two) {
                        this.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
                    }
                    cx.notify();
                }
                ModelEvent::RepoChanged(p) if *p == this.project => this.reload(cx),
                ModelEvent::ProjectsChanged | ModelEvent::ProjectRemoved(_) => {
                    this.follow_workspace(cx)
                }
                ModelEvent::BranchSwitch => {
                    this.branch_created(window, cx);
                    cx.notify();
                }
                ModelEvent::GraphColumnsChanged => cx.notify(),
                _ => {}
            },
        )
        .detach();
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                if this.update(cx, |this, cx| this.reload(cx)).is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            in_center: true,
            first: None,
            new_branch: None,
            model,
            project,
            workspace,
            focus_handle: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            load: Load::Loading,
            commits: Vec::new(),
            contained: HashSet::new(),
            wip: Vec::new(),
            rows: Vec::new(),
            fingerprint: None,
            fetch: FetchInfo::default(),
            generation: 0,
            _load: None,
            _poll: poll,
        };
        this.reload(cx);
        this
    }

    /// The shown repository may have left the workspace.
    fn follow_workspace(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace else {
            return;
        };
        let projects = self.model.read(cx).scope_projects(workspace.into());
        if let Some(project) = repository_shown(self.project, &projects) {
            self.set_project(project, cx);
            // Nor does the Inspector keep a commit of one that left.
            self.model.update(cx, |m, cx| {
                if m.selected_commit()
                    .is_some_and(|s| !projects.contains(&s.project))
                {
                    m.select_commit(None, cx);
                }
            });
        }
        // The switcher lists them.
        cx.notify();
    }

    /// The switcher's click: show `project` here and make it the selected one.
    fn choose(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        self.set_project(project, cx);
        self.model
            .update(cx, |m, cx| m.show_repository(project, cx));
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let Some(root) = self.model.read(cx).project_root(self.project) else {
            self.load = Load::Error("project not found".into());
            cx.notify();
            return;
        };
        self._load = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(&root).map_err(|e| e.to_string())?;
                    let commits = repo.graph_log(MAX_COMMITS).map_err(|e| e.to_string())?;
                    let wip = repo.working_changes().map_err(|e| e.to_string())?;
                    let fetch = repo.fetch_info().map_err(|e| e.to_string())?;
                    Ok::<_, String>((commits, wip, fetch))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match res {
                    Err(e) => this.load = Load::Error(e),
                    Ok((commits, wip, fetch)) => {
                        this.fetch = fetch;
                        let fp = fingerprint(&commits, &wip);
                        if this.fingerprint != Some(fp) || !matches!(this.load, Load::Ready) {
                            let list = with_wip(&commits, !wip.is_empty());
                            this.rows = graph::layout(
                                list.iter().map(|(id, p)| (id.as_str(), p.as_slice())),
                            );
                            this.contained = contained(&commits);
                            this.commits = commits;
                            this.wip = wip;
                            this.fingerprint = Some(fp);
                        }
                        this.load = Load::Ready;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn wip_offset(&self) -> usize {
        usize::from(!self.wip.is_empty())
    }

    fn rev_at(&self, ix: usize) -> Option<HistoryRev> {
        let off = self.wip_offset();
        if off == 1 && ix == 0 {
            Some(HistoryRev::Wip)
        } else {
            self.commits
                .get(ix - off)
                .map(|c| HistoryRev::Commit(c.id.clone()))
        }
    }

    fn selected_rev<'a>(&self, cx: &'a App) -> Option<&'a HistoryRev> {
        let sel = self.model.read(cx).selected_commit()?;
        (sel.project == self.project).then_some(&sel.rev)
    }

    /// The selected row, of two commits the newer one; and the row of the other.
    fn selected_rows(&self, cx: &App) -> (Option<usize>, Option<usize>) {
        let off = self.wip_offset();
        let row = |id: &str| Some(self.commits.iter().position(|c| c.id == id)? + off);
        match self.selected_rev(cx) {
            None => (None, None),
            Some(HistoryRev::Wip) => ((off == 1).then_some(0), None),
            Some(HistoryRev::Commit(id)) => (row(id), None),
            Some(HistoryRev::Compare { base, to }) => (row(to), row(base)),
        }
    }

    fn selected_index(&self, cx: &App) -> Option<usize> {
        self.selected_rows(cx).0
    }

    /// Compare the commit `id` with the selected one, or take it out of the two selected.
    fn add(&mut self, id: &str, cx: &mut Context<Self>) {
        let rev = {
            let row = |id: &str| self.commits.iter().position(|c| c.id == id);
            add_to_selection(self.selected_rev(cx), self.first.as_deref(), id, row)
        };
        if let Some(HistoryRev::Commit(first)) = self.selected_rev(cx) {
            self.first = Some(first.clone());
        }
        let project = self.project;
        self.model.update(cx, |m, cx| {
            m.show_commit(CommitSelection { project, rev }, cx)
        });
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(rev) = self.rev_at(ix) else { return };
        let project = self.project;
        self.model.update(cx, |m, cx| {
            m.show_commit(CommitSelection { project, rev }, cx)
        });
    }

    /// "Create branch here": ask for the name in the commit's row.
    fn ask_new_branch(&mut self, commit: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Enter branch name"));
        cx.subscribe_in(&name, window, |this, name, ev: &InputEvent, window, cx| {
            // One that was opened before.
            if this.new_branch.as_ref().is_none_or(|n| n.name != *name) {
                return;
            }
            match ev {
                InputEvent::PressEnter { .. } => this.create_branch(window, cx),
                // A click elsewhere cancels, but not a look into another app.
                InputEvent::Blur if window.is_window_active() => this.close_new_branch(cx),
                _ => {}
            }
        })
        .detach();
        self.new_branch = Some(NewBranch {
            commit,
            name: name.clone(),
            busy: false,
            failed: false,
        });
        cx.notify();
        // At once: the menu gives the focus back as it closes, unless it has moved on by then.
        window.focus(&name.focus_handle(cx), cx);
    }

    fn create_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = &mut self.new_branch else {
            return;
        };
        let name = new.name.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.close_new_branch(cx);
            return window.focus(&self.focus_handle, cx);
        }
        if new.busy || self.model.read(cx).switching().is_some() {
            return;
        }
        new.busy = true;
        let commit = new.commit.clone();
        let project = self.project;
        self.model.update(cx, |m, cx| {
            m.switch_branch(project, SwitchTo::NewAt { name, commit }, cx)
        });
    }

    /// After a switch: close the field if that created its branch, else leave it for another try.
    fn branch_created(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(new) = self.new_branch.as_mut().filter(|n| n.busy) else {
            return;
        };
        if model.switching().is_some() {
            return;
        }
        new.busy = false;
        new.failed = model.switch_error(self.project).is_some();
        if !new.failed {
            self.new_branch = None;
            window.focus(&self.focus_handle, cx);
        }
    }

    fn close_new_branch(&mut self, cx: &mut Context<Self>) {
        if self.new_branch.as_ref().is_some_and(|n| n.busy) {
            return;
        }
        if self.new_branch.take().is_some_and(|n| n.failed) {
            self.model.update(cx, |m, cx| m.dismiss_switch_error(cx));
        }
        cx.notify();
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        // The arrow keys belong to the field while it is open.
        if self.new_branch.is_some() {
            return;
        }
        let count = self.rows.len();
        if count == 0 {
            return;
        }
        let cur = self.selected_index(cx);
        let next = match ev.keystroke.key.as_str() {
            "down" => cur.map_or(0, |i| (i + 1).min(count - 1)),
            "up" => cur.map_or(0, |i| i.saturating_sub(1)),
            _ => return,
        };
        self.select(next, cx);
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.stop_propagation();
    }
}

impl gpui_kit::base::dock::Panel for HistoryPanel {
    fn panel_name(&self) -> &'static str {
        "history"
    }

    fn dump(&self, _: &gpui_kit::gpui::App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::GraphInfo {
                project: self.project,
                workspace: self.workspace,
            },
        )
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if active && !self.in_center {
            return;
        }
        AppModel::report_view(self.view(), active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(self.view(), false, cx);
    }
}

impl Panel for HistoryPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            self.tab_label(cx).unwrap_or_default(),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for HistoryPanel {}

impl Focusable for HistoryPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn graph_width(rows: &[Row]) -> f32 {
    let w = rows.iter().map(|r| r.width).max().unwrap_or(1);
    w.min(MAX_LANES) as f32 * LANE_W + 8.
}

fn lane_x(col: usize) -> f32 {
    col as f32 * LANE_W + LANE_W / 2. + 4.
}

/// A piece of the line from a commit's labels to its dot, in the middle of the row: faded, unless
/// it is the commit checked out.
fn ref_line(color: Hsla, checked_out: bool) -> Div {
    let (h, color) = match checked_out {
        true => (2., color),
        false => (1., color.opacity(REF_TINT)),
    };
    div()
        .absolute()
        .left_0()
        .top(zpx((ROW_H - h) / 2.))
        .h(zpx(h))
        .bg(color)
}

/// A branch or tag of a commit, on the color of its branch line.
#[derive(Clone)]
struct RefPill {
    label: RefLabel,
    /// The remote branches it stands for besides a local one.
    remotes: Vec<String>,
    /// The task of a task branch, and what the pill says instead of the branch's name.
    task: Option<(TaskId, String)>,
    /// What a double-click checks out.
    to: Option<SwitchTo>,
    color: Hsla,
    project: ProjectId,
}

impl RefPill {
    fn render(self, id: impl Into<ElementId>, theme: &Theme) -> Stateful<Div> {
        let project = self.project;
        let current = matches!(
            self.label.kind,
            RefKind::Local { current: true } | RefKind::DetachedHead
        );
        let text = match (&self.task, &self.label.kind) {
            (Some((_, title)), _) => title.clone(),
            (None, RefKind::DetachedHead) => "HEAD".into(),
            // The cloud says that it is there; another remote keeps its name.
            (None, RefKind::Remote) => {
                let name = &self.label.name;
                name.strip_prefix("origin/").unwrap_or(name).to_string()
            }
            (None, _) => self.label.name.clone(),
        };
        let is_local = matches!(self.label.kind, RefKind::Local { .. });
        let on_remote = self.label.kind == RefKind::Remote || !self.remotes.is_empty();
        let names: Vec<&str> = std::iter::once(&self.label.name)
            .chain(&self.remotes)
            .map(String::as_str)
            .collect();
        let names = SharedString::from(names.join(", "));
        let icon = |i: IconName| Icon::new(i).xsmall().flex_none();
        div()
            .id(id)
            .tooltip(move |window, cx| Tooltip::new(names.clone()).build(window, cx))
            .flex()
            .items_center()
            .gap_1()
            .h(zpx(20.))
            .px(zpx(6.))
            .min_w_0()
            .rounded_md()
            .text_xs()
            .overflow_hidden()
            .whitespace_nowrap()
            // What is checked out stands out: the full color.
            .map(|d| match current {
                true => d.bg(self.color).text_color(theme.background),
                false => d
                    .bg(self.color.opacity(REF_TINT))
                    .text_color(theme.foreground),
            })
            .map(|d| match self.label.kind {
                RefKind::Local { current: true } => {
                    d.child(Icon::new(IconName::Check).xsmall().flex_none())
                }
                RefKind::Tag => d.child("\u{25c6}"),
                _ => d,
            })
            .child(div().min_w_0().truncate().child(text))
            // Where the branch is, as in GitKraken. A task's branch is always here.
            .when(is_local && self.task.is_none(), |d| {
                d.child(icon(IconName::Laptop))
            })
            .when(on_remote, |d| d.child(icon(IconName::Cloud)))
            .map(|d| match (self.task, self.to) {
                (Some((task, _)), _) => d.cursor_pointer().on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    AppModel::global(cx).update(cx, |m, cx| m.select_task(Some(task), cx));
                }),
                // Double-click checks the branch out, as in GitKraken.
                (None, Some(to)) => d.on_click(move |ev: &ClickEvent, _, cx| {
                    if ev.click_count() == 2 {
                        let to = to.clone();
                        AppModel::global(cx).update(cx, |m, cx| m.switch_branch(project, to, cx));
                    }
                }),
                (None, None) => d,
            })
    }
}

/// "+2" after a commit's first branch or tag; hovering lists the others with their full names.
fn more_refs(commit: &str, more: Vec<RefPill>, color: Hsla, theme: &Theme) -> impl IntoElement {
    let count = div()
        .flex()
        .items_center()
        .h(zpx(20.))
        .px(zpx(4.))
        .rounded_md()
        .text_xs()
        .text_color(theme.foreground)
        .bg(color.opacity(REF_TINT))
        .child(format!("+{}", more.len()));
    HoverCard::new(SharedString::from(format!("refs-{commit}")))
        .anchor(Anchor::TopLeft)
        .open_delay(Duration::from_millis(150))
        .close_delay(Duration::from_millis(200))
        .trigger_style(StyleRefinement::default().flex_none())
        .trigger(count)
        .p(zpx(6.))
        .content(move |_, _, cx| {
            let theme = cx.theme().clone();
            div()
                .id("more-refs")
                .max_h(zpx(320.))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_start()
                .gap_1()
                .children(
                    more.iter()
                        .enumerate()
                        .map(|(i, r)| r.clone().render(("more-ref", i), &theme).flex_none()),
                )
        })
}

/// Who made a commit: the agent's letter as on the Board, or the person's picture, else
/// their initials.
pub(super) fn avatar(
    author: &str,
    email: &str,
    agent: Option<&str>,
    size: f32,
    theme: &Theme,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let person = person_key(author, email);
    let (text, fill) = match agent {
        Some(agent) => (
            initials(agent).chars().take(1).collect(),
            agent_color(agent, theme),
        ),
        None => (initials(author), person_color(&person, theme)),
    };
    let picture = (agent.is_none() && Avatars::enabled(cx))
        .then(|| Avatars::global(cx).update(cx, |a, cx| a.get(&person, cx)))
        .flatten();
    let fg = theme.background;
    let letters = move || {
        div()
            .size_full()
            .rounded_full()
            .bg(fill)
            .flex()
            .items_center()
            .justify_center()
            .text_size(zpx(size * 0.45))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(fg)
            .child(text.clone())
            .into_any_element()
    };
    div().flex_none().size(zpx(size)).child(match picture {
        Some(picture) => img(picture)
            .size_full()
            .rounded_full()
            // One that can't be read.
            .with_fallback(letters)
            .into_any_element(),
        None => letters(),
    })
}

/// Paint one row's edges.
fn paint_edges(
    up: Vec<(usize, usize, Hsla)>,
    down: Vec<(usize, usize, Hsla)>,
    down_alpha: f32,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let ox = bounds.origin.x;
            let top = bounds.origin.y;
            let mid = top + bounds.size.height / 2.;
            let bottom = top + bounds.size.height;
            // From a lane at the row's edge to the dot's column at its middle. A bend leaves
            // the dot sideways and rounds off into the lane.
            let mut stroke = |lane: usize, edge: Pixels, dot: usize, color: Hsla| {
                let mut b = PathBuilder::stroke(zpx(2.));
                let p0 = point(ox + zpx(lane_x(dot)), mid);
                let p1 = point(ox + zpx(lane_x(lane)), edge);
                b.move_to(p0);
                if lane == dot {
                    b.line_to(p1);
                } else {
                    let (dx, dy) = (p1.x - p0.x, p1.y - p0.y);
                    b.cubic_bezier_to(
                        p1,
                        point(p0.x + dx * 0.6, p0.y + dy * 0.25),
                        point(p1.x, p0.y + dy * 0.3),
                    );
                }
                if let Ok(path) = b.build() {
                    window.paint_path(path, color);
                }
            };
            // Bends first, so that the straight lines stay whole where they cross.
            for bend in [true, false] {
                for (from, to, color) in up.iter().filter(|e| (e.0 != e.1) == bend) {
                    stroke(*from, top, *to, *color);
                }
                for (from, to, color) in down.iter().filter(|e| (e.0 != e.1) == bend) {
                    stroke(*to, bottom, *from, color.opacity(down_alpha));
                }
            }
        },
    )
    .absolute()
    .size_full()
}

impl Render for HistoryPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root = div()
            .id("history")
            .size_full()
            .bg(theme.background)
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)))
            // Before anything that may be all there is to show, so one can always switch away.
            .children(self.switcher(&theme, cx));

        let status = match &self.load {
            Load::Loading => Some(("Loading graph\u{2026}", theme.muted_foreground)),
            Load::Error(e) => {
                return root.child(div().p_4().text_sm().text_color(theme.red).child(e.clone()));
            }
            Load::Ready if self.rows.is_empty() => Some(("No commits yet", theme.muted_foreground)),
            Load::Ready => None,
        };
        let reset = self.commits.iter().find_map(|c| {
            let current = |r: &&RefLabel| r.kind == RefKind::Local { current: true };
            let branch = c.refs.iter().find(current)?;
            self.model
                .read(cx)
                .last_reset(self.project, &branch.name, &c.id)
        });
        let root = root.children(crate::fetch::bar(self.project, &self.fetch, reset, cx));
        if let Some((text, color)) = status {
            return root.child(div().p_4().text_sm().text_color(color).child(text));
        }

        let gw = graph_width(&self.rows);
        let cols = self.model.read(cx).graph_columns().clone();
        let mut head = div()
            .id("history-head")
            .flex()
            .flex_none()
            .items_center()
            .h(zpx(24.))
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground);
        let mut right_of_message = false;
        for col in cols.visible() {
            if col == Column::Message {
                right_of_message = true;
                head = head.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(zpx(6.))
                        .truncate()
                        .child(col.title()),
                );
                continue;
            }
            // The edge to drag: right of the column, or left of it after the message.
            let border = theme.border;
            let handle = div()
                .id(SharedString::from(format!("resize-{}", col.title())))
                .absolute()
                .top_0()
                .h_full()
                .w(zpx(7.))
                .when(right_of_message, |d| d.left(zpx(-3.)))
                .when(!right_of_message, |d| d.right(zpx(-3.)))
                .cursor_col_resize()
                .flex()
                .justify_center()
                .child(div().w(px(1.)).h_full().bg(border))
                .on_drag(ColumnDrag(col), |_, _, _, cx| cx.new(|_| DragGhost))
                .on_click(|_, _, cx| cx.stop_propagation());
            head = head.child(
                div()
                    .relative()
                    .flex_none()
                    .w(zpx(cols.width(col, gw)))
                    .h_full()
                    .flex()
                    .items_center()
                    .px(zpx(6.))
                    .child(div().truncate().child(col.title()))
                    .child(handle),
            );
        }
        let menu_cols = cols.clone();
        let head = head.context_menu(move |mut menu, _, cx| {
            let pictures = Avatars::enabled(cx);
            menu = menu.label("Columns");
            for col in Column::ALL {
                let cols = menu_cols.clone();
                menu = menu.item(
                    PopupMenuItem::new(col.label())
                        .checked(cols.shown(col))
                        .disabled(col == Column::Message)
                        .on_click(move |_, _, cx| {
                            let mut c = cols.clone();
                            c.toggle(col);
                            AppModel::global(cx).update(cx, |m, cx| m.set_graph_columns(c, cx));
                        }),
                );
            }
            let cols = menu_cols.clone();
            menu.separator()
                .item(
                    PopupMenuItem::new("Reset column widths").on_click(move |_, _, cx| {
                        let mut c = cols.clone();
                        c.reset_widths();
                        AppModel::global(cx).update(cx, |m, cx| m.set_graph_columns(c, cx));
                    }),
                )
                .item(
                    PopupMenuItem::new("Pictures from gravatar.com")
                        .checked(pictures)
                        .on_click(move |_, _, cx| {
                            Avatars::global(cx).update(cx, |a, cx| a.set_enabled(!pictures, cx))
                        }),
                )
        });

        let list = uniform_list(
            "history-rows",
            self.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let theme = cx.theme().clone();
                let selected = this.selected_rows(cx);
                // The one another commit can be compared with, from its menu.
                let single = match this.selected_rev(cx) {
                    Some(HistoryRev::Commit(id)) => Some(id.clone()),
                    _ => None,
                };
                let off = this.wip_offset();
                let project = this.project;
                range
                    .map(|ix| {
                        let row = this.rows[ix].clone();
                        let is_wip = off == 1 && ix == 0;
                        let commit = (!is_wip).then(|| this.commits[ix - off].clone());
                        let color = lane_color(row.color, &theme);
                        let model = this.model.read(cx);
                        let task_commit = commit
                            .as_ref()
                            .and_then(|c| model.task_for_commit_subject(project, &c.subject))
                            .map(|t| t.agent.clone());

                        // Ref pills.
                        let cols = this.model.read(cx).graph_columns().clone();
                        let mut pills = div()
                            .w(zpx(cols.width(Column::Refs, gw)))
                            .h_full()
                            .flex_none()
                            .overflow_hidden()
                            .pl(zpx(6.))
                            .flex()
                            .items_center()
                            .gap_1();
                        let refs: &[RefLabel] = commit.as_ref().map_or(&[], |c| &c.refs);
                        let targets = checkouts(refs, &this.commits);
                        let checked_out = refs.iter().any(|r| {
                            matches!(
                                r.kind,
                                RefKind::Local { current: true } | RefKind::DetachedHead
                            )
                        });
                        let tag_remote = this.fetch.tag_remote.clone();
                        let current = this
                            .commits
                            .iter()
                            .flat_map(|c| &c.refs)
                            .find(|r| r.kind == RefKind::Local { current: true })
                            .map(|r| r.name.clone());
                        let pill = |(r, remotes): &(RefLabel, Vec<String>)| RefPill {
                            label: r.clone(),
                            remotes: remotes.clone(),
                            task: matches!(r.kind, RefKind::Local { .. })
                                .then(|| model.task_for_branch(project, &r.name))
                                .flatten()
                                .map(|t| (t.id, format!("{} \u{b7} {}", t.agent, t.title))),
                            to: targets
                                .iter()
                                .find(|(n, _)| *n == r.name)
                                .map(|(_, to)| to.clone()),
                            color,
                            project,
                        };
                        if let Some((first, more)) = with_remotes(refs).split_first() {
                            pills = pills.child(pill(first).render(("ref", ix), &theme));
                            if let Some(c) = commit.as_ref().filter(|_| !more.is_empty()) {
                                let more: Vec<RefPill> = more.iter().map(pill).collect();
                                pills = pills.child(more_refs(&c.id, more, color, &theme));
                            }
                            // From the last label on; the Graph column goes on to the dot.
                            pills = pills.child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .h_full()
                                    .min_w(zpx(10.))
                                    .ml(zpx(-4.))
                                    .child(ref_line(color, checked_out).w_full()),
                            );
                        }

                        // Graph column.
                        let conv = |edges: &[graph::Edge]| {
                            edges
                                .iter()
                                .map(|e| (e.from, e.to, lane_color(e.color, &theme)))
                                .collect::<Vec<_>>()
                        };
                        let merge = commit.as_ref().is_some_and(|c| c.parents.len() > 1);
                        let mut graph_col = div()
                            .relative()
                            .flex_none()
                            .w(zpx(cols.width(Column::Graph, gw)))
                            .h_full()
                            .overflow_hidden()
                            // Below the lanes it crosses.
                            .when(!refs.is_empty(), |d| {
                                d.child(ref_line(color, checked_out).w(zpx(lane_x(row.col))))
                            })
                            .child(paint_edges(
                                conv(&row.up),
                                conv(&row.down),
                                if is_wip { 0.5 } else { 1. },
                            ));
                        // The dots tell the branch only; who made a commit is before its message.
                        let circle = |size: f32| {
                            div()
                                .absolute()
                                .left(zpx(lane_x(row.col) - size / 2.))
                                .top(zpx((ROW_H - size) / 2.))
                                .size(zpx(size))
                                .rounded_full()
                        };
                        graph_col = if is_wip {
                            graph_col
                                .child(circle(14.).border_2().border_color(theme.muted_foreground))
                        } else {
                            graph_col
                                .child(circle(if merge { 8. } else { 12. }).bg(color))
                                .when(checked_out, |d| {
                                    d.child(
                                        circle(18.).border_2().border_color(theme.muted_foreground),
                                    )
                                })
                        };

                        // Message column.
                        let msg = if is_wip {
                            let (m, a, d) = wip_counts(&this.wip);
                            let part = |glyph: &str, n: usize, ch: char| {
                                div()
                                    .text_color(status_color(ch, &theme))
                                    .child(format!("{glyph} {n}"))
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                // In line with the messages below.
                                .child(div().flex_none().size(zpx(AVATAR)))
                                .child(
                                    div()
                                        .italic()
                                        .text_color(theme.muted_foreground)
                                        .child("// WIP"),
                                )
                                .when(m > 0, |e| e.child(part("\u{270e}", m, 'M')))
                                .when(a > 0, |e| e.child(part("+", a, 'A')))
                                .when(d > 0, |e| e.child(part("\u{2212}", d, 'D')))
                        } else {
                            let c = commit.as_ref().expect("commit row");
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .w_full()
                                .child(avatar(
                                    &c.author,
                                    &c.email,
                                    task_commit.as_deref(),
                                    AVATAR,
                                    &theme,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(theme.foreground)
                                        .child(c.subject.clone()),
                                )
                        };
                        // Author, date and SHA: their own columns (empty on the WIP row).
                        let cell = |col: Column, text: String, mono: bool| {
                            div()
                                .flex_none()
                                .w(zpx(cols.width(col, gw)))
                                .px(zpx(6.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .when(mono, |d| d.font_family(theme.mono_font_family.clone()))
                                .child(text)
                        };
                        let author = commit
                            .as_ref()
                            .map(|c| c.author.clone())
                            .unwrap_or_default();
                        let date = commit
                            .as_ref()
                            .map(|c| relative_time(&c.date))
                            .unwrap_or_default();
                        let sha = commit.as_ref().map(|c| c.short.clone()).unwrap_or_default();
                        let mut message = Some(div().flex_1().min_w_0().px(zpx(6.)).child(msg));
                        let (mut pills, mut graph_col) = (Some(pills), Some(graph_col));
                        let cells: Vec<gpui_kit::gpui::AnyElement> = cols
                            .visible()
                            .into_iter()
                            .filter_map(|col| match col {
                                Column::Refs => pills.take().map(|e| e.into_any_element()),
                                Column::Graph => graph_col.take().map(|e| e.into_any_element()),
                                Column::Message => message.take().map(|e| e.into_any_element()),
                                Column::Author => {
                                    Some(cell(col, author.clone(), false).into_any_element())
                                }
                                Column::Date => {
                                    Some(cell(col, date.clone(), false).into_any_element())
                                }
                                Column::Sha => {
                                    Some(cell(col, sha.clone(), true).into_any_element())
                                }
                            })
                            .collect();

                        let new = this.new_branch.as_ref();
                        let new = new.filter(|n| commit.as_ref().is_some_and(|c| c.id == n.commit));
                        // Over the row, so that a narrow or hidden column does not matter.
                        let name_field = new.map(|n| {
                            let shown = |c| if cols.shown(c) { cols.width(c, gw) } else { 0. };
                            let refs = shown(Column::Refs);
                            // The message stays readable, if that leaves enough room to type.
                            let free = NAME_W.min(refs + shown(Column::Graph)).max(NAME_MIN_W);
                            div()
                                .absolute()
                                .left(zpx(4.))
                                .top_0()
                                .h_full()
                                .w(zpx(refs.max(free) - 6.))
                                .flex()
                                .items_center()
                                .occlude()
                                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                                    if ev.keystroke.key == "escape" {
                                        this.close_new_branch(cx);
                                        window.focus(&this.focus_handle, cx);
                                        cx.stop_propagation();
                                    }
                                }))
                                .child(Input::new(&n.name).small().bg(theme.background))
                        });

                        let hover = theme.list_hover;
                        let is_selected = selected.0 == Some(ix) || selected.1 == Some(ix);
                        let line = div()
                            .id(("hrow", ix))
                            .flex()
                            .items_center()
                            .h(zpx(ROW_H))
                            .w_full()
                            .text_sm()
                            .cursor_pointer()
                            .when(is_selected, |e| e.bg(selection_bg(&theme)))
                            .when(!is_selected, |e| e.hover(move |s| s.bg(hover)))
                            .pr(zpx(6.))
                            .relative()
                            .children(cells)
                            .children(name_field)
                            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                let keys = ev.modifiers();
                                match this.rev_at(ix) {
                                    Some(HistoryRev::Commit(id))
                                        if keys.secondary(cx) || keys.shift =>
                                    {
                                        // The second click of a double click must not take
                                        // back what the first one did. Remote control
                                        // programs send clicks with a count of 0.
                                        if ev.click_count() <= 1 {
                                            this.add(&id, cx)
                                        }
                                    }
                                    _ => this.select(ix, cx),
                                }
                            }));
                        let Some(c) = commit else {
                            return line.into_any_element();
                        };
                        let reset = current.map(|branch| crate::reset::Target {
                            project,
                            branch,
                            commit: c.id.clone(),
                            short: c.short.clone(),
                        });
                        // Nothing comes after the commit the branch is on.
                        let is_head = checked_out;
                        // A commit the branch has already is no new base for it.
                        let can_rebase = !this.contained.contains(&c.id);
                        let tag = crate::tag_dialog::Target {
                            project,
                            commit: c.id.clone(),
                            short: c.short.clone(),
                            remote: tag_remote.clone(),
                        };
                        let tags: Vec<String> = c
                            .refs
                            .iter()
                            .filter(|r| r.kind == RefKind::Tag)
                            .map(|r| r.name.clone())
                            .collect();
                        let old_branches = deletable(&c.refs, &this.commits, tag_remote.as_deref());
                        let compare = single.clone().filter(|id| *id != c.id).map(|id| {
                            let name: String = id.chars().take(c.short.len()).collect();
                            (name, c.id.clone(), cx.entity().downgrade())
                        });
                        let about = (c.id, c.short, c.subject);
                        let graph = cx.entity().downgrade();
                        line.context_menu(move |mut menu, window, cx| {
                            let about = about.clone();
                            menu = menu.item(
                                PopupMenuItem::new("Explain")
                                    .icon(IconName::Sparkles)
                                    .on_click(move |_, window, cx| {
                                        crate::explain::open(project, about.clone(), window, cx)
                                    }),
                            );
                            if let Some((name, id, graph)) = compare.clone() {
                                menu = menu.item(
                                    PopupMenuItem::new(format!("Compare with {name}"))
                                        .icon(IconName::FileDiff)
                                        .on_click(move |_, _, cx| {
                                            let _ = graph.update(cx, |this, cx| this.add(&id, cx));
                                        }),
                                );
                            }
                            if !targets.is_empty() {
                                menu = menu.separator();
                            }
                            for (name, to) in &targets {
                                let to = to.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(format!("Check out {name}"))
                                        .icon(IconName::GitBranch)
                                        .on_click(move |_, _, cx| {
                                            let to = to.clone();
                                            AppModel::global(cx).update(cx, |m, cx| {
                                                m.switch_branch(project, to, cx)
                                            });
                                        }),
                                );
                            }
                            let (graph, commit) = (graph.clone(), tag.commit.clone());
                            menu = menu.separator().item(
                                PopupMenuItem::new("Create branch here")
                                    .icon(IconName::GitBranchPlus)
                                    .on_click(move |_, window, cx| {
                                        let commit = commit.clone();
                                        let _ = graph.update(cx, |this, cx| {
                                            this.ask_new_branch(commit, window, cx)
                                        });
                                    }),
                            );
                            menu = crate::branch_dialog::menu(menu, project, &old_branches);
                            menu = crate::tag_dialog::menu(menu, &tag, &tags);
                            if let Some(reset) = reset.clone() {
                                menu = menu.separator();
                                if can_rebase {
                                    let to = reset.clone();
                                    menu =
                                        menu.item(
                                            PopupMenuItem::new(format!(
                                                "Rebase {} onto this commit",
                                                to.branch
                                            ))
                                            .icon(IconName::GitPullRequestArrow)
                                            .on_click(move |_, window, cx| {
                                                crate::rebase::start(to.clone(), window, cx)
                                            }),
                                        );
                                }
                                if !is_head {
                                    let target = OpenTarget::Rebase {
                                        project,
                                        commit: reset.commit.clone(),
                                    };
                                    menu =
                                        menu.item(
                                            PopupMenuItem::new(format!(
                                                "Interactive rebase of {} onto this commit\u{2026}",
                                                reset.branch
                                            ))
                                            .icon(IconName::ListOrdered)
                                            .on_click(move |_, _, cx| {
                                                let target = target.clone();
                                                AppModel::global(cx)
                                                    .update(cx, |m, cx| m.open(target, cx));
                                            }),
                                        );
                                }
                                menu = menu.submenu_with_icon(
                                    Some(IconName::RotateCcw.into()),
                                    format!("Reset {} to this commit", reset.branch),
                                    window,
                                    cx,
                                    move |menu, _, _| crate::reset::menu(menu, &reset),
                                );
                            }
                            menu
                        })
                        .into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .w_full();

        // Dragging a header edge resizes its column; the table is the whole panel.
        root.on_drag_move(
            cx.listener(move |this, ev: &DragMoveEvent<ColumnDrag>, _, cx| {
                let col = ev.drag(cx).0;
                // Widths are kept as they are at 100 %.
                let zoom = crate::zoom::factor();
                let x = f32::from(ev.event.position.x - ev.bounds.left()) / zoom;
                let table = f32::from(ev.bounds.size.width) / zoom;
                let mut cols = this.model.read(cx).graph_columns().clone();
                cols.drag(col, x, table, gw);
                this.model.update(cx, |m, cx| m.set_graph_columns(cols, cx));
            }),
        )
        .children(switch_error_note(self.project, "graph", cx).map(|e| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .child(e)
        }))
        .child(head)
        .child(list)
    }
}

/// What a column-edge drag carries.
struct ColumnDrag(Column);

/// The drag needs a view to show under the pointer; the moving edge is enough.
pub(super) struct DragGhost;

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl HistoryPanel {
    fn tab_label(&self, _: &App) -> Option<SharedString> {
        Some("Graph".into())
    }

    /// A workspace's repositories, in its order, the shown one selected; they wrap to as
    /// many lines as they need.
    fn switcher(&self, theme: &Theme, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let workspace = self.workspace?;
        let model = self.model.read(cx);
        if !model.several(workspace.into()) {
            return None;
        }
        let repositories: Vec<(ProjectId, SharedString)> = model
            .scope_projects(workspace.into())
            .into_iter()
            .filter_map(|p| Some((p, model.project(p)?.name.clone().into())))
            .collect();
        let chips = repositories.into_iter().map(|(project, name)| {
            let active = project == self.project;
            let hover = theme.list_active.opacity(0.5);
            div()
                .id(SharedString::from(format!("graph-repo-{project}")))
                .role(Role::Button)
                .aria_label(name.clone())
                .aria_selected(active)
                .flex()
                .items_center()
                .gap_1p5()
                .max_w_full()
                .h(zpx(24.))
                .px(zpx(8.))
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .map(|d| match active {
                    true => d.bg(selection_bg(theme)).text_color(theme.foreground),
                    false => d
                        .text_color(theme.muted_foreground)
                        .hover(move |d| d.bg(hover)),
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.choose(project, cx);
                }))
                .child(crate::projects_view::avatar(&name, 16., true, cx))
                .child(div().min_w_0().truncate().child(name))
        });
        Some(
            div()
                .flex()
                .flex_none()
                .flex_wrap()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .children(chips),
        )
    }
}

/// The repository a workspace's Graph shows: `shown` while it is one of `projects`, else
/// the first of them.
fn repository_shown(shown: ProjectId, projects: &[ProjectId]) -> Option<ProjectId> {
    projects
        .contains(&shown)
        .then_some(shown)
        .or_else(|| projects.first().copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_graph_keeps_its_repository_until_that_one_leaves() {
        let [a, b, c] = [ProjectId::new(), ProjectId::new(), ProjectId::new()];
        assert_eq!(repository_shown(b, &[a, b, c]), Some(b));
        assert_eq!(repository_shown(b, &[c, a]), Some(c));
        assert_eq!(repository_shown(b, &[]), None);
    }

    #[test]
    fn a_second_commit_is_compared_with_the_first() {
        // Newest first, as in the list.
        let row = |id: &str| ["d", "c", "b", "a"].iter().position(|c| *c == id);
        let one = |id: &str| HistoryRev::Commit(id.into());
        let two = |base: &str, to: &str| HistoryRev::Compare {
            base: base.into(),
            to: to.into(),
        };
        let add = |sel: Option<HistoryRev>, keep, clicked| {
            add_to_selection(sel.as_ref(), keep, clicked, row)
        };
        // The older one is the base, whichever was clicked first.
        assert_eq!(add(Some(one("a")), None, "c"), two("a", "c"));
        assert_eq!(add(Some(one("c")), None, "a"), two("a", "c"));
        assert_eq!(add(Some(one("gone")), None, "a"), two("gone", "a"));
        // Nothing to compare with.
        assert_eq!(add(None, None, "a"), one("a"));
        assert_eq!(add(Some(one("a")), None, "a"), one("a"));
        assert_eq!(add(Some(HistoryRev::Wip), None, "a"), one("a"));
        // A third takes the place of the second; a click on one of the two takes it out.
        assert_eq!(add(Some(two("a", "c")), Some("c"), "d"), two("c", "d"));
        assert_eq!(add(Some(two("a", "c")), Some("a"), "d"), two("a", "d"));
        assert_eq!(add(Some(two("a", "c")), Some("a"), "c"), one("a"));
        assert_eq!(add(Some(two("a", "c")), Some("a"), "a"), one("c"));
    }

    #[test]
    fn offers_the_branches_that_can_be_checked_out() {
        let r = |name: &str, kind| RefLabel {
            name: name.into(),
            kind,
        };
        let local = |name, current| r(name, RefKind::Local { current });
        let here = vec![
            local("main", true),
            local("develop", false),
            local("halyard/1234", false),
            r("origin/main", RefKind::Remote),
            r("origin/old", RefKind::Remote),
            r("origin/release/next", RefKind::Remote),
            r("v1", RefKind::Tag),
        ];
        // `old` exists locally, at another commit.
        let mut commits = vec![
            commit("b", &["a"], here.clone()),
            commit("a", &[], vec![local("old", false)]),
        ];
        assert_eq!(
            checkouts(&here, &commits),
            [
                ("develop".into(), SwitchTo::Local("develop".into())),
                (
                    "origin/release/next".into(),
                    SwitchTo::Remote("origin/release/next".into())
                ),
            ]
        );

        // A switch alone must redraw the graph.
        let before = fingerprint(&commits, &[]);
        commits[0].refs[0] = local("main", false);
        commits[1].refs[0] = local("old", true);
        assert_ne!(before, fingerprint(&commits, &[]));
    }

    fn commit(id: &str, parents: &[&str], refs: Vec<RefLabel>) -> GraphCommit {
        GraphCommit {
            id: id.into(),
            short: id.into(),
            parents: parents.iter().map(|s| s.to_string()).collect(),
            author: "a".into(),
            email: "a@x".into(),
            date: String::new(),
            subject: "s".into(),
            refs,
        }
    }

    fn change(status: char) -> FileChange {
        FileChange {
            path: "f".into(),
            old_path: None,
            status,
            added: None,
            removed: None,
        }
    }

    #[test]
    fn knows_the_commits_of_the_branch_checked_out() {
        let main = RefLabel {
            name: "main".into(),
            kind: RefKind::Local { current: true },
        };
        // d is on another branch; m merges b and c.
        let commits = [
            commit("d", &["a"], vec![]),
            commit("m", &["b", "c"], vec![main]),
            commit("c", &["a"], vec![]),
            commit("b", &["a"], vec![]),
            commit("a", &[], vec![]),
        ];
        let mut ids: Vec<_> = contained(&commits).into_iter().collect();
        ids.sort();
        assert_eq!(ids, ["a", "b", "c", "m"]);
    }

    #[test]
    fn a_branch_and_its_remote_one_are_one_label() {
        let r = |name: &str, kind| RefLabel {
            name: name.into(),
            kind,
        };
        let refs = [
            r("main", RefKind::Local { current: true }),
            r("feature/x", RefKind::Local { current: false }),
            r("origin/feature/x", RefKind::Remote),
            r("origin/main", RefKind::Remote),
            r("origin/other", RefKind::Remote),
            r("upstream/main", RefKind::Remote),
            r("main", RefKind::Tag),
        ];
        let shown: Vec<_> = with_remotes(&refs)
            .into_iter()
            .map(|(l, remotes)| (l.name, remotes.join(" ")))
            .collect();
        let shown: Vec<_> = shown.iter().map(|(a, b)| (&a[..], &b[..])).collect();
        assert_eq!(
            shown,
            [
                ("main", "origin/main upstream/main"),
                ("feature/x", "origin/feature/x"),
                ("origin/other", ""),
                ("main", ""),
            ]
        );
    }

    #[test]
    fn wip_attaches_to_current_branch_commit() {
        let tag = RefLabel {
            name: "v1".into(),
            kind: RefKind::Tag,
        };
        let cur = RefLabel {
            name: "main".into(),
            kind: RefKind::Local { current: true },
        };
        let commits = vec![commit("b", &["a"], vec![tag]), commit("a", &[], vec![cur])];
        let l = with_wip(&commits, true);
        assert_eq!(l[0], ("WIP".to_string(), vec!["a".to_string()]));
        assert_eq!(l.len(), 3);
    }

    #[test]
    fn wip_falls_back_to_first_commit_and_is_optional() {
        let commits = vec![commit("b", &["a"], vec![]), commit("a", &[], vec![])];
        assert_eq!(with_wip(&commits, true)[0].1, vec!["b".to_string()]);
        assert_eq!(with_wip(&commits, false).len(), 2);
        assert!(with_wip(&[], true)[0].1.is_empty());
    }

    #[test]
    fn counts_group_statuses() {
        let files: Vec<_> = "MRT?AD".chars().map(change).collect();
        assert_eq!(wip_counts(&files), (3, 2, 1));
    }

    #[test]
    fn offers_to_delete_branches_nobody_is_on() {
        let label = |name: &str, kind: RefKind| RefLabel {
            name: name.into(),
            kind,
        };
        let commit = |id: &str, refs: Vec<RefLabel>| GraphCommit {
            id: id.into(),
            short: id.into(),
            parents: vec![],
            author: String::new(),
            email: String::new(),
            date: String::new(),
            subject: String::new(),
            refs,
        };
        let local = |name: &str| label(name, RefKind::Local { current: false });
        let remote = |name: &str| label(name, RefKind::Remote);
        let commits = [
            commit(
                "b",
                vec![
                    label("main", RefKind::Local { current: true }),
                    local("old"),
                    local("mine"),
                    local("halyard/ab12"),
                    remote("origin/old"),
                    remote("origin/gone"),
                    label("v1", RefKind::Tag),
                ],
            ),
            commit(
                "a",
                vec![
                    remote("origin/main"),
                    remote("origin/mine"),
                    remote("fork/mine"),
                ],
            ),
        ];
        let told = |ix: usize| -> Vec<String> {
            deletable(&commits[ix].refs, &commits, Some("fork"))
                .into_iter()
                .map(|t| format!("{} {} {}", t.name, t.local, t.remote.unwrap_or_default()))
                .collect()
        };
        assert_eq!(
            told(0),
            ["old true origin", "mine true fork", "gone false origin"]
        );
        // Behind its local one, which is on another commit: only there. Not that of "main".
        assert_eq!(told(1), ["mine false origin", "mine false fork"]);
    }
}
