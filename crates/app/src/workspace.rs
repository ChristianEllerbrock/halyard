//! The main window: toolbar on top, then a dock area with projects (left), board and task
//! threads (center), inspector (right) and terminals (bottom). See docs/ui-design.md.

use crate::format::fmt_tokens;
use crate::panels::{
    BoardPanel, CodePanel, DiffPanel, FilesPanel, GitPanel, HistoryPanel, InspectorPanel,
    ProjectsPanel, SettingsPanel, TerminalPanel, ThreadPanel,
};
use crate::state::{AppModel, Lane, ModelEvent, OpenTarget};
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::{DockArea, DockLayout, DockPlacement, PanelId, PanelView};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::{DockSkin, panel_handle};
use gpui_kit::gpui::{
    AppContext as _, Context, Entity, FontWeight, IntoElement, ParentElement as _, Render,
    Styled as _, Window, div, prelude::FluentBuilder as _, px,
};
use orch_core::model::{ProjectId, TaskId};
use std::collections::HashMap;
use std::sync::Arc;

pub struct Workspace {
    model: Entity<AppModel>,
    dock: Entity<DockArea>,
    /// Center tabs by what they show; a closed tab is noticed and opened anew.
    threads: HashMap<TaskId, PanelId>,
    tabs: HashMap<OpenTarget, PanelId>,
    /// The tab that file clicks in the History details reuse.
    preview: Option<(PanelId, Entity<DiffPanel>)>,
    orchestrator_terms: HashMap<ProjectId, Entity<TerminalPanel>>,
    error: Option<String>,
}

impl Workspace {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        let dock = cx.new(|cx| {
            DockArea::new("halyard", Some(1), window, cx).with_renderer(DockSkin::new(cx))
        });
        let projects = cx.new(ProjectsPanel::new);
        let files = cx.new(|cx| FilesPanel::new(window, cx));
        let git = cx.new(|cx| GitPanel::new(window, cx));
        let board = cx.new(BoardPanel::new);
        let inspector = cx.new(InspectorPanel::new);
        let shell = cx.new(|cx| TerminalPanel::shell("Shell", shell_cwd(), cx));

        dock.update(cx, |area, cx| {
            area.set_center(
                DockLayout::tabs().panel_view(panel_handle(board), cx),
                window,
                cx,
            );
            area.set_dock(
                DockPlacement::Left,
                DockLayout::tabs()
                    .panel_view(panel_handle(projects), cx)
                    .panel_view(panel_handle(files), cx)
                    .panel_view(panel_handle(git), cx),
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
            area.set_dock_size(DockPlacement::Left, px(260.), window, cx);
            area.set_dock_size(DockPlacement::Right, px(340.), window, cx);
            area.set_dock_size(DockPlacement::Bottom, px(300.), window, cx);
        });

        cx.subscribe_in(
            &model,
            window,
            |this, model, event: &ModelEvent, window, cx| {
                match event {
                    ModelEvent::SelectionChanged => {
                        if let Some(task) = model.read(cx).selected_task() {
                            this.open_thread(task, window, cx);
                        }
                    }
                    ModelEvent::Open(target) => this.open_target(target.clone(), window, cx),
                    ModelEvent::Preview(target) => this.preview(target.clone(), window, cx),
                    ModelEvent::Agent(_) => return,
                    _ => {}
                }
                cx.notify();
            },
        )
        .detach();

        Self {
            model,
            dock,
            threads: HashMap::new(),
            tabs: HashMap::new(),
            preview: None,
            orchestrator_terms: HashMap::new(),
            error: None,
        }
    }

    /// Show the thread tab of `task`, opening it if it is not open.
    fn open_thread(&mut self, task: TaskId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.threads.get(&task).copied()
            && self.select_tab(id, window, cx)
        {
            return;
        }
        let panel = panel_handle(cx.new(|cx| ThreadPanel::new(task, window, cx)));
        let id = self.add_center(panel, window, cx);
        self.threads.insert(task, id);
    }

    /// Show `target` in a center tab, opening it if it is not open.
    fn open_target(&mut self, target: OpenTarget, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.get(&target).copied()
            && self.select_tab(id, window, cx)
        {
            return;
        }
        let panel = match &target {
            OpenTarget::File { project, path } => {
                let Some(root) = self.model.read(cx).project_root(*project) else {
                    return;
                };
                let path = path.clone();
                panel_handle(cx.new(|cx| CodePanel::new(root, path, window, cx)))
            }
            OpenTarget::Settings => panel_handle(cx.new(|cx| SettingsPanel::new(window, cx))),
            OpenTarget::History { project } => {
                let project = *project;
                panel_handle(cx.new(|cx| HistoryPanel::new(project, window, cx)))
            }
            _ => {
                let t = target.clone();
                panel_handle(cx.new(|cx| DiffPanel::new(t, window, cx)))
            }
        };
        let id = self.add_center(panel, window, cx);
        self.tabs.insert(target, id);
    }

