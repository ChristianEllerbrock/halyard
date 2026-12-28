//! Saving the window's tab layout and restoring it on the next start: which tabs are open
//! (per project), their order and splits, the active tabs and the dock sizes.
//!
//! The dock writes its tree with [`DockArea::dump`]; each panel adds what it shows (a task, a
//! file, a diff target) through its `dump`, and the builders registered here rebuild it.
//! Tabs that cannot come back (an orchestrator terminal, a removed task or project) are
//! pruned from the tree instead of becoming empty placeholders.

use crate::panels::{
    BoardPanel, CodePanel, DiffPanel, HistoryPanel, InspectorPanel, ProjectSettingsPanel,
    RebasePanel, StatsPanel, TerminalPanel, ThreadPanel,
};
use crate::state::{AppModel, OpenTarget};
use gpui_kit::base::dock::{
    DockAreaState, DockPlacement, DockState, PanelInfo, PanelState, PanelView, register_panel,
};
use gpui_kit::component::dock::panel_handle;
use gpui_kit::gpui::{App, AppContext as _};
use orch_core::model::{ProjectId, Scope, TaskId, WorkspaceId};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::PathBuf;
use std::sync::Arc;

/// Bump when saved layouts can no longer be read; an old file is then ignored.
const LAYOUT_VERSION: u32 = 1;

/// The file written next to the database.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedLayout {
    pub version: u32,
    pub dock: DockAreaState,
    /// The project whose tabs are in `dock`; selected again on start.
    pub shown_project: Option<ProjectId>,
    /// The workspace selected with it, whose projects' tabs are all in `dock`.
    #[serde(default)]
    pub shown_workspace: Option<WorkspaceId>,
    /// Tabs of the other projects, out of the dock until their project is selected.
    #[serde(default)]
    pub stashed: Vec<SavedTab>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTab {
    pub state: PanelState,
    pub placement: DockPlacement,
    /// Whether it was the active tab of its group.
    pub active: bool,
}

#[derive(Serialize, Deserialize)]
pub struct ThreadInfo {
    pub task: TaskId,
}

#[derive(Serialize, Deserialize)]
pub struct ProjectInfo {
    pub project: ProjectId,
}

/// A Graph: the repository shown and, for a workspace's one Graph, the workspace.
#[derive(Serialize, Deserialize)]
pub struct GraphInfo {
    pub project: ProjectId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
}

/// A Stats tab: of one project, or of a workspace (the other is `None`).
#[derive(Serialize, Deserialize)]
pub struct StatsInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<WorkspaceId>,
}

impl StatsInfo {
    fn scope(&self) -> Option<Scope> {
        self.workspace
            .map(Scope::Workspace)
            .or(self.project.map(Scope::Project))
    }
}

#[derive(Serialize, Deserialize)]
pub struct RebaseInfo {
    pub project: ProjectId,
    pub commit: String,
}

#[derive(Serialize, Deserialize)]
pub struct WorkspaceInfo {
    pub workspace: WorkspaceId,
}

#[derive(Serialize, Deserialize)]
pub struct FileInfo {
    pub project: ProjectId,
    pub path: String,
    /// A Markdown file shown rendered, or a data file shown as a table.
    #[serde(default)]
    pub preview: bool,
    /// The commit the file is shown from (`None`: the file on disk).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    /// A picture kept of this task: `path` is then relative to the task's folder of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<TaskId>,
}

#[derive(Serialize, Deserialize)]
pub struct DiffInfo {
    pub target: OpenTarget,
    #[serde(default)]
    pub preview: bool,
    /// A Markdown file is shown rendered instead of its changes.
    #[serde(default)]
    pub rendered: bool,
}

#[derive(Serialize, Deserialize)]
pub struct TerminalInfo {
    pub shell: bool,
}

/// A panel's saved state: its name and what it shows.
pub fn panel_state(name: &str, info: &impl Serialize) -> PanelState {
    PanelState {
        info: PanelInfo::panel(serde_json::to_value(info).unwrap_or_default()),
        ..PanelState::new(name)
    }
}

fn info<T: DeserializeOwned>(state: &PanelState) -> Option<T> {
    match &state.info {
        PanelInfo::Panel(v) => serde_json::from_value(v.clone()).ok(),
        _ => None,
    }
}

