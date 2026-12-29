//! The main window: toolbar on top, then the navigation rail (see `rail`), the Projects view
//! when open (see `projects_view`) and a dock area with board and task threads (center),
//! inspector (right) and terminals (bottom). See docs/ui-design.md.

use crate::arrange::{self, Beside};
use crate::format::fmt_tokens;
use crate::layout;
use crate::nudge;
use crate::panels::{
    BoardPanel, CodePanel, DiffPanel, HistoryPanel, InspectorPanel, ProjectSettingsPanel,
    RebasePanel, StatsPanel, TerminalPanel, ThreadPanel,
};
use crate::projects_view::ProjectsView;
use crate::state::{AppModel, CenterView, Lane, ModelEvent, OpenTarget};
use crate::tab_history::{Group, TabHistory};
use crate::tab_menu::CloseTabs;
use crate::updater::Updater;
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::base::Placement;
use gpui_kit::base::dock::NodeId;
use gpui_kit::base::dock::{
    DockArea, DockEvent, DockLayout, DockPlacement, InsertTarget, PaneRef, PanelId, PanelView,
};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::button::{Button, ButtonVariants as _, DropdownButton};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dock::{Panel, panel_handle};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::gpui::{
    AppContext as _, Context, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use orch_core::model::{ProjectId, Scope, TaskId, TaskState, WorkspaceId};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

type RemoveTab = Rc<dyn Fn(&mut DockArea, &mut Window, &mut Context<DockArea>)>;

/// A project's or workspace's tab (center or bottom), kept alive while it is out of the dock.
struct OwnedTab {
    owner: Scope,
    placement: DockPlacement,
    view: Arc<dyn PanelView>,
    /// Takes the tab out of the dock (removal needs the typed entity).
    remove: RemoveTab,
}

#[derive(Default)]
struct Stash {
    tabs: Vec<PanelId>,
    /// The active tab of each tab group, among the stashed ones.
    active: Vec<PanelId>,
}

pub struct Workspace {
    model: Entity<AppModel>,
    dock: Entity<DockArea>,
    /// The column beside the rail, drawn while it is open.
    projects: Entity<ProjectsView>,
    /// Center tabs by what they show; a closed tab is noticed and opened anew.
    threads: HashMap<TaskId, PanelId>,
    tabs: HashMap<OpenTarget, PanelId>,
    /// Which center tabs were displayed last: closing one goes back to the one before.
    history: TabHistory,
    /// Per project, the tab that file clicks in the History details reuse.
    preview: HashMap<ProjectId, (PanelId, Entity<DiffPanel>)>,
    /// Center and bottom tabs that belong to a project or workspace. Only the tabs of the
    /// selected project are in the dock, or those of the selected workspace and all its
    /// projects; switching takes the others out and keeps them here.
    owned: HashMap<PanelId, OwnedTab>,
    /// Per owner, its tabs in order and the active one, while they are not shown.
    stashed: HashMap<Scope, Stash>,
    /// What the dock shows, with the projects whose tabs are in it.
    shown: Option<(Scope, Vec<ProjectId>)>,
    /// The project the side docks' Graphs show.
    shown_project: Option<ProjectId>,
    /// The thread tab opened last next to the Inspector.
    beside: Option<PanelId>,
    board: PanelId,
    inspector: PanelId,
    shell: PanelId,
    orchestrator_terms: HashMap<Scope, Entity<TerminalPanel>>,
    /// "Wrap up, then quit": what is still to save its handoff; Halyard quits when the last
    /// one has. With it, why it could not be asked to, which the user has to settle.
    quit_after: Option<BTreeMap<Scope, Option<String>>>,
    /// The lines that are being typed into orchestrators now.
    asking: Vec<(Scope, Ask)>,
    /// The question asked before quitting or updating; asking again replaces it.
    quit_dialog: Option<gpui_kit::component::dialog::DialogId>,
    /// Whether that quit is the restart into a new build.
    quit_to_update: bool,
    error: Option<String>,
    /// The pending layout save (replacing it cancels the previous one).
    save_task: Option<Task<()>>,
    /// Saves the window's geometry shortly after it stops moving or resizing.
    save_window: Option<Task<()>>,
    /// How to take each closable tab out of the dock (removal needs the typed entity).
    closers: HashMap<PanelId, RemoveTab>,
}

/// Whether the tab is of its owner's scope alone: the Graph, Stats and Settings of a project
/// are not shown in a workspace that holds it, nor the workspace's for one of its projects.
/// Other tabs of a project (files, diffs, rebases, threads) show in both.
fn of_its_scope_alone(view: &Arc<dyn PanelView>) -> bool {
    let view = view.view();
    view.clone().downcast::<HistoryPanel>().is_ok()
        || view.clone().downcast::<StatsPanel>().is_ok()
        || view.downcast::<ProjectSettingsPanel>().is_ok()
}

/// Whether a tab of `owner` is shown while `scope`, holding `projects`, is selected.
/// `alone`: see [`of_its_scope_alone`].
fn tab_visible(owner: Scope, alone: bool, scope: Scope, projects: &[ProjectId]) -> bool {
    owner == scope || !alone && matches!(owner, Scope::Project(p) if projects.contains(&p))
}

/// The center's splits in which at least two slots hold one of `panes`, with their slot counts.
fn splits_with(area: &DockArea, panes: &[PanelId]) -> Vec<(NodeId, usize)> {
    let mut found = Vec::new();
    let Some(tree) = area.layout(DockPlacement::Center) else {
        return found;
    };
    tree.root().walk(&mut |node| {
        if let PaneRef::Split { children, .. } = node.kind() {
            let holding = children
                .iter()
                .filter(|child| {
                    let mut holds = false;
                    child.walk(&mut |n| {
                        if let PaneRef::Tabs { panels, .. } = n.kind() {
                            holds |= panels.iter().any(|p| panes.contains(p));
                        }
                    });
                    holds
                })
                .count();
            if holding > 1 {
                found.push((node.id(), children.len()));
            }
        }
    });
    found
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        let (dock, skin) = crate::pinned_tab::dock_area("halyard", Some(1), window, cx);
        skin.set_close_button_visible(true, cx);
        // Placeholders until the layout is built or restored.
        let placeholder = PanelId::from(cx.entity_id());
        let mut this = Self {
            model: model.clone(),
            dock: dock.clone(),
            projects: cx.new(ProjectsView::new),
            threads: HashMap::new(),
            tabs: HashMap::new(),
            history: TabHistory::default(),
            preview: HashMap::new(),
            owned: HashMap::new(),
            stashed: HashMap::new(),
            shown: None,
            shown_project: None,
            beside: None,
            board: placeholder,
            inspector: placeholder,
            shell: placeholder,
            orchestrator_terms: HashMap::new(),
            quit_after: None,
            asking: Vec::new(),
            quit_dialog: None,
            quit_to_update: false,
            error: None,
            save_task: None,
            save_window: None,
            closers: HashMap::new(),
        };
        if !this.restore(window, cx) {
            this.default_layout(window, cx);
        }

        // Quit (menu, ⌘Q) and the window's close button may first ask.
        let weak = cx.entity().downgrade();
        cx.set_global(MainWorkspace(weak.clone(), window.window_handle()));
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.request_quit(window, cx))
                .is_err()
        });

        cx.observe_window_bounds(window, |this, window, cx| {
            let saved = crate::window_state::SavedWindow::from_bounds(window.window_bounds());
            this.save_window = Some(cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let json = saved.to_json();
                    if let Err(e) = this
                        .model
                        .read(cx)
                        .set_setting(crate::window_state::KEY, Some(&json))
                    {
                        eprintln!("halyard: window size not saved: {e:#}");
                    }
                });
            }));
        })
        .detach();

        cx.subscribe_in(&dock, window, |this, _, ev: &DockEvent, window, cx| {
            if matches!(ev, DockEvent::LayoutChanged) {
                this.drop_empty_left_dock(window, cx);
                this.sync_history(window, cx);
                if this.sync_placement(cx) {
                    this.report_center(window, cx);
                }
                this.schedule_save(cx);
            }
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.save(cx);
            this.model.read(cx).shut_down();
            async {}
        })
        .detach();

        cx.subscribe_in(&model, window, |this, _, event: &ModelEvent, window, cx| {
            if matches!(event, ModelEvent::Agent(_)) {
                return;
            }
            this.sync_project(window, cx);
            match event {
                ModelEvent::HandOver(note) => this.hand_over(*note, window, cx),
                ModelEvent::OpenThread { task, beside } => {
                    let task_state = this.model.read(cx).task(*task).map(|t| t.state);
                    if task_state == Some(TaskState::Note) {
                        // Nothing has worked on it: show the note itself.
                        crate::note_dialog::ask_edit(*task, window, cx)
                    } else if *beside {
                        this.open_beside(*task, window, cx)
                    } else {
                        this.open_thread(*task, window, cx)
                    }
                }
                // A right dock the user closed stays closed.
                ModelEvent::ShowInspector => {
                    this.select_tab(this.inspector, window, cx);
                }
                ModelEvent::AskRemoveProject(s) => this.ask_remove_project(*s, window, cx),
                ModelEvent::AskInitRepo(path) => this.ask_init_repo(path.clone(), window, cx),
                ModelEvent::ProjectRemoved(p) => {
                    this.preview.remove(p);
                    this.drop_tabs((*p).into(), window, cx)
                }
                ModelEvent::WorkspaceRemoved(w) => this.drop_tabs((*w).into(), window, cx),
                ModelEvent::Open(target) => this.open_target(target.clone(), window, cx),
                ModelEvent::OpenThreads { tasks, split } => {
                    this.open_threads(tasks, *split, window, cx)
                }
                ModelEvent::CloseTarget(target) => this.close_target(target, window, cx),
                ModelEvent::Preview(target) => this.preview(target.clone(), window, cx),
                // The displayed tab changed (the dock does not always report that).
                ModelEvent::CenterViewChanged | ModelEvent::TabStateChanged => {
                    this.schedule_save(cx)
                }
                ModelEvent::CloseTabs(panel, which) => this.close_tabs(*panel, *which, window, cx),
                ModelEvent::TabClicked(panel) => this.report_clicked(*panel, window, cx),
                ModelEvent::WrapUp(s) => this.wrap_up(*s, window, cx),
                ModelEvent::AskStatus(s) => this.ask_status(*s, window, cx),
                ModelEvent::HandoffSaved(p) => this.wrap_up_done(*p, cx),
                ModelEvent::Agent(_) => return,
                _ => {}
            }
            cx.notify();
        })
        .detach();
        cx.observe(&Updater::global(cx), |_, _, cx| cx.notify())
            .detach();
        let mut zoom = crate::zoom::percent();
        cx.observe_global_in::<crate::zoom::Zoom>(window, move |this, window, cx| {
            let now = crate::zoom::percent();
            let factor = now as f32 / zoom as f32;
            if now != zoom {
                zoom = now;
                this.scale_docks(factor, window, cx);
            }
        })
        .detach();
        this.sync_project(window, cx);
        this
    }

    /// The left dock only holds tabs the user dragged there. Once the last one is gone, the
    /// dock goes too, with its button in the center's tab bar.
    fn drop_empty_left_dock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.update(cx, |area, cx| {
            let empty = area
                .layout(DockPlacement::Left)
                .is_some_and(|tree| tree.panels().next().is_none());
            if empty {
                area.remove_dock(DockPlacement::Left, window, cx);
            }
        });
    }

    /// The zoom changed by `factor`: the docks around the center keep showing as much as before.
    fn scale_docks(&mut self, factor: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.dock.update(cx, |area, cx| {
            for place in [
                DockPlacement::Left,
                DockPlacement::Right,
                DockPlacement::Bottom,
            ] {
                if let Some(size) = area.dock_size(place) {
                    area.set_dock_size(place, size * factor, window, cx);
                }
            }
        });
        self.schedule_save(cx);
    }

    /// The layout of a first start: board center, inspector right, shell below.
    fn default_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dock = self.dock.clone();
        let board = cx.new(BoardPanel::new);
        self.board = PanelId::from(board.entity_id());
        let inspector = cx.new(InspectorPanel::new);
        self.inspector = PanelId::from(inspector.entity_id());
        let shell = cx.new(|cx| TerminalPanel::shell("Shell", cx));
        self.shell = PanelId::from(shell.entity_id());

        dock.update(cx, |area, cx| {
            area.set_center(
                DockLayout::tabs().panel_view(panel_handle(board), cx),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Right,
                DockLayout::tabs().panel_view(panel_handle(inspector), cx),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Bottom,
                DockLayout::tabs().panel_view(panel_handle(shell), cx),
                window,
                cx,
            );
            area.set_dock_size(DockPlacement::Right, zpx(340.), window, cx);
            area.set_dock_size(DockPlacement::Bottom, zpx(300.), window, cx);
        });
    }

    /// Show the thread tab of `task`, opening it if it is not open.
    fn open_thread(&mut self, task: TaskId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.threads.get(&task).copied()
            && self.select_tab(id, window, cx)
        {
            return;
        }
        let project = self.model.read(cx).task(task).map(|t| t.project_id);
        let panel = cx.new(|cx| ThreadPanel::new(task, window, cx));
        let id = self.add_center(panel, project, window, cx);
        self.threads.insert(task, id);
    }

    /// Show the thread of `task` in the right dock, next to the Inspector. One tab is enough
    /// there: it replaces the last one opened this way, unless that holds an unsent
    /// follow-up or was moved elsewhere.
    fn open_beside(&mut self, task: TaskId, window: &mut Window, cx: &mut Context<Self>) {
        let at_side = self.side_threads(cx);
        let open = at_side.iter().find(|(_, p)| p.read(cx).task() == task);
        if let Some((id, _)) = open {
            self.select_tab(*id, window, cx);
        } else {
            let last = at_side
                .into_iter()
                .find(|(id, p)| self.beside == Some(*id) && !p.read(cx).has_draft(cx));
            let project = self.model.read(cx).task(task).map(|t| t.project_id);
            let panel = cx.new(|cx| ThreadPanel::new(task, window, cx).at_side());
            let owner = project.map(Scope::Project);
            self.beside = Some(self.add_tab(panel, owner, DockPlacement::Right, window, cx));
            // After adding, so that the dock is never empty.
            if let Some((id, old)) = last {
                self.closers.remove(&id);
                self.owned.remove(&id);
                self.dock
                    .update(cx, |area, cx| area.remove_panel(old, window, cx));
            }
        }
        self.dock.update(cx, |area, cx| {
            if !area.is_dock_open(DockPlacement::Right) {
                area.toggle_dock(DockPlacement::Right, window, cx);
            }
        });
        self.schedule_save(cx);
    }

    /// The threads in the right dock.
    fn side_threads(&self, cx: &Context<Self>) -> Vec<(PanelId, Entity<ThreadPanel>)> {
        let area = self.dock.read(cx);
        let Some(tree) = area.layout(DockPlacement::Right) else {
            return Vec::new();
        };
        tree.panels()
            .filter_map(|id| Some((id, area.panel(id)?.view().downcast().ok()?)))
            .collect()
    }

    /// Open the threads of `tasks` as tabs next to the Board, or side by side; the first then
    /// shares its pane with the Board. Other open threads move out of the way, next to the
    /// Board, so that the result is the same whatever was split before.
    fn open_threads(
        &mut self,
        tasks: &[TaskId],
        split: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for task in tasks {
            self.open_thread(*task, window, cx);
        }
        let ids: Vec<PanelId> = tasks
            .iter()
            .filter_map(|t| self.threads.get(t).copied())
            .collect();
        let Some(first) = ids.first().copied() else {
            return;
        };
        let board = self.board;
        let threads: Vec<PanelId> = self.threads.values().copied().collect();
        self.dock.update(cx, |area, cx| {
            let node_of = |area: &DockArea, id: PanelId| {
                area.layout(DockPlacement::Center)
                    .and_then(|tree| tree.find_panel_node(id))
            };
            let others: Vec<PanelId> = area
                .layout(DockPlacement::Center)
                .map(|tree| tree.panels().collect::<Vec<_>>())
                .unwrap_or_default()
                .into_iter()
                .filter(|id| threads.contains(id) && !ids.contains(id))
                .collect();
            for id in others.iter().chain(&ids) {
                let Some(node) = node_of(area, board) else {
                    return;
                };
                let target = InsertTarget::Tabs {
                    node,
                    ix: None,
                    activate: false,
                };
                area.move_panel(*id, target, window, cx);
            }
            if split {
                for (ix, beside) in arrange::splits(ids.len()).into_iter().enumerate() {
                    let (next_to, placement) = match beside {
                        Beside::RightOf(pane) => (pane, Placement::Right),
                        Beside::Below(pane) => (pane, Placement::Bottom),
                    };
                    let Some(node) = node_of(area, ids[next_to]) else {
                        return;
                    };
                    area.split_at(node, ids[ix + 1], placement, window, cx);
                }
            }
            area.select_panel(first, window, cx);
        });
        // The new panes have no size before they are laid out, so even them out after that.
        let panes = ids[..ids.len().min(arrange::MAX_PANES)].to_vec();
        let shown = tasks[0];
        cx.on_next_frame(window, move |this, window, cx| {
            if split {
                this.dock.update(cx, |area, cx| {
                    for (node, count) in splits_with(area, &panes) {
                        // Only the proportions count.
                        area.set_split_sizes(node, vec![px(1000.); count], window, cx);
                    }
                });
            }
            // Every pane reported its thread; the Projects view highlights the first.
            AppModel::report_view(CenterView::Thread(shown), true, cx);
            this.schedule_save(cx);
        });
    }

    /// Show `target` in a center tab, opening it if it is not open.
    fn open_target(&mut self, target: OpenTarget, window: &mut Window, cx: &mut Context<Self>) {
        if target == OpenTarget::Board {
            self.select_tab(self.board, window, cx);
            return;
        }
        // A workspace has one Graph, Stats and Settings page for all its projects.
        if let OpenTarget::ProjectSettings { project }
        | OpenTarget::Stats { project }
        | OpenTarget::History { project } = target
            && let Scope::Workspace(workspace) = self.model.read(cx).shown_scope(project)
        {
            match target {
                OpenTarget::ProjectSettings { .. } => {
                    let settings = OpenTarget::WorkspaceSettings { workspace };
                    self.open_target(settings, window, cx);
                }
                OpenTarget::Stats { .. } => {
                    let stats = OpenTarget::WorkspaceStats { workspace };
                    self.open_target(stats, window, cx);
                }
                // The Graph switches to the repository asked for.
                _ => {
                    self.model
                        .update(cx, |m, cx| m.show_repository(project, cx));
                    self.sync_project(window, cx);
                    let graph = OpenTarget::WorkspaceHistory { workspace };
                    self.open_target(graph.clone(), window, cx);
                    if let Some(panel) = self.graph_of(&graph) {
                        panel.update(cx, |p, cx| p.set_project(project, cx));
                    }
                }
            }
            return;
        }
        if let OpenTarget::WorkspaceSettings { workspace }
        | OpenTarget::WorkspaceHistory { workspace }
        | OpenTarget::WorkspaceStats { workspace } = target
        {
            self.model
                .update(cx, |m, cx| m.select_scope(workspace.into(), cx));
            self.sync_project(window, cx);
        }
        let project = self.target_project(&target, cx);
        self.show_project(project, window, cx);
        if let Some(id) = self.tabs.get(&target).copied()
            && self.select_tab(id, window, cx)
        {
            return;
        }
        let id = match &target {
            OpenTarget::File {
                project: p,
                path,
                rev,
            } => {
                let Some(root) = self.model.read(cx).project_root(*p) else {
                    return;
                };
                let (path, rev) = (path.clone(), rev.clone());
                let panel = cx.new(|cx| CodePanel::new(*p, root, path, rev, window, cx));
                self.add_center(panel, project, window, cx)
            }
            OpenTarget::Kept { task, path } => {
                let model = self.model.read(cx);
                let (Some(p), Some(dir)) = (
                    model.task(*task).map(|t| t.project_id),
                    model.kept_dir(*task),
                ) else {
                    return;
                };
                let (task, path) = (*task, path.clone());
                let panel = cx.new(|cx| CodePanel::kept(task, p, dir, path, window, cx));
                self.add_center(panel, project, window, cx)
            }
            OpenTarget::History { project: p } => {
                let p = *p;
                let panel = cx.new(|cx| HistoryPanel::new(p, None, window, cx));
                self.add_center(panel, project, window, cx)
            }
            OpenTarget::WorkspaceHistory { workspace } => {
                let w = *workspace;
                let Some(p) = self.model.read(cx).selected_project() else {
                    return;
                };
                let panel = cx.new(|cx| HistoryPanel::new(p, Some(w), window, cx));
                self.add_tab(panel, Some(w.into()), DockPlacement::Center, window, cx)
            }
            OpenTarget::Rebase { project: p, commit } => {
                let (p, commit) = (*p, commit.clone());
                let panel = cx.new(|cx| RebasePanel::new(p, commit, cx));
                let id = self.add_center(panel.clone(), project, window, cx);
                // For its keys.
                window.focus(&panel.focus_handle(cx), cx);
                id
            }
            OpenTarget::ProjectSettings { project: p } => {
                let p = *p;
                let panel = cx.new(|cx| ProjectSettingsPanel::new(p.into(), window, cx));
                self.add_center(panel, project, window, cx)
            }
            OpenTarget::Stats { project: p } => {
                let p = *p;
                let panel = cx.new(|cx| StatsPanel::new(p.into(), window, cx));
                self.add_center(panel, project, window, cx)
            }
            OpenTarget::WorkspaceStats { workspace } => {
                let w = *workspace;
                let panel = cx.new(|cx| StatsPanel::new(w.into(), window, cx));
                self.add_tab(panel, Some(w.into()), DockPlacement::Center, window, cx)
            }
            OpenTarget::WorkspaceSettings { workspace } => {
                let w = *workspace;
                let panel = cx.new(|cx| ProjectSettingsPanel::new(w.into(), window, cx));
                self.add_tab(panel, Some(w.into()), DockPlacement::Center, window, cx)
            }
            _ => {
                let t = target.clone();
                let panel = cx.new(|cx| DiffPanel::new(t, window, cx));
                self.add_center(panel, project, window, cx)
            }
        };
        self.tabs.insert(target, id);
    }

    /// Show a diff in the preview tab, creating it if needed. A target that has its own tab
    /// is selected there instead.
    fn preview(&mut self, target: OpenTarget, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.target_project(&target, cx);
        self.show_project(project, window, cx);
        if let Some(id) = self.tabs.get(&target).copied()
            && self.select_tab(id, window, cx)
        {
            return;
        }
        if let Some((id, panel)) = project.and_then(|p| self.preview.get(&p).cloned())
            && self.select_tab(id, window, cx)
        {
            panel.update(cx, |p, cx| p.set_target(target, cx));
            return;
        }
        let panel = cx.new(|cx| {
            let mut p = DiffPanel::new(target, window, cx);
            p.mark_preview();
            p
        });
        let id = self.add_center(panel.clone(), project, window, cx);
        if let Some(p) = project {
            self.preview.insert(p, (id, panel));
        }
    }

    /// Close the tab with `target`. The tab displayed before it comes back (`TabHistory`);
    /// after a rebase it is the Graph, which shows the result.
    fn close_target(&mut self, target: &OpenTarget, window: &mut Window, cx: &mut Context<Self>) {
        let project = self.target_project(target, cx);
        let preview = project
            .and_then(|p| self.preview.get(&p))
            .filter(|(_, panel)| panel.read(cx).target() == target)
            .map(|(id, _)| *id);
        let Some(id) = self.tabs.get(target).copied().or(preview) else {
            return;
        };
        self.close_tabs(id, CloseTabs::This, window, cx);
        if matches!(target, OpenTarget::Rebase { .. })
            && let Some(project) = project
            // One that finished while its project is hidden stays out of the way.
            && self
                .shown
                .as_ref()
                .is_some_and(|(_, projects)| projects.contains(&project))
        {
            self.open_target(OpenTarget::History { project }, window, cx);
        }
    }

    /// The Graph tab for `target`, in the dock or stashed.
    fn graph_of(&self, target: &OpenTarget) -> Option<Entity<HistoryPanel>> {
        let tab = self.owned.get(self.tabs.get(target)?)?;
        tab.view.view().downcast::<HistoryPanel>().ok()
    }

    /// Keep track of the displayed center tabs. Where one was closed, go back to the tab
    /// displayed before it; the dock chose the one next to it.
    fn sync_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut groups = Vec::new();
        if let Some(tree) = self.dock.read(cx).layout(DockPlacement::Center) {
            tree.root().walk(&mut |node| {
                if let PaneRef::Tabs { panels, active_ix } = node.kind()
                    && let Some(active) = panels.get(active_ix)
                {
                    groups.push(Group {
                        tabs: panels.to_vec(),
                        active: *active,
                    });
                }
            });
        }
        let hidden: Vec<PanelId> = self.stashed.values().flat_map(|s| s.tabs.clone()).collect();
        for tab in self.history.update(&groups, &hidden) {
            self.select_tab(tab, window, cx);
        }
    }

    /// Select a tab if the dock still holds it (the user may have closed it).
    fn select_tab(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let selected = self.dock.update(cx, |area, cx| {
            if area.panel(id).is_none() {
                return false;
            }
            area.select_panel(id, window, cx);
            true
        });
        if selected {
            self.history.note(id);
        }
        selected
    }

    /// Add a center tab; one with a project is hidden while another project is shown.
    fn add_center<P: Panel>(
        &mut self,
        panel: Entity<P>,
        project: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PanelId {
        self.add_tab(
            panel,
            project.map(Scope::Project),
            DockPlacement::Center,
            window,
            cx,
        )
    }

    fn add_tab<P: Panel>(
        &mut self,
        panel: Entity<P>,
        owner: Option<Scope>,
        placement: DockPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PanelId {
        let view = panel_handle(panel.clone());
        let id = view.panel_id(cx);
        self.closers.insert(id, closer(panel.clone()));
        if let Some(owner) = owner {
            self.own(panel, view.clone(), owner, placement);
        }
        self.dock.update(cx, |area, cx| {
            area.add_panel_view(view, placement, None, window, cx);
        });
        self.history.note(id);
        id
    }

    /// Record `panel` as a tab of `owner`, so it is hidden while something else is shown.
    fn own<P: Panel>(
        &mut self,
        panel: Entity<P>,
        view: Arc<dyn PanelView>,
        owner: impl Into<Scope>,
        placement: DockPlacement,
    ) {
        let id = PanelId::from(panel.entity_id());
        let remove = closer(panel);
        self.owned.insert(
            id,
            OwnedTab {
                owner: owner.into(),
                placement,
                view,
                remove,
            },
        );
    }

    /// Tell each Graph and thread tab whether it is in the center (only there does it report its view).
    /// True when one moved into the center.
    fn sync_placement(&self, cx: &mut Context<Self>) -> bool {
        let mut graphs = Vec::new();
        let mut threads = Vec::new();
        {
            let area = self.dock.read(cx);
            for placement in [
                DockPlacement::Center,
                DockPlacement::Left,
                DockPlacement::Right,
                DockPlacement::Bottom,
            ] {
                let Some(tree) = area.layout(placement) else {
                    continue;
                };
                for id in tree.panels() {
                    let Some(view) = area.panel(id).map(|v| v.view()) else {
                        continue;
                    };
                    let center = placement == DockPlacement::Center;
                    if let Ok(p) = view.clone().downcast::<HistoryPanel>() {
                        graphs.push((p, center));
                    } else if let Ok(p) = view.downcast::<ThreadPanel>() {
                        threads.push((p, center));
                    }
                }
            }
        }
        let mut entered = false;
        for (p, center) in graphs {
            entered |= p.update(cx, |p, cx| p.set_in_center(center, cx));
        }
        for (p, center) in threads {
            entered |= p.update(cx, |p, cx| p.set_in_center(center, cx));
        }
        entered
    }

    /// A click on a tab that is in front of its pane already: the dock does nothing, so
    /// have its panel report as if it had just been displayed.
    fn report_clicked(&self, panel: PanelId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = crate::tab_menu::front_in_center(self.dock.read(cx), panel) {
            AppModel::report_anew(cx, |cx| view.set_active(true, window, cx));
        }
    }

    /// Have the center's displayed tabs report their view again.
    fn report_center(&self, window: &mut Window, cx: &mut Context<Self>) {
        let mut shown = Vec::new();
        {
            let area = self.dock.read(cx);
            if let Some(tree) = area.layout(DockPlacement::Center) {
                tree.root().walk(&mut |node| {
                    if let PaneRef::Tabs { panels, active_ix } = node.kind()
                        && let Some(id) = panels.get(active_ix)
                        && let Some(view) = area.panel(*id)
                    {
                        shown.push(view.clone());
                    }
                });
            }
        }
        for view in shown {
            view.set_active(true, window, cx);
        }
    }

    /// Bring back the layout of the last run. False when there is none (or it is unusable),
    /// and the default layout should be built.
    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(saved) = layout::read() else {
            return false;
        };
        let model = self.model.clone();
        // A repository that is part of a project with several is shown as that project.
        let (saved, shown_as) = {
            let m = model.read(cx);
            let home = |p| m.home_among(p, saved.shown_workspace);
            let shown_as = saved
                .shown_workspace
                .filter(|w| m.workspace(*w).is_some())
                .or_else(|| saved.shown_project.and_then(home));
            (layout::regroup(&saved, &home), shown_as)
        };
        let Some(state) = ({
            let m = model.read(cx);
            layout::prune_dock(&saved.dock, &|s| layout::restorable(s, m))
        }) else {
            return false;
        };
        if let Err(e) = self
            .dock
            .update(cx, |area, cx| area.load(state, window, cx))
        {
            tracing::warn!("could not restore the layout: {e:#}");
            return false;
        }
        // Learn what the rebuilt tabs show.
        let placed: Vec<(Arc<dyn PanelView>, DockPlacement)> = {
            let area = self.dock.read(cx);
            [
                DockPlacement::Center,
                DockPlacement::Left,
                DockPlacement::Right,
                DockPlacement::Bottom,
            ]
            .into_iter()
            .flat_map(|placement| {
                area.layout(placement)
                    .map(|tree| tree.panels().collect::<Vec<_>>())
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(move |id| Some((area.panel(id)?.clone(), placement)))
            })
            .collect()
        };
        for (view, placement) in placed {
            self.adopt(view, placement, cx);
        }
        // The other projects' tabs wait outside the dock.
        let weak = self.dock.downgrade();
        for tab in &saved.stashed {
            if !layout::restorable(&tab.state, model.read(cx)) {
                continue;
            }
            let Some(view) = layout::build(&tab.state, weak.clone(), window, cx) else {
                continue;
            };
            let id = view.panel_id(cx);
            self.adopt(view, tab.placement, cx);
            if let Some(owner) = self.owned.get(&id).map(|t| t.owner) {
                let stash = self.stashed.entry(owner).or_default();
                stash.tabs.push(id);
                if tab.active {
                    stash.active.push(id);
                }
            }
        }
        self.shown_project = saved
            .shown_project
            .filter(|p| model.read(cx).project(*p).is_some());
        let workspace = shown_as;
        model.update(cx, |m, cx| {
            if let Some(w) = workspace {
                m.select_scope(w.into(), cx);
            }
            if let Some(p) = self.shown_project {
                m.select_project(p, cx);
            }
        });
        // A Graph rebuilt in a side dock may have reported its view already: tell it where
        // it is and have it follow the selection.
        self.sync_placement(cx);
        self.retarget_side_graphs(cx);
        // Something else is shown than was saved (a workspace deleted since, or one the shown
        // repository joined): the tabs are sorted out by `sync_project`.
        if self.shown_project.is_some() && workspace == saved.shown_workspace {
            let m = model.read(cx);
            // A layout from before may have a project's own tabs open in a workspace, or
            // another project's at a side: then `sync_project` has to sort the tabs.
            let scope = m.scope();
            let out_of_place = self.owned.iter().any(|(id, tab)| {
                Some(tab.owner) != scope
                    && of_its_scope_alone(&tab.view)
                    && self.dock.read(cx).panel(*id).is_some()
            });
            self.shown = scope
                .filter(|_| !out_of_place)
                .map(|s| (s, m.scope_projects(s)));
            self.shown_project = m.selected_project();
        }
        // Have the center's top tabs report, so the Projects view and the rail highlight
        // what the middle shows.
        self.report_center(window, cx);
        true
    }

    /// Close tabs of the group holding `panel` (its right-click menu). Tabs that may not be
    /// closed stay.
    fn close_tabs(
        &mut self,
        panel: PanelId,
        which: CloseTabs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut group = Vec::new();
        {
            let area = self.dock.read(cx);
            for placement in [
                DockPlacement::Center,
                DockPlacement::Bottom,
                DockPlacement::Left,
                DockPlacement::Right,
            ] {
                if let Some(tree) = area.layout(placement) {
                    tree.root().walk(&mut |node| {
                        if let PaneRef::Tabs { panels, .. } = node.kind()
                            && panels.contains(&panel)
                        {
                            group = panels.to_vec();
                        }
                    });
                }
            }
        }
        for id in which.select(&group, panel) {
            let closable = self.dock.read(cx).panel(id).is_some_and(|v| v.closable(cx));
            if let (true, Some(close)) = (closable, self.closers.get(&id).cloned()) {
                self.dock.update(cx, |area, cx| close(area, window, cx));
                self.closers.remove(&id);
            }
        }
    }

    /// Fill in the bookkeeping for a tab the dock rebuilt.
    fn adopt(
        &mut self,
        view: Arc<dyn PanelView>,
        placement: DockPlacement,
        cx: &mut Context<Self>,
    ) {
        let id = view.panel_id(cx);
        let any = view.view();
        let task_project =
            |t: TaskId, cx: &Context<Self>| self.model.read(cx).task(t).map(|t| t.project_id);
        if any.clone().downcast::<BoardPanel>().is_ok() {
            self.board = id;
        } else if any.clone().downcast::<InspectorPanel>().is_ok() {
            self.inspector = id;
        } else if let Ok(term) = any.clone().downcast::<TerminalPanel>() {
            if term.read(cx).is_shell() {
                self.shell = id;
            }
        } else if let Ok(p) = any.clone().downcast::<ThreadPanel>() {
            self.closers.insert(id, closer(p.clone()));
            let task = p.read(cx).task();
            if placement == DockPlacement::Right {
                p.update(cx, |p, cx| p.set_in_center(false, cx));
                self.beside = Some(id);
            } else {
                self.threads.insert(task, id);
            }
            if let Some(project) = task_project(task, cx) {
                self.own(p, view, project, placement);
            }
        } else if let Ok(p) = any.clone().downcast::<CodePanel>() {
            self.closers.insert(id, closer(p.clone()));
            let target = p.read(cx).target();
            if let Some(project) = self.target_project(&target, cx) {
                self.own(p, view, project, placement);
            }
            self.tabs.insert(target, id);
        } else if let Ok(p) = any.clone().downcast::<HistoryPanel>() {
            self.closers.insert(id, closer(p.clone()));
            let (scope, target) = {
                let graph = p.read(cx);
                (graph.scope(), graph.target())
            };
            self.own(p, view, scope, placement);
            // The dock's before a stashed one.
            self.tabs.entry(target).or_insert(id);
        } else if let Ok(p) = any.clone().downcast::<RebasePanel>() {
            self.closers.insert(id, closer(p.clone()));
            let target = p.read(cx).target();
            if let Some(project) = self.target_project(&target, cx) {
                self.own(p, view, project, placement);
            }
            self.tabs.insert(target, id);
        } else if let Ok(p) = any.clone().downcast::<ProjectSettingsPanel>() {
            self.closers.insert(id, closer(p.clone()));
            let scope = p.read(cx).scope();
            self.own(p, view, scope, placement);
            self.tabs.insert(ProjectSettingsPanel::target_of(scope), id);
        } else if let Ok(p) = any.clone().downcast::<StatsPanel>() {
            self.closers.insert(id, closer(p.clone()));
            let (scope, target) = {
                let stats = p.read(cx);
                (stats.scope(), stats.target())
            };
            self.own(p, view, scope, placement);
            self.tabs.entry(target).or_insert(id);
        } else if let Ok(p) = any.downcast::<DiffPanel>() {
            self.closers.insert(id, closer(p.clone()));
            let (target, preview) = {
                let d = p.read(cx);
                (d.target().clone(), d.is_preview())
            };
            let project = self.target_project(&target, cx);
            if preview && let Some(project) = project {
                self.preview.insert(project, (id, p.clone()));
            } else if !preview {
                self.tabs.insert(target, id);
            }
            if let Some(project) = project {
                self.own(p, view, project, placement);
            }
        }
    }

    /// Save the layout shortly (several changes in a row are saved once).
    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(500))
                .await;
            let _ = this.update(cx, |this, cx| this.save(cx));
        }));
    }

    /// Write the current layout: the dock as it is, plus the other projects' hidden tabs.
    fn save(&mut self, cx: &mut Context<Self>) {
        self.save_task = None;
        let Some(dock) = layout::prune_dock(&self.dock.read(cx).dump(cx), &layout::savable) else {
            return;
        };
        let mut stashed = Vec::new();
        for stash in self.stashed.values() {
            for id in &stash.tabs {
                let Some(tab) = self.owned.get(id) else {
                    continue;
                };
                let state = tab.view.dump(cx);
                if layout::savable(&state) {
                    stashed.push(layout::SavedTab {
                        state,
                        placement: tab.placement,
                        active: stash.active.contains(id),
                    });
                }
            }
        }
        let shown_workspace = match self.shown {
            Some((Scope::Workspace(w), _)) => Some(w),
            _ => None,
        };
        layout::write(&layout::new_layout(
            dock,
            self.shown_project,
            shown_workspace,
            stashed,
        ));
    }

    /// The project a center tab for `target` belongs to.
    fn target_project(&self, target: &OpenTarget, cx: &Context<Self>) -> Option<ProjectId> {
        match target {
            OpenTarget::File { project, .. }
            | OpenTarget::WorkingDiff { project, .. }
            | OpenTarget::CommitDiff { project, .. }
            | OpenTarget::History { project }
            | OpenTarget::Rebase { project, .. }
            | OpenTarget::ProjectSettings { project }
            | OpenTarget::Stats { project } => Some(*project),
            OpenTarget::TaskDiff { task } | OpenTarget::Kept { task, .. } => {
                self.model.read(cx).task(*task).map(|t| t.project_id)
            }
            OpenTarget::Board
            | OpenTarget::WorkspaceSettings { .. }
            | OpenTarget::WorkspaceHistory { .. }
            | OpenTarget::WorkspaceStats { .. } => None,
        }
    }

    /// Make `project` the selected one (if given), so its tab opens among its siblings.
    fn show_project(
        &mut self,
        project: Option<ProjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = project
            && self.model.read(cx).selected_project() != Some(p)
        {
            self.model.update(cx, |m, cx| m.select_project(p, cx));
            self.sync_project(window, cx);
        }
    }

    /// Show only the tabs of the selected project, or of the selected workspace and its
    /// projects: stash the others, restore its own.
    fn sync_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Before anything is stashed: a repository may just have become one of several.
        if let Some((project, workspace)) = self.model.update(cx, |m, _| m.take_grown()) {
            self.grow_tabs(project, workspace, window, cx);
        }
        self.drop_grouped_tabs(window, cx);
        let (Some(scope), Some(project)) = ({
            let m = self.model.read(cx);
            (m.scope(), m.selected_project())
        }) else {
            return;
        };
        let projects = self.model.read(cx).scope_projects(scope);
        let shown = Some((scope, projects.clone()));
        if self.shown_project != Some(project) || self.shown != shown {
            self.retarget_side_graphs(cx);
        }
        if self.shown_project != Some(project) {
            self.shown_project = Some(project);
            self.schedule_save(cx);
        }
        if self.shown == shown {
            return;
        }
        // An error in the title bar is about what was shown when it happened.
        if self.shown.as_ref().map(|(s, _)| *s) != Some(scope) {
            self.error = None;
        }
        self.shown = shown;
        let visible = |tab: &OwnedTab| {
            tab_visible(tab.owner, of_its_scope_alone(&tab.view), scope, &projects)
        };

        // Every tab in the center and bottom, and each tab group's active one. Of the right
        // dock, only the threads change with the project.
        let at_side: Vec<PanelId> = self.side_threads(cx).into_iter().map(|t| t.0).collect();
        for id in &at_side {
            if let Some(tab) = self.owned.get_mut(id) {
                tab.placement = DockPlacement::Right;
            }
        }
        let (mut in_dock, actives) = {
            let area = self.dock.read(cx);
            let mut ids = Vec::new();
            let mut actives = Vec::new();
            for placement in [
                DockPlacement::Center,
                DockPlacement::Bottom,
                DockPlacement::Right,
            ] {
                if let Some(tree) = area.layout(placement) {
                    if placement != DockPlacement::Right {
                        ids.extend(tree.panels());
                    }
                    tree.root().walk(&mut |node| {
                        if let PaneRef::Tabs { panels, active_ix } = node.kind()
                            && let Some(id) = panels.get(active_ix)
                        {
                            actives.push(*id);
                        }
                    });
                }
            }
            (ids, actives)
        };
        in_dock.extend(at_side);
        // They may have been dragged to a side dock: take them out of there too.
        for (id, placement) in self.scoped_tabs_at_sides(cx) {
            if let Some(tab) = self.owned.get_mut(&id) {
                tab.placement = placement;
                if !in_dock.contains(&id) {
                    in_dock.push(id);
                }
            }
        }
        // Forget tabs the user closed (neither in the dock nor stashed).
        let stashed: Vec<PanelId> = self.stashed.values().flat_map(|s| s.tabs.clone()).collect();
        self.owned
            .retain(|id, _| in_dock.contains(id) || stashed.contains(id));

        // Take out every tab that belongs elsewhere.
        let leaving: Vec<PanelId> = in_dock
            .iter()
            .copied()
            .filter(|id| self.owned.get(id).is_some_and(|t| !visible(t)))
            .collect();
        for id in &leaving {
            let tab = &self.owned[id];
            let stash = self.stashed.entry(tab.owner).or_default();
            stash.tabs.push(*id);
            if actives.contains(id) {
                stash.active.push(*id);
            }
            let remove = tab.remove.clone();
            self.dock.update(cx, |area, cx| remove(area, window, cx));
        }

        // Bring back the tabs that belong here, then the tabs that were active.
        let mut back = Stash::default();
        let owners = projects.iter().copied().map(Scope::Project);
        for owner in std::iter::once(scope).chain(owners) {
            if let Some(mut stash) = self.stashed.remove(&owner) {
                let shows = |id: &PanelId| self.owned.get(id).is_none_or(visible);
                let (tabs, kept): (Vec<_>, Vec<_>) = stash.tabs.into_iter().partition(shows);
                let (active, kept_active) = stash.active.into_iter().partition::<Vec<_>, _>(shows);
                back.tabs.extend(tabs);
                back.active.extend(active);
                if !kept.is_empty() {
                    stash.tabs = kept;
                    stash.active = kept_active;
                    self.stashed.insert(owner, stash);
                }
            }
        }
        for id in &back.tabs {
            if let Some(tab) = self.owned.get(id) {
                let (view, placement) = (tab.view.clone(), tab.placement);
                self.dock.update(cx, |area, cx| {
                    area.add_panel_view(view, placement, None, window, cx)
                });
            }
        }
        for (placement, fallback) in [
            (DockPlacement::Center, self.board),
            (DockPlacement::Bottom, self.shell),
        ] {
            // One that stays (between a workspace and its projects) keeps its place.
            let active = actives
                .iter()
                .filter(|id| !leaving.contains(id))
                .chain(&back.active)
                .copied()
                .find(|id| self.owned.get(id).map(|t| t.placement) == Some(placement))
                .unwrap_or(fallback);
            self.select_tab(active, window, cx);
        }
        // Adding a thread at the right displayed it: go back to what was displayed there.
        let at_right = |id: &PanelId| {
            self.owned
                .get(id)
                .is_some_and(|t| t.placement == DockPlacement::Right)
        };
        if back.tabs.iter().any(at_right) {
            let shown = back.active.iter().copied().find(at_right);
            let stays = actives.iter().copied().find(|id| {
                !leaving.contains(id)
                    && self
                        .dock
                        .read(cx)
                        .layout(DockPlacement::Right)
                        .is_some_and(|tree| tree.find_panel_node(*id).is_some())
            });
            let show = shown.or(stays).unwrap_or(self.inspector);
            self.select_tab(show, window, cx);
        }
        self.schedule_save(cx);
    }

    /// `project` got more repositories: its Graph, Stats and settings tabs become those of
    /// `workspace`, where they are.
    fn grow_tabs(
        &mut self,
        project: ProjectId,
        workspace: WorkspaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (from, to) = (Scope::Project(project), Scope::Workspace(workspace));
        let tabs: Vec<(PanelId, Arc<dyn PanelView>)> = self
            .owned
            .iter()
            .filter(|(_, t)| t.owner == from && of_its_scope_alone(&t.view))
            .map(|(id, t)| (*id, t.view.clone()))
            .collect();
        for (id, view) in &tabs {
            let view = view.view();
            let target = if let Ok(p) = view.clone().downcast::<HistoryPanel>() {
                p.update(cx, |p, cx| {
                    p.show(Some(workspace), project, cx);
                    p.target()
                })
            } else if let Ok(p) = view.clone().downcast::<StatsPanel>() {
                p.update(cx, |p, cx| {
                    p.set_scope(to, cx);
                    p.target()
                })
            } else if let Ok(p) = view.downcast::<ProjectSettingsPanel>() {
                p.update(cx, |p, cx| p.set_scope(to, window, cx));
                ProjectSettingsPanel::target_of(to)
            } else {
                continue;
            };
            if let Some(tab) = self.owned.get_mut(id) {
                tab.owner = to;
            }
            self.tabs.retain(|_, t| t != id);
            self.tabs.insert(target, *id);
        }
        let moved = |id: &PanelId| tabs.iter().any(|(t, _)| t == id);
        if let Some(stash) = self.stashed.get_mut(&from) {
            let (gone, kept): (Vec<_>, Vec<_>) = stash.tabs.iter().partition(|id| moved(id));
            let (gone_active, kept_active): (Vec<_>, Vec<_>) =
                stash.active.iter().partition(|id| moved(id));
            (stash.tabs, stash.active) = (kept, kept_active);
            let stash = self.stashed.entry(to).or_default();
            stash.tabs.extend(gone);
            stash.active.extend(gone_active);
        }
        // The displayed one says what it shows now.
        self.report_center(window, cx);
        self.schedule_save(cx);
    }

    /// Close the Graph, Stats and settings tabs of repositories that are part of a project
    /// with several: only that one has these.
    fn drop_grouped_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let m = self.model.read(cx);
        let gone: Vec<PanelId> = self
            .owned
            .iter()
            .filter(|(_, t)| {
                matches!(t.owner, Scope::Project(p) if m.home_of(p).is_some())
                    && of_its_scope_alone(&t.view)
            })
            .map(|(id, _)| *id)
            .collect();
        if gone.is_empty() {
            return;
        }
        for id in &gone {
            if let Some(tab) = self.owned.remove(id)
                && self.dock.read(cx).panel(*id).is_some()
            {
                self.dock
                    .update(cx, |area, cx| (tab.remove)(area, window, cx));
            }
            self.closers.remove(id);
        }
        for stash in self.stashed.values_mut() {
            stash.tabs.retain(|id| !gone.contains(id));
            stash.active.retain(|id| !gone.contains(id));
        }
        self.tabs.retain(|_, id| !gone.contains(id));
        self.schedule_save(cx);
    }

    /// The tabs of one scope alone in the side docks, with where they are.
    fn scoped_tabs_at_sides(&self, cx: &Context<Self>) -> Vec<(PanelId, DockPlacement)> {
        let area = self.dock.read(cx);
        let mut found = Vec::new();
        for placement in [DockPlacement::Left, DockPlacement::Right] {
            let Some(tree) = area.layout(placement) else {
                continue;
            };
            for id in tree.panels() {
                if area.panel(id).is_some_and(of_its_scope_alone) {
                    found.push((id, placement));
                }
            }
        }
        found
    }

    /// A Graph docked at a side shows the selected project, and is the Graph of what is
    /// selected (the center and bottom tabs are swapped per scope instead; the side docks
    /// stay).
    fn retarget_side_graphs(&mut self, cx: &mut Context<Self>) {
        let (Some(scope), Some(project)) = ({
            let m = self.model.read(cx);
            (m.scope(), m.selected_project())
        }) else {
            return;
        };
        let workspace = match scope {
            Scope::Workspace(w) => Some(w),
            Scope::Project(_) => None,
        };
        let mut graphs = Vec::new();
        {
            let area = self.dock.read(cx);
            for placement in [DockPlacement::Left, DockPlacement::Right] {
                let Some(tree) = area.layout(placement) else {
                    continue;
                };
                for id in tree.panels() {
                    if let Some(view) = area.panel(id)
                        && let Ok(p) = view.view().downcast::<HistoryPanel>()
                    {
                        graphs.push((id, p));
                    }
                }
            }
        }
        for (id, panel) in graphs {
            let old = panel.read(cx).target();
            let new = panel.update(cx, |p, cx| {
                p.show(workspace, project, cx);
                p.target()
            });
            if let Some(tab) = self.owned.get_mut(&id) {
                tab.owner = scope;
            }
            if old != new && self.tabs.get(&old) == Some(&id) {
                self.tabs.remove(&old);
            }
            // A Graph of that scope elsewhere keeps the rail's button; a closed one does not.
            let taken = self.tabs.get(&new).is_some_and(|other| {
                self.dock.read(cx).panel(*other).is_some()
                    || self.stashed.values().any(|s| s.tabs.contains(other))
            });
            if !taken {
                self.tabs.insert(new, id);
            }
        }
    }

    /// The folder to add is not a git repository: offer to make it one.
    fn ask_init_repo(
        &mut self,
        path: std::path::PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let first_commit = crate::workspace_dialogs::first_commit_note(&path);
        let this = cx.entity().downgrade();
        let model = self.model.clone();
        let shown = path.display().to_string();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let theme = cx.theme().clone();
            let body = div()
                .flex()
                .flex_col()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .child(shown.clone()),
                )
                .child(
                    "This folder is not a git repository. Halyard needs one: every task works \
                     on its own branch, in its own worktree.",
                )
                .child(first_commit);
            let (this, model, path) = (this.clone(), model.clone(), path.clone());
            alert
                .title(format!("Initialize a git repository in {name}?"))
                .child(body)
                .show_cancel(true)
                .ok_text("Initialize repository")
                .on_ok(move |_, window, cx| {
                    let res = model.update(cx, |m, cx| m.init_repo_and_add(&path, cx));
                    let _ = this.update(cx, |this, cx| {
                        this.error = res.err().map(|e| format!("{e:#}"));
                        cx.notify();
                    });
                    window.refresh();
                    true
                })
        });
    }

    /// "Remove project…": confirm, then remove it from Halyard, with all its repositories.
    fn ask_remove_project(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let Some(name) = model.scope_name(scope) else {
            return;
        };
        let projects = model.scope_projects(scope);
        let several = projects.len() > 1;
        // A repository another project has too stays (old data).
        let (whole, gone, stay) = match scope {
            Scope::Workspace(id) => {
                let (gone, stay) = model.removal_of(id);
                ((several || !stay.is_empty()).then_some(id), gone, stay)
            }
            Scope::Project(_) => (None, projects.clone(), Vec::new()),
        };
        let Some(&first) = projects.first() else {
            return;
        };
        let repo_name = |p: ProjectId| {
            model
                .project(p)
                .map(|p| orch_runtime::folder_name(&p.root))
                .unwrap_or_default()
        };
        let mut count = 0;
        let mut running = Vec::new();
        let mut unmerged = Vec::new();
        for &p in &projects {
            let tasks = model.tasks_of(p);
            running.extend(
                tasks
                    .iter()
                    .filter(|t| t.state == TaskState::Running)
                    .map(|t| match several {
                        true => format!("{}: {}", repo_name(p), t.title),
                        false => t.title.clone(),
                    }),
            );
            if gone.contains(&p) {
                count += tasks.len();
                unmerged.extend(
                    model
                        .unmerged_branches(p)
                        .into_iter()
                        .map(|(title, branch)| (several.then(|| repo_name(p)), title, branch)),
                );
            }
        }
        let orchestrator = model.orchestrator_alive(scope, cx)
            || projects
                .iter()
                .any(|p| model.orchestrator_alive((*p).into(), cx));
        let beside = model
            .running_beside(scope, &projects, cx)
            .filter(|_| !orchestrator);
        let blockers = removal_blockers(orchestrator, beside.as_deref(), &running, several);
        let names = |list: &[ProjectId]| list.iter().map(|p| repo_name(*p)).collect::<Vec<_>>();
        let about = match whole {
            Some(_) => removal_of_several(&names(&gone), &names(&stay), count),
            None => removal_of_one(count),
        };
        let cleans = !gone.is_empty();
        let clean = Rc::new(Cell::new(true));
        let this = cx.entity().downgrade();
        let model = self.model.clone();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let theme = cx.theme().clone();
            let blocked = !blockers.is_empty();
            let mut body = div()
                .flex()
                .flex_col()
                .gap_2()
                .text_sm()
                .child(about.clone());
            if blocked {
                for b in &blockers {
                    body = body.child(div().text_color(theme.danger).child(b.clone()));
                }
            } else if cleans {
                let c = clean.clone();
                body = body.child(
                    Checkbox::new("remove-clean-git")
                        .checked(clean.get())
                        .label("Also delete the task worktrees and their halyard/\u{2026} branches")
                        .on_click(move |checked, window, _| {
                            c.set(*checked);
                            window.refresh();
                        }),
                );
                if clean.get() && !unmerged.is_empty() {
                    let mut list = div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .pl_6()
                        .text_color(theme.warning)
                        .child("These branches were never merged; their work is deleted:");
                    for (repo, title, branch) in &unmerged {
                        list = list.child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .children(repo.clone().map(|r| div().child(r)))
                                .child(
                                    div()
                                        .font_family(theme.mono_font_family.clone())
                                        .child(branch.clone()),
                                )
                                .child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(title.clone()),
                                ),
                        );
                    }
                    body = body.child(list);
                }
            }
            let (this, model, clean) = (this.clone(), model.clone(), clean.clone());
            let alert = alert
                .title(format!("Remove {name} from Halyard?"))
                .child(body)
                .show_cancel(true);
            if blocked {
                alert.ok_text("Close").show_cancel(false)
            } else {
                alert
                    .ok_text("Remove project")
                    .ok_variant(ButtonVariant::Danger)
                    .on_ok(move |_, window, cx| {
                        let res = model.update(cx, |m, cx| match whole {
                            Some(id) => m.remove_with_repositories(id, clean.get(), cx),
                            None => m.remove_project(first, clean.get(), cx),
                        });
                        let _ = this.update(cx, |this, cx| {
                            this.error = match res {
                                Ok(problems) if problems.is_empty() => None,
                                Ok(problems) => Some(format!(
                                    "Project removed, but cleanup was incomplete: {}",
                                    problems.join("; ")
                                )),
                                Err(e) => Some(format!("{e:#}")),
                            };
                            cx.notify();
                        });
                        window.refresh();
                        true
                    })
            }
        });
    }

    /// Close every tab of a removed project or workspace, in the dock or stashed.
    fn drop_tabs(&mut self, owner: Scope, window: &mut Window, cx: &mut Context<Self>) {
        self.stashed.remove(&owner);
        let gone: Vec<PanelId> = self
            .owned
            .iter()
            .filter(|(_, t)| t.owner == owner)
            .map(|(id, _)| *id)
            .collect();
        for id in &gone {
            if let Some(tab) = self.owned.remove(id)
                && self.dock.read(cx).panel(*id).is_some()
            {
                self.dock
                    .update(cx, |area, cx| (tab.remove)(area, window, cx));
            }
            self.closers.remove(id);
        }
        self.threads.retain(|_, id| !gone.contains(id));
        self.tabs.retain(|_, id| !gone.contains(id));
        self.orchestrator_terms.remove(&owner);
        self.sync_project(window, cx);
        self.schedule_save(cx);
    }

    /// Start the orchestrator of the selected project or workspace in a bottom terminal tab.
    fn start_orchestrator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(scope) = self.model.read(cx).scope() {
            self.run_orchestrator(scope, None, window, cx);
        }
    }

    /// Show the scope's orchestrator, starting a new session if none is running. A `goal`
    /// goes with the new session's instructions; a running one is asked with [`Self::ask`].
    fn run_orchestrator(
        &mut self,
        scope: Scope,
        goal: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        if let Some(term) = self.orchestrator_terms.get(&scope).cloned() {
            if self.model.read(cx).orchestrator_alive(scope, cx) {
                // Running: show its tab where it is, or again at the bottom if it was closed.
                if !self.select_tab(PanelId::from(term.entity_id()), window, cx) {
                    self.add_tab(term.clone(), Some(scope), DockPlacement::Bottom, window, cx);
                }
                term.read(cx).focus_handle_clone().focus(window, cx);
                cx.notify();
                return;
            }
            // Its CLI has exited: the new session gets a new tab.
            self.orchestrator_terms.remove(&scope);
            let id = PanelId::from(term.entity_id());
            if let Some(close) = self.closers.remove(&id) {
                self.dock.update(cx, |area, cx| close(area, window, cx));
            }
            self.owned.remove(&id);
        }
        // Two orchestrators in one repository would plan conflicting work.
        let beside = {
            let m = self.model.read(cx);
            m.running_beside(scope, &m.scope_projects(scope), cx)
        };
        if let Some(other) = beside {
            self.error = Some(format!(
                "The orchestrator of {other} is running and works on the same repository. \
                 Quit it first"
            ));
            cx.notify();
            return;
        }
        let goal = goal.unwrap_or_default();
        match self
            .model
            .update(cx, |m, _| m.orchestrator_spawn(scope, goal))
        {
            Ok(spawn) => {
                let m = self.model.read(cx);
                let title = if m.several(scope) {
                    format!(
                        "Orchestrator \u{b7} {}",
                        m.scope_name(scope).unwrap_or_default()
                    )
                } else {
                    "Orchestrator".to_string()
                };
                let prompt = m.orchestrator_prompt(scope);
                let term =
                    cx.new(|cx| TerminalPanel::orchestrator(scope, title, spawn, prompt, cx));
                self.orchestrator_terms.insert(scope, term.clone());
                self.model.update(cx, |m, _| m.set_terminal(scope, &term));
                self.add_tab(term.clone(), Some(scope), DockPlacement::Bottom, window, cx);
                term.read(cx).focus_handle_clone().focus(window, cx);
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    /// "Start orchestrator · <agent>": starts the chosen orchestrator agent; the arrow
    /// picks another agent, remembers it and starts it.
    fn start_button(
        &self,
        scope: Scope,
        current: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let names: Vec<String> = self
            .model
            .read(cx)
            .agents()
            .into_iter()
            .map(|a| a.name)
            .collect();
        let current = current.to_string();
        let this = cx.entity().downgrade();
        DropdownButton::new("start-orchestrator")
            .primary()
            .small()
            .button(
                Button::new("start-orchestrator-main")
                    .label(format!("Start orchestrator \u{b7} {current}"))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.start_orchestrator(window, cx)),
                    ),
            )
            .menu_accessibility_label("Choose the orchestrator agent")
            .dropdown_menu(move |mut menu, _, _| {
                menu = menu.label("Start with");
                for name in &names {
                    let (this, name) = (this.clone(), name.clone());
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(name == current)
                            .on_click(move |_, window, cx| {
                                let name = name.clone();
                                let _ = this.update(cx, |this, cx| {
                                    this.start_with(scope, &name, window, cx)
                                });
                            }),
                    );
                }
                menu.separator()
                    .item(
                        PopupMenuItem::new("Connect AIs\u{2026}").on_click(|_, window, cx| {
                            crate::settings_dialog::open_at(
                                crate::settings_dialog::Section::Agents,
                                window,
                                cx,
                            )
                        }),
                    )
            })
    }

    /// Make `agent` the scope's orchestrator agent, then start it.
    fn start_with(
        &mut self,
        scope: Scope,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = self
            .model
            .update(cx, |m, cx| m.set_orchestrator_agent(scope, agent, cx))
        {
            self.error = Some(format!("{e:#}"));
            cx.notify();
            return;
        }
        self.start_orchestrator(window, cx);
    }

    /// Tell the orchestrator shown to plan a note now (a new session if none runs).
    fn hand_over(&mut self, note: TaskId, window: &mut Window, cx: &mut Context<Self>) {
        let (scope, text) = {
            let m = self.model.read(cx);
            let (Some(scope), Some(t)) = (m.scope(), m.task(note)) else {
                return;
            };
            let label = m.task_label(t);
            let text = format!(
                "Pick up my note {label} \"{}\" next (note id {note}): create its task now, and \
                 let it wait for running tasks that could touch the same files.",
                t.title
            );
            (scope, text)
        };
        self.ask(scope, Ask::Note(note), text, window, cx);
    }

    /// Ask the scope's orchestrator something: a new session if none runs, else as a line in
    /// its terminal. That is refused when Return could do something else there; the user is
    /// told, at once or when it turns out before Return.
    fn ask(
        &mut self,
        scope: Scope,
        ask: Ask,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.read(cx).orchestrator_alive(scope, cx) {
            self.run_orchestrator(scope, Some(text), window, cx);
            let failed = self.error.take();
            self.asked(scope, ask, failed, cx);
            return;
        }
        if self.asking.contains(&(scope, ask)) {
            // A double click.
            return;
        }
        // A wrap-up before quitting can be for a project that is not shown.
        if self.shows(scope) {
            self.run_orchestrator(scope, None, window, cx);
        }
        match self.model.update(cx, |m, cx| m.send_line(scope, &text, cx)) {
            Ok(sending) => {
                self.asking.push((scope, ask));
                cx.spawn_in(window, async move |this, cx| {
                    let sent = sending.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.asking.retain(|a| *a != (scope, ask));
                        let failed = sent.err().map(|b| nudge::left_standing(b).to_string());
                        this.answer(scope, ask, failed, window, cx);
                    });
                })
                .detach();
            }
            Err(blocked) => {
                let quitting = self
                    .quit_after
                    .as_ref()
                    .is_some_and(|q| q.contains_key(&scope));
                let why = nudge::refusal(blocked, ask.again(quitting));
                self.answer(scope, ask, Some(why), window, cx);
            }
        }
    }

    /// A line for a running orchestrator was sent, or why not. Then its tab is shown, unless
    /// the user is still at another project that could not wrap up.
    fn answer(
        &mut self,
        scope: Scope,
        ask: Ask,
        failed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let others = self.quit_after.iter().flatten();
        let busy = others
            .filter(|(s, _)| **s != scope)
            .any(|(_, why)| why.is_some());
        if failed.is_some() && !busy && self.model.read(cx).orchestrator_alive(scope, cx) {
            self.model.update(cx, |m, cx| m.select_scope(scope, cx));
            self.sync_project(window, cx);
            self.run_orchestrator(scope, None, window, cx);
        }
        self.asked(scope, ask, failed, cx);
    }

    /// Note what came of [`Self::ask`]: an error is shown in the title bar, that of a wrap-up
    /// before quitting next to its buttons.
    fn asked(&mut self, scope: Scope, ask: Ask, failed: Option<String>, cx: &mut Context<Self>) {
        let quitting = self.quit_after.as_mut().and_then(|q| q.get_mut(&scope));
        match (ask, quitting) {
            (Ask::WrapUp, Some(why)) => *why = failed,
            (Ask::Note(note), _) if failed.is_none() => {
                self.model.update(cx, |m, cx| m.set_handed_over(note, cx));
            }
            _ if failed.is_some() => self.error = failed,
            _ => {}
        }
        cx.notify();
    }

    /// Whether the scope's own tabs are among those shown now.
    fn shows(&self, scope: Scope) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|(shown, projects)| tab_visible(scope, false, *shown, projects))
    }

    /// Send the scope's wrap-up request to its orchestrator (a new session if none runs).
    fn wrap_up(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.model.read(cx).wrap_up_prompt(scope);
        self.ask(scope, Ask::WrapUp, prompt, window, cx);
    }

    /// Ask those for their wrap-up before quitting that have not been, or could not be.
    fn wrap_up_before_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut scopes = Vec::new();
        for (scope, why) in self.quit_after.iter_mut().flatten() {
            if why.take().is_some() {
                scopes.push(*scope);
            }
        }
        for scope in scopes {
            self.wrap_up(scope, window, cx);
        }
    }

    /// Ask the scope's running orchestrator for a status update. Unlike a wrap-up, one
    /// that has exited is not started anew for this.
    fn ask_status(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.read(cx).orchestrator_alive(scope, cx) {
            self.ask(scope, Ask::Status, STATUS_PROMPT.into(), window, cx);
        }
    }

    /// Quit, but first say so when agents are working, and offer a wrap-up when an
    /// orchestrator did work since its last one. A second Quit while wrap-ups run quits at
    /// once.
    fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The title bar shows how a wrap-up goes; the settings would cover it.
        crate::settings_dialog::close(window, cx);
        if self.quit_after.is_some() {
            self.ask_quit(false, window, cx);
        } else {
            self.ask_while_working(false, window, cx);
        }
    }

    /// Restart into the new build: as quitting. Unless the user just `clicked`, it leaves an
    /// open dialog and a running wrap-up alone.
    fn request_update(&mut self, clicked: bool, window: &mut Window, cx: &mut Context<Self>) {
        crate::settings_dialog::close(window, cx);
        if !clicked && (self.quit_after.is_some() || window.has_active_dialog(cx)) {
            return;
        }
        self.ask_while_working(true, window, cx);
    }

    fn close_quit_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.quit_dialog.take() {
            window.close_dialog_by_id(dialog, cx);
        }
    }

    /// Go on quitting or updating; when tasks are being worked on, in any project, only after
    /// the user agrees that their agents stop.
    fn ask_while_working(&mut self, update: bool, window: &mut Window, cx: &mut Context<Self>) {
        let working = self.model.read(cx).working();
        if working == 0 {
            self.ask_quit(update, window, cx);
            return;
        }
        let this = cx.entity().downgrade();
        self.close_quit_dialog(window, cx);
        let dialog = window.open_alert_dialog(cx, move |alert, _, _| {
            let this = this.clone();
            let (title, what, stay, go) = if update {
                (
                    "Update while agents are working?",
                    "The update",
                    "Later",
                    "Update now",
                )
            } else {
                (
                    "Quit while agents are working?",
                    "Quitting",
                    "Cancel",
                    "Quit now",
                )
            };
            let text = if working == 1 {
                format!(
                    "One task is being worked on. {what} stops its agent; Retry on the task \
                     continues it in the same worktree."
                )
            } else {
                format!(
                    "{working} tasks are being worked on. {what} stops their agents; Retry on a \
                     task continues it in the same worktree."
                )
            };
            alert
                .title(title)
                .child(div().text_sm().child(text))
                .footer(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("keep-working")
                                .primary()
                                .label(stay)
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("stop-working").label(go).on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                let _ =
                                    this.update(cx, |this, cx| this.ask_quit(update, window, cx));
                            },
                        )),
                )
        });
        self.quit_dialog = Some(dialog);
    }

    fn quit(update: bool, cx: &mut Context<Self>) {
        if update {
            Updater::global(cx).update(cx, |u, cx| u.install_and_restart(cx));
        } else {
            cx.quit();
        }
    }

    fn ask_quit(&mut self, update: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.quit_after.is_some() {
            Self::quit(update, cx);
            return;
        }
        let model = self.model.read(cx);
        let due: Vec<(Scope, String)> = model
            .wrap_ups_due(cx)
            .into_iter()
            .filter_map(|s| Some((s, model.scope_name(s)?)))
            .collect();
        if due.is_empty() {
            Self::quit(update, cx);
            return;
        }
        let names = due
            .iter()
            .map(|(_, n)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let this = cx.entity().downgrade();
        self.close_quit_dialog(window, cx);
        let dialog = window.open_alert_dialog(cx, move |alert, _, cx| {
            let theme = cx.theme().clone();
            let (wrap, quit) = (this.clone(), this.clone());
            let due = due.clone();
            let (title, then, now, first) = if update {
                (
                    "Wrap up before updating?",
                    "Halyard restarts when it is done.",
                    "Update now",
                    "Wrap up, then update",
                )
            } else {
                (
                    "Wrap up before quitting?",
                    "Halyard quits when it is done.",
                    "Quit now",
                    "Wrap up, then quit",
                )
            };
            alert
                .title(title)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .text_sm()
                        .child(format!(
                            "The orchestrator worked on {names} since the last wrap-up."
                        ))
                        .child(div().text_color(theme.muted_foreground).child(format!(
                            "A wrap-up brings the project's docs up to date and saves a \
                                 handoff note that the next orchestrator session starts from. \
                                 {then}"
                        ))),
                )
                .footer(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("quit-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("quit-now")
                                .label(now)
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = quit.update(cx, |_, cx| Self::quit(update, cx));
                                }),
                        )
                        .child(Button::new("quit-wrap-up").primary().label(first).on_click(
                            move |_, window, cx| {
                                window.close_dialog(cx);
                                let due = due.clone();
                                let _ = wrap.update(cx, |this, cx| {
                                    this.quit_to_update = update;
                                    let due = due.iter().map(|(p, _)| (*p, Some(String::new())));
                                    this.quit_after = Some(due.collect());
                                    this.wrap_up_before_quit(window, cx);
                                    cx.notify();
                                });
                            },
                        )),
                )
        });
        self.quit_dialog = Some(dialog);
    }

    /// An orchestrator saved its handoff: quit if that was the last wrap-up waited
    /// for.
    fn wrap_up_done(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if let Some(waiting) = &mut self.quit_after {
            waiting.remove(&scope);
            if waiting.is_empty() {
                self.quit_after = None;
                Self::quit(self.quit_to_update, cx);
            }
        }
    }

    /// The tasks of the selected project or workspace in one line, for the footer.
    fn task_summary(&self, cx: &gpui_kit::gpui::App) -> Option<String> {
        let model = self.model.read(cx);
        model.scope()?;
        let (mut working, mut needs_you, mut cost, mut tokens) = (0, 0, 0.0, 0u64);
        for t in model.visible_tasks() {
            match Lane::of(t, model) {
                Lane::Working => working += 1,
                Lane::NeedsYou | Lane::ReadyToMerge => needs_you += 1,
                _ => {}
            }
            cost += t.cost_usd.unwrap_or(0.0);
            tokens += t.tokens.unwrap_or(0);
        }
        let mut summary = format!("{working} working · {needs_you} need you");
        if cost > 0.0 {
            summary.push_str(&format!(" · ${cost:.2}"));
        }
        if tokens > 0 {
            summary.push_str(&format!(" · {}", fmt_tokens(tokens)));
        }
        Some(summary)
    }

    fn toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let theme = cx.theme().clone();
        // The selected project or workspace, its name and its orchestrator agent.
        let scope = model
            .scope()
            .and_then(|s| Some((s, model.scope_name(s)?, model.scope_agent(s)?)));
        let term = scope
            .as_ref()
            .and_then(|(s, ..)| self.orchestrator_terms.get(s));
        // Started and its CLI still running (an exited one can be started again).
        let started = scope
            .as_ref()
            .is_some_and(|(s, ..)| model.orchestrator_alive(*s, cx));
        let quitting = |stuck: bool| -> Vec<String> {
            let all = self.quit_after.iter().flatten();
            all.filter(|(_, why)| why.is_some() == stuck)
                .filter_map(|(s, _)| model.scope_name(*s))
                .collect()
        };
        let (waiting, stuck) = (quitting(false), quitting(true));
        let why_stuck = self
            .quit_after
            .iter()
            .flatten()
            .find_map(|(_, w)| w.clone());
        // A started orchestrator whose tab was closed keeps running; offer to show it.
        let shown = term.is_some_and(|t| {
            self.dock
                .read(cx)
                .panel(PanelId::from(t.entity_id()))
                .is_some()
        });

        // The toolbar is the window's title bar (traffic lights inside it), as in Zed.
        let bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .flex_1()
            .h_full()
            .pr_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Halyard"))
            .when_some(scope.clone(), |el, (_, name, _)| {
                el.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!("/ {name}")),
                )
            })
            .child(div().flex_1())
            .when_some(self.error.clone(), |el, e| {
                el.child(bar_text("title-error", e, theme.danger))
            })
            .when(!waiting.is_empty(), |el| {
                let text = format!(
                    "Wrapping up {}\u{2026} Halyard {} when it is done",
                    waiting.join(", "),
                    if self.quit_to_update {
                        "restarts"
                    } else {
                        "quits"
                    }
                );
                el.child(bar_text("quit-waiting", text, theme.warning))
            })
            .when_some(why_stuck, |el, why| {
                let text = format!("Not wrapped up: {}. {why}", stuck.join(", "));
                el.child(bar_text("quit-stuck", text, theme.danger)).child(
                    Button::new("quit-retry-bar")
                        .primary()
                        .small()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.wrap_up_before_quit(window, cx);
                            cx.notify();
                        })),
                )
            })
            .when(self.quit_after.is_some(), |el| {
                el.child(
                    Button::new("quit-now-bar")
                        .small()
                        .label("Quit now")
                        .on_click(|_, _, cx| cx.quit()),
                )
                .child(
                    Button::new("quit-cancel-bar")
                        .small()
                        .ghost()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.quit_after = None;
                            cx.notify();
                        })),
                )
            })
            .when(started && !shown, |el| {
                el.child(
                    Button::new("show-orchestrator")
                        .primary()
                        .label("Show orchestrator")
                        .small()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.start_orchestrator(window, cx)),
                        ),
                )
            })
            .when_some(scope.filter(|_| !started), |el, (scope, _, agent)| {
                el.child(self.start_button(scope, &agent, cx))
            })
            .child(
                Button::new("open-settings")
                    .ghost()
                    .small()
                    .icon(IconName::Settings)
                    .tooltip("Settings")
                    .on_click(|_, window, cx| crate::settings_dialog::open(window, cx)),
            );
        TitleBar::new()
            .bg(theme.title_bar)
            .border_color(theme.border)
            .child(bar)
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let projects_open = self.model.read(cx).projects_view_open();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(crate::rail::rail(cx))
                    .when(projects_open, |d| d.child(self.projects.clone()))
                    .child(div().flex_1().min_w_0().h_full().child(self.dock.clone())),
            )
            .child(crate::updater::footer(self.task_summary(cx), cx))
    }
}