    /// Show a diff in the preview tab, creating it if needed. A target that has its own tab
    /// is selected there instead.
    fn preview(&mut self, target: OpenTarget, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.tabs.get(&target).copied()
            && self.select_tab(id, window, cx)
        {
            return;
        }
        if let Some((id, panel)) = self.preview.clone()
            && self.select_tab(id, window, cx)
        {
            panel.update(cx, |p, cx| p.set_target(target, cx));
            return;
        }
        let panel = cx.new(|cx| DiffPanel::new(target, window, cx));
        let id = self.add_center(panel_handle(panel.clone()), window, cx);
        self.preview = Some((id, panel));
    }

    /// Select a tab if the dock still holds it (the user may have closed it).
    fn select_tab(&mut self, id: PanelId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.dock.update(cx, |area, cx| {
            if area.panel(id).is_none() {
                return false;
            }
            area.select_panel(id, window, cx);
            true
        })
    }

    fn add_center(
        &mut self,
        panel: Arc<dyn PanelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PanelId {
        let id = panel.panel_id(cx);
        self.dock.update(cx, |area, cx| {
            area.add_panel_view(panel, DockPlacement::Center, None, window, cx);
        });
        id
    }

    /// Start the selected project's orchestrator in a bottom terminal tab.
    fn start_orchestrator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        let Some(project) = self.model.read(cx).selected_project() else {
            return;
        };
        if self.orchestrator_terms.contains_key(&project) {
            return;
        }
        let name = self
            .model
            .read(cx)
            .project(project)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        match self.model.update(cx, |m, _| m.orchestrator_spawn(project)) {
            Ok(spawn) => {
                let term =
                    cx.new(|cx| TerminalPanel::new(format!("Orchestrator · {name}"), spawn, cx));
                self.orchestrator_terms.insert(project, term.clone());
                self.dock.update(cx, |area, cx| {
                    area.add_panel_view(
                        panel_handle(term.clone()),
                        DockPlacement::Bottom,
                        None,
                        window,
                        cx,
                    );
                });
                term.read(cx).focus_handle_clone().focus(window, cx);
            }
            Err(e) => self.error = Some(format!("{e:#}")),
        }
        cx.notify();
    }

    fn toolbar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let theme = cx.theme();
        let project = model
            .selected_project()
            .and_then(|id| model.project(id))
            .cloned();
        let (mut working, mut needs_you, mut cost, mut tokens) = (0, 0, 0.0, 0u64);
        if let Some(p) = &project {
            for t in model.tasks_of(p.id) {
                match Lane::of(t, model.merge_pending(t.id)) {
                    Lane::Working => working += 1,
                    Lane::NeedsYou => needs_you += 1,
                    _ => {}
                }
                cost += t.cost_usd.unwrap_or(0.0);
                tokens += t.tokens.unwrap_or(0);
            }
        }
        let mut summary = format!("{working} working · {needs_you} need you");
        if cost > 0.0 {
            summary.push_str(&format!(" · ${cost:.2}"));
        }
        if tokens > 0 {
            summary.push_str(&format!(" · {}", fmt_tokens(tokens)));
        }
        let started = project
            .as_ref()
            .is_some_and(|p| self.orchestrator_terms.contains_key(&p.id));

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
            .when_some(project.clone(), |el, p| {
                el.child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!("/ {}", p.name)),
                )
            })
            .child(div().flex_1())
            .when(project.is_some(), |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(summary),
                )
            })
            .when_some(self.error.clone(), |el, e| {
                el.child(div().text_sm().text_color(theme.danger).child(e))
            })
            .when(project.is_some() && !started, |el| {
                el.child(
                    Button::new("start-orchestrator")
                        .primary()
                        .label("Start orchestrator")
                        .small()
                        .on_click(
                            cx.listener(|this, _, window, cx| this.start_orchestrator(window, cx)),
                        ),
                )
            })
            .child(
                Button::new("open-settings")
                    .ghost()
                    .small()
                    .icon(IconName::Settings)
                    .tooltip("Settings")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model
                            .update(cx, |m, cx| m.open(OpenTarget::Settings, cx));
                    })),
            );
        TitleBar::new()
            .bg(theme.title_bar)
            .border_color(theme.border)
            .child(bar)
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.toolbar(cx))
            .child(div().flex_1().min_h_0().child(self.dock.clone()))
    }
}

/// Where the bottom shell starts: the launch directory, unless the app was
/// started from Finder or a launcher (cwd `/`), then the home directory.
fn shell_cwd() -> Option<std::path::PathBuf> {
    let cwd = std::env::current_dir().ok();
    match cwd {
        Some(p) if p != std::path::Path::new("/") => Some(p),
        _ => std::env::var_os("HOME").map(Into::into),
    }
}