/// Panels that are always there, exactly once; a layout missing one is not used.
const FIXED: [&str; 2] = ["inspector", "board"];

/// Tabs that older builds saved and that are gone: the Files and Git tabs, and the Project
/// panel (now the Projects view, which is not in the dock). A layout with them is still
/// used, without them.
fn dropped(name: &str) -> bool {
    matches!(name, "files" | "git" | "projects")
}

fn is_leaf(state: &PanelState) -> bool {
    matches!(state.info, PanelInfo::Panel(_))
}

/// Whether a saved tab can be rebuilt now.
pub fn restorable(state: &PanelState, model: &AppModel) -> bool {
    let has_project = |p: ProjectId| model.project(p).is_some();
    let has_task = |t: TaskId| model.task(t).is_some();
    match state.panel_name.as_str() {
        "inspector" | "board" => true,
        name if dropped(name) => false,
        "terminal" => info::<TerminalInfo>(state).is_some_and(|i| i.shell),
        "thread" => info::<ThreadInfo>(state).is_some_and(|i| has_task(i.task)),
        // A workspace's Graph survives the repository it showed: it shows another then.
        "history" => info::<GraphInfo>(state).is_some_and(|i| match i.workspace {
            Some(w) => model.workspace(w).is_some(),
            None => has_project(i.project),
        }),
        "project_settings" => info::<ProjectInfo>(state).is_some_and(|i| has_project(i.project)),
        "workspace_settings" => {
            info::<WorkspaceInfo>(state).is_some_and(|i| model.workspace(i.workspace).is_some())
        }
        "rebase" => info::<RebaseInfo>(state).is_some_and(|i| has_project(i.project)),
        "stats" => info::<StatsInfo>(state)
            .and_then(|i| i.scope())
            .is_some_and(|s| match s {
                Scope::Project(p) => has_project(p),
                Scope::Workspace(w) => model.workspace(w).is_some(),
            }),
        "code" => info::<FileInfo>(state)
            .is_some_and(|i| has_project(i.project) && i.kept.is_none_or(has_task)),
        "diff" => info::<DiffInfo>(state).is_some_and(|i| match i.target {
            OpenTarget::File { project, .. }
            | OpenTarget::WorkingDiff { project, .. }
            | OpenTarget::CommitDiff { project, .. }
            | OpenTarget::History { project }
            | OpenTarget::Rebase { project, .. }
            | OpenTarget::ProjectSettings { project }
            | OpenTarget::Stats { project } => has_project(project),
            OpenTarget::TaskDiff { task } | OpenTarget::Kept { task, .. } => has_task(task),
            OpenTarget::WorkspaceSettings { workspace }
            | OpenTarget::WorkspaceHistory { workspace }
            | OpenTarget::WorkspaceStats { workspace } => model.workspace(workspace).is_some(),
            OpenTarget::Board => true,
        }),
        _ => false,
    }
}

/// Whether a tab is worth saving: an orchestrator terminal's process does not survive.
pub fn savable(state: &PanelState) -> bool {
    state.panel_name != "terminal" || info::<TerminalInfo>(state).is_some_and(|i| i.shell)
}

/// `state` without the panels `keep` rejects. Empty tab groups and splits go too; a tab
/// group's active tab stays active, or its neighbor takes over.
pub fn prune(state: &PanelState, keep: &dyn Fn(&PanelState) -> bool) -> Option<PanelState> {
    match &state.info {
        PanelInfo::Panel(_) => keep(state).then(|| state.clone()),
        PanelInfo::Tabs { active_index } => {
            let mut children = Vec::new();
            let mut active = None;
            for (ix, child) in state.children.iter().enumerate() {
                if let Some(c) = prune(child, keep) {
                    if ix == *active_index {
                        active = Some(children.len());
                    }
                    children.push(c);
                }
                if ix == *active_index && active.is_none() {
                    // Removed: the tab after it (or the last one) becomes active.
                    active = Some(children.len());
                }
            }
            if children.is_empty() {
                return None;
            }
            let active_index = active.unwrap_or(0).min(children.len() - 1);
            Some(PanelState {
                panel_name: state.panel_name.clone(),
                children,
                info: PanelInfo::tabs(active_index),
            })
        }
        PanelInfo::Stack { sizes, axis } => {
            let mut children = Vec::new();
            let mut kept_sizes = Vec::new();
            for (ix, child) in state.children.iter().enumerate() {
                if let Some(c) = prune(child, keep) {
                    children.push(c);
                    kept_sizes.push(sizes.get(ix).copied().unwrap_or_default());
                }
            }
            if children.is_empty() {
                return None;
            }
            Some(PanelState {
                panel_name: state.panel_name.clone(),
                children,
                info: PanelInfo::Stack {
                    sizes: kept_sizes,
                    axis: *axis,
                },
            })
        }
    }
}