/// Where the bottom shell starts without a project: the launch directory, unless the app was
/// started from Finder or a launcher (cwd `/`), then the home directory.
pub(crate) fn shell_cwd() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok();
    match cwd {
        Some(p) if p != std::path::Path::new("/") => Some(p),
        _ => std::env::var_os("HOME").map(Into::into),
    }
}

/// Takes `panel` out of the dock.
fn closer<P: Panel>(panel: Entity<P>) -> RemoveTab {
    Rc::new(
        move |area: &mut DockArea, window: &mut Window, cx: &mut Context<DockArea>| {
            area.remove_panel(panel.clone(), window, cx)
        },
    )
}

gpui_kit::gpui::actions!(halyard, [About, Quit]);

/// The main window's workspace, for Quit coming from any window (menu, ⌘Q).
struct MainWorkspace(
    gpui_kit::gpui::WeakEntity<Workspace>,
    gpui_kit::gpui::AnyWindowHandle,
);
impl gpui_kit::gpui::Global for MainWorkspace {}

/// Restart into the downloaded build, asking in the main window first, as for Quit. `clicked`:
/// the user asks for it now. Otherwise the download they started is done, some time after
/// their click; what they are in the middle of then goes first (the button stays).
pub fn restart_to_update(clicked: bool, cx: &mut gpui_kit::gpui::App) {
    let Some((workspace, handle)) = cx.try_global::<MainWorkspace>().map(|m| (m.0.clone(), m.1))
    else {
        return;
    };
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            if clicked {
                window.activate_window();
            }
            workspace.update(cx, |w, cx| w.request_update(clicked, window, cx))
        });
    });
}

/// The app menu with About and Quit, and the shortcut to quit. Quit goes through `Workspace::request_quit`,
/// which may offer a wrap-up first.
pub fn init_menu(cx: &mut gpui_kit::gpui::App) {
    use gpui_kit::gpui::{KeyBinding, Menu, MenuItem};
    cx.on_action(|_: &About, cx| {
        let Some(handle) = cx.try_global::<MainWorkspace>().map(|m| m.1) else {
            return;
        };
        // Deferred for the same reason as Quit below.
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                crate::settings_dialog::open(window, cx);
            });
        });
    });
    cx.on_action(|_: &Quit, cx| {
        let main = cx.try_global::<MainWorkspace>().map(|m| (m.0.clone(), m.1));
        let Some((workspace, handle)) = main else {
            cx.quit();
            return;
        };
        // The action arrives while its window is being updated, and that window cannot be
        // updated again until it is done: ask right after.
        cx.defer(move |cx| {
            let asked = handle.update(cx, |_, window, cx| {
                window.activate_window();
                workspace.update(cx, |w, cx| w.request_quit(window, cx))
            });
            if !matches!(asked, Ok(Ok(()))) {
                cx.quit();
            }
        });
    });
    let key = if cfg!(target_os = "macos") {
        "cmd-q"
    } else {
        "ctrl-q"
    };
    cx.bind_keys([KeyBinding::new(key, Quit, None)]);
    cx.set_menus([Menu {
        name: "Halyard".into(),
        items: vec![
            MenuItem::action("About Halyard", About),
            MenuItem::separator(),
            MenuItem::action("Quit Halyard", Quit),
        ],
        disabled: false,
    }]);
}