fn leaves<'a>(state: &'a PanelState, out: &mut Vec<&'a PanelState>) {
    if is_leaf(state) {
        out.push(state);
    }
    for c in &state.children {
        leaves(c, out);
    }
}

/// The dock layout with `keep` applied everywhere, or `None` when the result lacks one of the
/// fixed panels or the shell (then the default layout is used).
pub fn prune_dock(
    state: &DockAreaState,
    keep: &dyn Fn(&PanelState) -> bool,
) -> Option<DockAreaState> {
    let dock = |d: &Option<DockState>| {
        d.as_ref().and_then(|d| {
            prune(d.panel(), keep).map(|p| DockState::new(p, d.placement(), d.size(), d.open()))
        })
    };
    let pruned = DockAreaState {
        version: state.version,
        center: prune(&state.center, keep)?,
        left_dock: dock(&state.left_dock),
        right_dock: dock(&state.right_dock),
        bottom_dock: dock(&state.bottom_dock),
    };
    let mut all = Vec::new();
    for s in [Some(&pruned.center)]
        .into_iter()
        .chain(
            [&pruned.left_dock, &pruned.right_dock, &pruned.bottom_dock]
                .map(|d| d.as_ref().map(|d| d.panel())),
        )
        .flatten()
    {
        leaves(s, &mut all);
    }
    let count = |name: &str| all.iter().filter(|s| s.panel_name == name).count();
    let shells = all
        .iter()
        .filter(|s| s.panel_name == "terminal" && info::<TerminalInfo>(s).is_some_and(|i| i.shell))
        .count();
    (FIXED.iter().all(|n| count(n) == 1) && shells == 1).then_some(pruned)
}

/// A panel on its way out of a layout.
const GONE: &str = "gone";

/// The kinds of tab a project with several repositories has one of, and a repository in it
/// none of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Page {
    Graph,
    Stats,
    Settings,
}

/// The page a tab is, with the repository or the workspace it is of.
fn page_of(s: &PanelState) -> Option<(Page, Result<ProjectId, WorkspaceId>)> {
    match s.panel_name.as_str() {
        "history" => {
            info::<GraphInfo>(s).map(|i| (Page::Graph, i.workspace.map_or(Ok(i.project), Err)))
        }
        "stats" => {
            let i = info::<StatsInfo>(s)?;
            let of = i.workspace.map(Err).or(i.project.map(Ok))?;
            Some((Page::Stats, of))
        }
        "project_settings" => info::<ProjectInfo>(s).map(|i| (Page::Settings, Ok(i.project))),
        "workspace_settings" => {
            info::<WorkspaceInfo>(s).map(|i| (Page::Settings, Err(i.workspace)))
        }
        _ => None,
    }
}

/// `tab`, a repository's own page, as that of `workspace`.
fn page_for(tab: &PanelState, workspace: WorkspaceId) -> Option<PanelState> {
    let (page, of) = page_of(tab)?;
    let project = of.ok()?;
    Some(match page {
        Page::Graph => panel_state(
            "history",
            &GraphInfo {
                project,
                workspace: Some(workspace),
            },
        ),
        Page::Stats => panel_state(
            "stats",
            &StatsInfo {
                project: None,
                workspace: Some(workspace),
            },
        ),
        Page::Settings => panel_state("workspace_settings", &WorkspaceInfo { workspace }),
    })
}

/// A repository's page that could become its project's: which page, of which project, and its
/// rank (not on display, not of the shown project, hidden, outside the center).
type Candidate = (Page, WorkspaceId, (bool, bool, bool, bool));