/// What "Status" asks the orchestrator.
const STATUS_PROMPT: &str = "Give me a short status update now: check the tasks with \
    list_tasks, then say what is running and for how long, what finished since your last \
    update, what waits for me, and whether something looks stuck. Then carry on with your work.";

/// What the user asks an orchestrator for with a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    Status,
    WrapUp,
    /// To pick up this note.
    Note(TaskId),
}

impl Ask {
    /// How to ask once more. `quitting`: from the title bar, which waits for the wrap-up.
    fn again(self, quitting: bool) -> &'static str {
        match self {
            Ask::Status => "click Status again",
            Ask::WrapUp if quitting => "click Try again",
            Ask::WrapUp => "click Wrap up again",
            Ask::Note(_) => "hand over the note again",
        }
    }
}

/// A message in the title bar. It gives way to the buttons; a tooltip has all of it.
fn bar_text(id: &'static str, text: String, color: Hsla) -> impl IntoElement {
    div()
        .id(id)
        .min_w_0()
        .truncate()
        .text_sm()
        .text_color(color)
        .tooltip(crate::panels::full_text(text.clone().into()))
        .child(text)
}

/// What the removal dialog says of a project with one repository.
fn removal_of_one(tasks: usize) -> String {
    let tasks = match tasks {
        0 => "It has no tasks.".to_string(),
        1 => "Its task and the task's thread are deleted from Halyard.".to_string(),
        n => format!("Its {n} tasks and their threads are deleted from Halyard."),
    };
    format!("{tasks} The folder, its files and its git history are not touched.")
}

/// What it says of a project with several: the repositories that are removed with it, those
/// that `stay` as another project has them too, and the tasks of the removed ones.
fn removal_of_several(gone: &[String], stay: &[String], tasks: usize) -> String {
    let mut text = Vec::new();
    match gone {
        [] => {}
        [one] => text.push(format!("Its repository {one} is removed with it.")),
        [first @ .., last] => text.push(format!(
            "Its repositories {} and {last} are removed with it.",
            first.join(", ")
        )),
    }
    match stay {
        [] => {}
        [one] => text.push(format!(
            "{one} and its tasks stay, as another project has it too."
        )),
        many => text.push(format!(
            "{} and their tasks stay, as other projects have them too.",
            many.join(", ")
        )),
    }
    if !gone.is_empty() {
        text.push(match tasks {
            0 => "There are no tasks to delete.".to_string(),
            1 => "One task and its thread are deleted from Halyard.".to_string(),
            n => format!("{n} tasks and their threads are deleted from Halyard."),
        });
    }
    text.push("No folder, file or git history is touched.".to_string());
    text.join(" ")
}

/// Why the project can't be removed now; empty if it can.
fn removal_blockers(
    orchestrator: bool,
    beside: Option<&str>,
    running: &[String],
    several: bool,
) -> Vec<String> {
    let mut blockers = Vec::new();
    if orchestrator {
        blockers.push(
            "Its orchestrator is still running. Quit it in its terminal tab first.".to_string(),
        );
    }
    if let Some(other) = beside {
        let on = if several {
            "one of these repositories"
        } else {
            "this repository"
        };
        blockers.push(format!(
            "The orchestrator of {other} is still running and works on {on} too. Quit it in its \
             terminal tab first."
        ));
    }
    if !running.is_empty() {
        blockers.push(format!(
            "These tasks are still running; cancel them first: {}.",
            running.join(", ")
        ));
    }
    blockers
}