/// A repository that is in a project with several (`home` says in which) has no Graph, Stats
/// or settings of its own, though a saved layout may: of those, one of each kind becomes that
/// project's if it has none (the tab on display, else one of `shown_project`, else one in the
/// center, else a hidden one) and the rest are dropped. Its other tabs stay.
pub fn regroup(
    saved: &SavedLayout,
    home: &dyn Fn(ProjectId) -> Option<WorkspaceId>,
) -> SavedLayout {
    // A repository's own page, and the project it is in.
    let own = |s: &PanelState| -> Option<(Page, ProjectId, WorkspaceId)> {
        let (page, of) = page_of(s)?;
        let project = of.ok()?;
        Some((page, project, home(project)?))
    };
    let mut taken: Vec<(Page, WorkspaceId)> = Vec::new();
    // Each repository's page in the order visited, with its rank (lowest is kept).
    let mut found: Vec<Candidate> = Vec::new();
    let mut visit = |s: &PanelState, hidden: bool, center: bool, active: bool| {
        if let Some((page, Err(w))) = page_of(s) {
            taken.push((page, w));
        }
        if let Some((page, p, w)) = own(s) {
            let shown = !hidden && center && active;
            let rank = (!shown, saved.shown_project != Some(p), hidden, !center);
            found.push((page, w, rank));
        }
    };
    map_dock(&saved.dock, &mut |s, center, active| {
        visit(s, false, center, active);
        s.clone()
    });
    for tab in &saved.stashed {
        let center = tab.placement == DockPlacement::Center;
        visit(&tab.state, true, center, tab.active);
    }

    let mut kept = Vec::new();
    for (i, (page, w, rank)) in found.iter().enumerate() {
        let better =
            |(j, o): (usize, &Candidate)| (o.0, o.1) == (*page, *w) && (o.2, j) < (*rank, i);
        if !taken.contains(&(*page, *w)) && !found.iter().enumerate().any(better) {
            kept.push(i);
        }
    }

    let mut ix = 0;
    let mut replace = |s: &PanelState| -> PanelState {
        let Some((_, _, w)) = own(s) else {
            return s.clone();
        };
        ix += 1;
        kept.contains(&(ix - 1))
            .then(|| page_for(s, w))
            .flatten()
            .unwrap_or_else(|| PanelState::new(GONE))
    };
    let dock = map_dock(&saved.dock, &mut |s, _, _| replace(s));
    let stashed = saved
        .stashed
        .iter()
        .map(|tab| SavedTab {
            state: replace(&tab.state),
            ..tab.clone()
        })
        .filter(|tab| tab.state.panel_name != GONE)
        .collect();
    // The fixed panels are never among the dropped, so this keeps them.
    let dock = prune_dock(&dock, &|s| s.panel_name != GONE).unwrap_or(dock);
    SavedLayout {
        dock,
        stashed,
        ..saved.clone()
    }
}

/// `dock` with every panel replaced by what `f` makes of it, given whether it is in the
/// center and whether it is its group's active tab.
fn map_dock(
    dock: &DockAreaState,
    f: &mut dyn FnMut(&PanelState, bool, bool) -> PanelState,
) -> DockAreaState {
    fn map(
        state: &PanelState,
        center: bool,
        active: bool,
        f: &mut dyn FnMut(&PanelState, bool, bool) -> PanelState,
    ) -> PanelState {
        if is_leaf(state) {
            return f(state, center, active);
        }
        let children = state
            .children
            .iter()
            .enumerate()
            .map(|(ix, child)| {
                let active = state.info.active_index() == Some(ix);
                map(child, center, active, f)
            })
            .collect();
        PanelState {
            panel_name: state.panel_name.clone(),
            children,
            info: state.info.clone(),
        }
    }
    let center = map(&dock.center, true, true, f);
    let mut side = |d: &Option<DockState>| {
        d.as_ref().map(|d| {
            let panel = map(d.panel(), false, true, f);
            DockState::new(panel, d.placement(), d.size(), d.open())
        })
    };
    DockAreaState {
        version: dock.version,
        center,
        left_dock: side(&dock.left_dock),
        right_dock: side(&dock.right_dock),
        bottom_dock: side(&dock.bottom_dock),
    }
}