#[cfg(test)]
mod asking;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_several_repositories_says_which_go_and_which_stay() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        assert_eq!(
            removal_of_several(&names(&["api", "web", "docs"]), &[], 2),
            "Its repositories api, web and docs are removed with it. 2 tasks and their threads \
             are deleted from Halyard. No folder, file or git history is touched."
        );
        let shared = removal_of_several(&names(&["api"]), &names(&["web"]), 1);
        assert!(
            shared.starts_with("Its repository api is removed with it. web and its tasks stay")
        );
        let none = removal_of_several(&[], &names(&["api", "web"]), 0);
        assert!(
            !none.contains("removed") && !none.contains("deleted"),
            "{none}"
        );
    }

    #[test]
    fn a_removal_is_blocked_by_orchestrators_and_running_tasks() {
        assert!(removal_blockers(false, None, &[], true).is_empty());
        let all = removal_blockers(true, Some("shop"), &["api: x".into()], true);
        assert_eq!(all.len(), 3);
        assert!(all[1].contains("shop") && all[1].contains("one of these repositories"));
        assert!(all[2].contains("api: x"));
        assert!(removal_blockers(false, Some("shop"), &[], false)[0].contains("this repository"));
    }

    #[test]
    fn a_scopes_own_tabs_show_only_there() {
        let [app, back, other] = [ProjectId::new(), ProjectId::new(), ProjectId::new()];
        let workspace = Scope::Workspace(WorkspaceId::new());
        let repositories = [app, back];
        let in_workspace = |owner, alone| tab_visible(owner, alone, workspace, &repositories);
        // Graph, Stats and Settings: the workspace's there, a project's on its own.
        assert!(in_workspace(workspace, true));
        assert!(!in_workspace(app.into(), true));
        assert!(tab_visible(app.into(), true, app.into(), &[app]));
        assert!(!tab_visible(workspace, true, app.into(), &[app]));
        assert!(!tab_visible(back.into(), true, app.into(), &[app]));
        // A repository's other tabs show in both.
        assert!(in_workspace(back.into(), false));
        assert!(tab_visible(back.into(), false, back.into(), &[back]));
        assert!(!in_workspace(other.into(), false));
        assert!(!tab_visible(workspace, false, app.into(), &[app]));
    }
}