fn path() -> PathBuf {
    orch_runtime::default_db_path().with_file_name("layout.json")
}

/// The saved layout, if there is a readable one of this version.
pub fn read() -> Option<SavedLayout> {
    let text = std::fs::read_to_string(path()).ok()?;
    let saved: SavedLayout = serde_json::from_str(&text)
        .map_err(|e| tracing::warn!("ignoring saved layout: {e}"))
        .ok()?;
    (saved.version == LAYOUT_VERSION).then_some(saved)
}

/// Write the layout (through a temporary file, so a crash never leaves half a file).
pub fn write(layout: &SavedLayout) {
    let path = path();
    let tmp = path.with_extension("json.tmp");
    let result = serde_json::to_vec_pretty(layout)
        .map_err(std::io::Error::other)
        .and_then(|bytes| std::fs::write(&tmp, bytes))
        .and_then(|()| std::fs::rename(&tmp, &path));
    if let Err(e) = result {
        tracing::warn!("could not save the layout to {}: {e}", path.display());
    }
}

pub fn new_layout(
    dock: DockAreaState,
    shown_project: Option<ProjectId>,
    shown_workspace: Option<WorkspaceId>,
    stashed: Vec<SavedTab>,
) -> SavedLayout {
    SavedLayout {
        version: LAYOUT_VERSION,
        dock,
        shown_project,
        shown_workspace,
        stashed,
    }
}

/// Register a builder for every panel, so [`DockArea::load`] can rebuild them.
/// Callers check [`restorable`] first; a builder given bad data makes an empty panel.
pub fn register(cx: &mut App) {
    register_panel(cx, "inspector", |_, _, cx| {
        panel_handle(cx.new(InspectorPanel::new))
    });
    register_panel(cx, "board", |_, _, cx| {
        panel_handle(cx.new(BoardPanel::new))
    });
    register_panel(cx, "terminal", |_, _, cx| {
        panel_handle(cx.new(|cx| TerminalPanel::shell("Shell", cx)))
    });
    register_panel(cx, "thread", |ctx, window, cx| {
        let task = info::<ThreadInfo>(ctx.state())
            .map(|i| i.task)
            .unwrap_or_default();
        panel_handle(cx.new(|cx| ThreadPanel::new(task, window, cx)))
    });
    register_panel(cx, "history", |ctx, window, cx| {
        let (project, workspace) = info::<GraphInfo>(ctx.state())
            .map(|i| (i.project, i.workspace))
            .unwrap_or_default();
        panel_handle(cx.new(|cx| HistoryPanel::new(project, workspace, window, cx)))
    });
    register_panel(cx, "project_settings", |ctx, window, cx| {
        let project = info::<ProjectInfo>(ctx.state())
            .map(|i| i.project)
            .unwrap_or_default();
        panel_handle(cx.new(|cx| ProjectSettingsPanel::new(project.into(), window, cx)))
    });
    register_panel(cx, "workspace_settings", |ctx, window, cx| {
        let workspace = info::<WorkspaceInfo>(ctx.state())
            .map(|i| i.workspace)
            .unwrap_or_default();
        panel_handle(cx.new(|cx| ProjectSettingsPanel::new(workspace.into(), window, cx)))
    });
    register_panel(cx, "stats", |ctx, window, cx| {
        let scope = info::<StatsInfo>(ctx.state())
            .and_then(|i| i.scope())
            .unwrap_or_else(|| Scope::Project(ProjectId::default()));
        panel_handle(cx.new(|cx| StatsPanel::new(scope, window, cx)))
    });
    register_panel(cx, "rebase", |ctx, _, cx| {
        let (project, commit) = info::<RebaseInfo>(ctx.state())
            .map(|i| (i.project, i.commit))
            .unwrap_or_default();
        panel_handle(cx.new(|cx| RebasePanel::new(project, commit, cx)))
    });
    register_panel(cx, "code", |ctx, window, cx| {
        let FileInfo {
            project,
            path,
            preview,
            rev,
            kept,
        } = info(ctx.state()).unwrap_or(FileInfo {
            project: ProjectId::default(),
            path: String::new(),
            preview: false,
            rev: None,
            kept: None,
        });
        let model = AppModel::global(cx).read(cx);
        let root = match kept {
            Some(task) => model.kept_dir(task),
            None => model.project_root(project),
        }
        .unwrap_or_default();
        panel_handle(cx.new(|cx| {
            let mut panel = match kept {
                Some(task) => CodePanel::kept(task, project, root, path, window, cx),
                None => CodePanel::new(project, root, path, rev, window, cx),
            };
            panel.set_preview(preview);
            panel
        }))
    });
    register_panel(cx, "diff", |ctx, window, cx| {
        let DiffInfo {
            target,
            preview,
            rendered,
        } = info(ctx.state()).unwrap_or(DiffInfo {
            target: OpenTarget::Board,
            preview: false,
            rendered: false,
        });
        let panel = cx.new(|cx| {
            let mut p = DiffPanel::new(target, window, cx);
            if preview {
                p.mark_preview();
            }
            p.set_rendered(rendered);
            p
        });
        panel_handle(panel)
    });
}

/// Rebuild one saved tab outside the dock (a stashed tab of another project).
pub fn build(
    state: &PanelState,
    dock: gpui_kit::gpui::WeakEntity<gpui_kit::base::dock::DockArea>,
    window: &mut gpui_kit::gpui::Window,
    cx: &mut App,
) -> Option<Arc<dyn PanelView>> {
    let ctx = gpui_kit::base::dock::PanelBuildContext::new(dock, state, &state.info);
    gpui_kit::base::dock::PanelRegistry::build_panel(&state.panel_name, ctx, window, cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::gpui::px;

    fn leaf(name: &str) -> PanelState {
        PanelState::new(name)
    }

    fn tabs(active: usize, children: Vec<PanelState>) -> PanelState {
        PanelState {
            panel_name: "TabPanel".into(),
            children,
            info: PanelInfo::tabs(active),
        }
    }

    fn graph(project: ProjectId) -> PanelState {
        panel_state("history", &ProjectInfo { project })
    }

    fn stats(project: ProjectId) -> PanelState {
        panel_state("stats", &ProjectInfo { project })
    }

    fn page(project: ProjectId) -> PanelState {
        panel_state("project_settings", &ProjectInfo { project })
    }

    fn hidden(state: PanelState) -> SavedTab {
        SavedTab {
            state,
            placement: DockPlacement::Center,
            active: false,
        }
    }

    fn dock(center: PanelState, right: PanelState) -> DockAreaState {
        DockAreaState {
            version: Some(1),
            center,
            left_dock: None,
            right_dock: Some(DockState::new(right, DockPlacement::Right, px(300.), true)),
            bottom_dock: Some(DockState::new(
                tabs(
                    0,
                    vec![panel_state("terminal", &TerminalInfo { shell: true })],
                ),
                DockPlacement::Bottom,
                px(200.),
                true,
            )),
        }
    }

    /// The panels of a dock, with their info.
    fn all(dock: &DockAreaState) -> Vec<(String, serde_json::Value)> {
        let mut out = Vec::new();
        leaves(&dock.center, &mut out);
        for d in [&dock.right_dock, &dock.bottom_dock].into_iter().flatten() {
            leaves(d.panel(), &mut out);
        }
        out.into_iter()
            .map(|s| {
                let value = info::<serde_json::Value>(s).unwrap_or_default();
                (s.panel_name.clone(), value)
            })
            .collect()
    }

    #[test]
    fn repositories_of_a_project_share_one_graph_stats_and_settings() {
        let [app, back, outside] = [ProjectId::new(), ProjectId::new(), ProjectId::new()];
        let workspace = WorkspaceId::new();
        let home = |p: ProjectId| (p != outside).then_some(workspace);
        // Two groups side by side, one with nothing but a Graph.
        let center = PanelState {
            panel_name: "StackPanel".into(),
            children: vec![
                tabs(2, vec![leaf("board"), graph(app), graph(back), stats(app)]),
                tabs(0, vec![graph(app)]),
            ],
            info: PanelInfo::Stack {
                sizes: vec![px(100.), px(200.)],
                axis: 0,
            },
        };
        let right = tabs(1, vec![leaf("inspector"), stats(back), stats(outside)]);
        let saved = new_layout(
            dock(center, right),
            Some(back),
            Some(workspace),
            vec![hidden(page(app)), hidden(page(back)), hidden(graph(app))],
        );
        let regrouped = regroup(&saved, &home);
        let panels = all(&regrouped.dock);
        let names: Vec<&str> = panels.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "board",
                "history",
                "inspector",
                "stats",
                "stats",
                "terminal"
            ]
        );
        let info = |i: usize| panels[i].1.clone();
        let w = serde_json::to_value(workspace).unwrap();
        // The Graph on display stays, and shows what it showed.
        assert_eq!(info(1)["workspace"], w);
        assert_eq!(info(1)["project"], serde_json::to_value(back).unwrap());
        // Of the Stats, the one of the project that was shown.
        assert_eq!(info(3), serde_json::json!({ "workspace": w }));
        // Another project's stays its own.
        assert_eq!(info(4)["project"], serde_json::to_value(outside).unwrap());
        // The emptied group is gone, and the kept Graph is still the active tab.
        assert_eq!(regrouped.dock.center.children.len(), 1);
        assert_eq!(
            regrouped.dock.center.children[0].info.active_index(),
            Some(1)
        );
        // Of the hidden ones, one settings page became the project's; it had a Graph.
        let hidden_names: Vec<_> = regrouped
            .stashed
            .iter()
            .map(|t| t.state.panel_name.as_str())
            .collect();
        assert_eq!(hidden_names, ["workspace_settings"]);

        // What is in the current form stays as it is.
        let again = regroup(&regrouped, &home);
        assert_eq!(all(&again.dock), panels);
        assert_eq!(again.stashed.len(), 1);
    }

    #[test]
    fn a_single_repository_that_is_in_a_project_opens_as_that_project() {
        let [back, web] = [ProjectId::new(), ProjectId::new()];
        let workspace = WorkspaceId::new();
        let home = |_| Some(workspace);
        let file = panel_state(
            "code",
            &FileInfo {
                project: back,
                path: "a.rs".into(),
                preview: false,
                rev: None,
                kept: None,
            },
        );
        let center = tabs(1, vec![leaf("board"), page(back), file]);
        // Saved while the repository was shown on its own; the project already has a page.
        let theirs = panel_state("workspace_settings", &WorkspaceInfo { workspace });
        let saved = new_layout(
            dock(center, tabs(0, vec![leaf("inspector")])),
            Some(back),
            None,
            vec![hidden(theirs), hidden(graph(web))],
        );
        let regrouped = regroup(&saved, &home);
        assert_eq!(names(&regrouped.dock.center), ["board", "code"]);
        let kept: Vec<_> = regrouped
            .stashed
            .iter()
            .map(|t| (t.state.panel_name.clone(), info::<GraphInfo>(&t.state)))
            .collect();
        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].0, "workspace_settings");
        // The only Graph there is, a hidden one, becomes the project's.
        assert_eq!(kept[1].1.as_ref().unwrap().workspace, Some(workspace));
    }

    fn names(s: &PanelState) -> Vec<String> {
        s.children.iter().map(|c| c.panel_name.clone()).collect()
    }

    #[test]
    fn pruning_keeps_the_active_tab_active() {
        let t = tabs(2, vec![leaf("a"), leaf("x"), leaf("b")]);
        let p = prune(&t, &|s| s.panel_name != "x").unwrap();
        assert_eq!(names(&p), ["a", "b"]);
        assert_eq!(p.info.active_index(), Some(1));
    }

    #[test]
    fn a_pruned_active_tab_hands_over_to_its_neighbor() {
        let t = tabs(1, vec![leaf("a"), leaf("x"), leaf("b")]);
        let p = prune(&t, &|s| s.panel_name != "x").unwrap();
        assert_eq!(p.info.active_index(), Some(1));
        let t = tabs(1, vec![leaf("a"), leaf("x")]);
        let p = prune(&t, &|s| s.panel_name != "x").unwrap();
        assert_eq!(p.info.active_index(), Some(0));
    }

    #[test]
    fn empty_groups_and_their_split_slots_disappear() {
        let split = PanelState {
            panel_name: "StackPanel".into(),
            children: vec![tabs(0, vec![leaf("a")]), tabs(0, vec![leaf("x")])],
            info: PanelInfo::Stack {
                sizes: vec![px(100.), px(200.)],
                axis: 0,
            },
        };
        let p = prune(&split, &|s| s.panel_name != "x").unwrap();
        assert_eq!(p.children.len(), 1);
        assert_eq!(p.info.sizes(), Some(&vec![px(100.)]));
        assert!(prune(&tabs(0, vec![leaf("x")]), &|s| s.panel_name != "x").is_none());
    }

    #[test]
    fn orchestrator_terminals_are_not_saved() {
        let shell = panel_state("terminal", &TerminalInfo { shell: true });
        let orch = panel_state("terminal", &TerminalInfo { shell: false });
        assert!(savable(&shell));
        assert!(!savable(&orch));
        assert!(savable(&leaf("board")));
    }

    #[test]
    fn a_layout_without_a_fixed_panel_is_not_used() {
        let shell = panel_state("terminal", &TerminalInfo { shell: true });
        let full = DockAreaState {
            version: Some(1),
            center: tabs(0, vec![leaf("board"), leaf("thread")]),
            left_dock: Some(DockState::new(
                tabs(0, vec![leaf("projects"), leaf("files"), leaf("git")]),
                DockPlacement::Left,
                px(260.),
                true,
            )),
            right_dock: Some(DockState::new(
                tabs(0, vec![leaf("inspector")]),
                DockPlacement::Right,
                px(340.),
                true,
            )),
            bottom_dock: Some(DockState::new(
                tabs(0, vec![shell]),
                DockPlacement::Bottom,
                px(300.),
                true,
            )),
        };
        let kept = prune_dock(&full, &|s| s.panel_name != "thread").unwrap();
        assert_eq!(names(&kept.center), ["board"]);
        assert!(prune_dock(&full, &|s| s.panel_name != "inspector").is_none());
        assert!(prune_dock(&full, &|s| s.panel_name != "terminal").is_none());
    }

    /// A layout as build 20 wrote it, with `left` in the left dock.
    fn build_20(left: Vec<PanelState>) -> DockAreaState {
        let shell = panel_state("terminal", &TerminalInfo { shell: true });
        let dock = |children, placement| {
            Some(DockState::new(tabs(0, children), placement, px(260.), true))
        };
        DockAreaState {
            version: Some(1),
            center: tabs(0, vec![leaf("board")]),
            left_dock: dock(left, DockPlacement::Left),
            right_dock: dock(vec![leaf("inspector")], DockPlacement::Right),
            bottom_dock: dock(vec![shell], DockPlacement::Bottom),
        }
    }

    #[test]
    fn the_old_project_panel_is_dropped_from_a_saved_layout() {
        let keep = |s: &PanelState| !dropped(&s.panel_name);
        let pruned = prune_dock(&build_20(vec![leaf("projects")]), &keep).unwrap();
        assert!(pruned.left_dock.is_none());
        assert_eq!(names(&pruned.center), ["board"]);
        assert!(pruned.right_dock.is_some() && pruned.bottom_dock.is_some());
    }

    #[test]
    fn tabs_dragged_into_the_left_dock_stay() {
        let keep = |s: &PanelState| !dropped(&s.panel_name);
        let left = vec![leaf("projects"), leaf("history"), leaf("files")];
        let pruned = prune_dock(&build_20(left), &keep).unwrap();
        let left = pruned.left_dock.unwrap();
        assert_eq!(names(left.panel()), ["history"]);
        assert_eq!(left.size(), px(260.));
        assert!(left.open());
    }

    #[test]
    fn layouts_survive_a_round_trip_through_json() {
        let saved = new_layout(
            DockAreaState {
                center: tabs(
                    0,
                    vec![panel_state(
                        "diff",
                        &DiffInfo {
                            target: OpenTarget::Board,
                            preview: true,
                            rendered: true,
                        },
                    )],
                ),
                ..Default::default()
            },
            None,
            None,
            vec![],
        );
        let text = serde_json::to_string(&saved).unwrap();
        let back: SavedLayout = serde_json::from_str(&text).unwrap();
        let d: DiffInfo = info(&back.dock.center.children[0]).unwrap();
        assert!(d.preview && d.rendered);
        assert_eq!(d.target, OpenTarget::Board);
    }
}
