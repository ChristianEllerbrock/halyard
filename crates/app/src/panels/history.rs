//! Center tab: the project's commit graph across all branches (GitKraken-style).

use super::projects::{is_task_branch, switch_error_note};
use crate::avatars::Avatars;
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
use gpui_kit::component::dock::Panel;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, ClickEvent, Context, DragMoveEvent, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, PathBuilder, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Task, UniformListScrollHandle,
    Window, canvas, div, img, point, px, uniform_list,
};
use orch_core::model::{ProjectId, TaskId};
use orch_git::{FileChange, GraphCommit, RefKind, RefLabel, Repo, SwitchTo};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

const ROW_H: f32 = 28.;
const LANE_W: f32 = 18.;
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

pub struct HistoryPanel {
    model: Entity<AppModel>,
    project: ProjectId,
    focus_handle: FocusHandle,
    scroll: UniformListScrollHandle,
    load: Load,
    commits: Vec<GraphCommit>,
    wip: Vec<FileChange>,
    /// Layout of `with_wip(commits, !wip.is_empty())`.
    rows: Vec<Row>,
    fingerprint: Option<u64>,
    generation: u64,
    _load: Option<Task<()>>,
    /// In the center tabs. A Graph docked at a side is not "what the middle shows", so it
    /// does not report its view (the workspace keeps this current).
    in_center: bool,
    _poll: Task<()>,
}

impl HistoryPanel {
    pub fn project(&self) -> ProjectId {
        self.project
    }

    /// Whether the panel sits in the center; leaving it withdraws its view. True when it
    /// just moved into the center (its view is reported by the caller then).
    pub fn set_in_center(&mut self, in_center: bool, cx: &mut Context<Self>) -> bool {
        if self.in_center == in_center {
            return false;
        }
        self.in_center = in_center;
        if !in_center {
            AppModel::report_view(
                CenterView::Target(OpenTarget::History {
                    project: self.project,
                }),
                false,
                cx,
            );
        }
        in_center
    }

    /// Show another project's history (a Graph docked at a side follows the selection).
    pub fn set_project(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        if self.project == project {
            return;
        }
        AppModel::report_view(
            CenterView::Target(OpenTarget::History {
                project: self.project,
            }),
            false,
            cx,
        );
        self.project = project;
        self.load = Load::Loading;
        self.commits.clear();
        self.wip.clear();
        self.rows.clear();
        self.fingerprint = None;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.reload(cx);
        cx.notify();
    }

    pub fn new(project: ProjectId, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.observe(&Avatars::global(cx), |_, _, cx| cx.notify())
            .detach();
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| match ev {
            ModelEvent::SelectionChanged => {
                if let Some(ix) = this.selected_index(cx) {
                    this.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
                }
                cx.notify();
            }
            ModelEvent::RepoChanged(p) if *p == this.project => this.reload(cx),
            ModelEvent::GraphColumnsChanged | ModelEvent::BranchSwitch => cx.notify(),
            _ => {}
        })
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
            model,
            project,
            focus_handle: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            load: Load::Loading,
            commits: Vec::new(),
            wip: Vec::new(),
            rows: Vec::new(),
            fingerprint: None,
            generation: 0,
            _load: None,
            _poll: poll,
        };
        this.reload(cx);
        this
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
                    Ok::<_, String>((commits, wip))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match res {
                    Err(e) => this.load = Load::Error(e),
                    Ok((commits, wip)) => {
                        let fp = fingerprint(&commits, &wip);
                        if this.fingerprint != Some(fp) || !matches!(this.load, Load::Ready) {
                            let list = with_wip(&commits, !wip.is_empty());
                            this.rows = graph::layout(
                                list.iter().map(|(id, p)| (id.as_str(), p.as_slice())),
                            );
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

    fn selected_index(&self, cx: &App) -> Option<usize> {
        let sel = self.model.read(cx).selected_commit()?;
        if sel.project != self.project {
            return None;
        }
        let off = self.wip_offset();
        match &sel.rev {
            HistoryRev::Wip => (off == 1).then_some(0),
            HistoryRev::Commit(id) => self
                .commits
                .iter()
                .position(|c| c.id == *id)
                .map(|i| i + off),
        }
    }

    fn select(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(rev) = self.rev_at(ix) else { return };
        let project = self.project;
        self.model.update(cx, |m, cx| {
            m.select_commit(Some(CommitSelection { project, rev }), cx)
        });
    }

    fn on_key(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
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
            &crate::layout::ProjectInfo {
                project: self.project,
            },
        )
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        if active && !self.in_center {
            return;
        }
        AppModel::report_view(
            CenterView::Target(OpenTarget::History {
                project: self.project,
            }),
            active,
            cx,
        );
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(
            CenterView::Target(OpenTarget::History {
                project: self.project,
            }),
            false,
            cx,
        );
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
            let mut stroke = |from: usize, to: usize, y0, y1, color: Hsla| {
                let mut b = PathBuilder::stroke(zpx(2.));
                let p0 = point(ox + zpx(lane_x(from)), y0);
                let p1 = point(ox + zpx(lane_x(to)), y1);
                b.move_to(p0);
                if from == to {
                    b.line_to(p1);
                } else {
                    let ym = y0 + (y1 - y0) / 2.;
                    b.cubic_bezier_to(p1, point(p0.x, ym), point(p1.x, ym));
                }
                if let Ok(path) = b.build() {
                    window.paint_path(path, color);
                }
            };
            for (from, to, color) in &up {
                stroke(*from, *to, top, mid, *color);
            }
            for (from, to, color) in &down {
                stroke(*from, *to, mid, bottom, color.opacity(down_alpha));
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
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_key(ev, cx)));

        let status = match &self.load {
            Load::Loading => Some(("Loading graph\u{2026}", theme.muted_foreground)),
            Load::Error(e) => {
                return root.child(div().p_4().text_sm().text_color(theme.red).child(e.clone()));
            }
            Load::Ready if self.rows.is_empty() => Some(("No commits yet", theme.muted_foreground)),
            Load::Ready => None,
        };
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
                let selected = this.selected_index(cx);
                let off = this.wip_offset();
                let project = this.project;
                let pictures = Avatars::enabled(cx);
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
                            .flex_none()
                            .overflow_hidden()
                            .px(zpx(6.))
                            .flex()
                            .items_center()
                            .gap_1();
                        let refs: &[RefLabel] = commit.as_ref().map_or(&[], |c| &c.refs);
                        let targets = checkouts(refs, &this.commits);
                        if let Some(first) = refs.first() {
                            let mut task_id: Option<TaskId> = None;
                            let mut label = first.name.clone();
                            if let (RefKind::Local { .. }, Some(t)) =
                                (&first.kind, model.task_for_branch(project, &first.name))
                            {
                                task_id = Some(t.id);
                                label = format!("{} \u{b7} {}", t.agent, t.title);
                            }
                            let pill = div()
                                .id(("ref", ix))
                                .flex()
                                .items_center()
                                .gap_1()
                                .h(zpx(20.))
                                .px(zpx(6.))
                                .min_w_0()
                                .rounded_md()
                                .border_1()
                                .text_xs()
                                .overflow_hidden()
                                .whitespace_nowrap();
                            let pill = match &first.kind {
                                RefKind::Local { current: true } => pill
                                    .bg(theme.accent)
                                    .border_color(theme.accent)
                                    .text_color(theme.accent_foreground)
                                    .child(Icon::new(IconName::Check).xsmall()),
                                RefKind::Local { current: false } => pill
                                    .bg(theme.secondary)
                                    .border_color(theme.secondary)
                                    .text_color(theme.foreground),
                                RefKind::Remote => pill
                                    .border_color(theme.border)
                                    .text_color(theme.muted_foreground),
                                RefKind::Tag => pill
                                    .border_color(theme.border)
                                    .text_color(theme.muted_foreground)
                                    .child("\u{25c6}"),
                                RefKind::DetachedHead => {
                                    label = "HEAD".into();
                                    pill.bg(theme.secondary)
                                        .border_color(theme.secondary)
                                        .text_color(theme.foreground)
                                }
                            };
                            let pill = pill.child(div().truncate().child(label));
                            let pill = match task_id {
                                Some(id) => pill.cursor_pointer().on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.model.update(cx, |m, cx| m.select_task(Some(id), cx));
                                    },
                                )),
                                // Double-click checks the branch out, as in GitKraken.
                                None => match targets.iter().find(|(n, _)| *n == first.name) {
                                    Some((_, to)) => {
                                        let to = to.clone();
                                        pill.on_click(cx.listener(
                                            move |this, ev: &ClickEvent, _, cx| {
                                                if ev.click_count() == 2 {
                                                    let to = to.clone();
                                                    this.model.update(cx, |m, cx| {
                                                        m.switch_branch(project, to, cx)
                                                    });
                                                }
                                            },
                                        ))
                                    }
                                    None => pill,
                                },
                            };
                            pills = pills.child(pill);
                            if refs.len() > 1 {
                                pills = pills.child(
                                    div()
                                        .flex_none()
                                        .px(zpx(4.))
                                        .rounded_md()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .border_1()
                                        .border_color(theme.border)
                                        .child(format!("+{}", refs.len() - 1)),
                                );
                            }
                        }

                        // Graph column.
                        let conv = |edges: &[graph::Edge]| {
                            edges
                                .iter()
                                .map(|e| (e.from, e.to, lane_color(e.color, &theme)))
                                .collect::<Vec<_>>()
                        };
                        let dot_left = lane_x(row.col) - 10.;
                        let merge = commit.as_ref().is_some_and(|c| c.parents.len() > 1);
                        let mut graph_col = div()
                            .relative()
                            .flex_none()
                            .w(zpx(cols.width(Column::Graph, gw)))
                            .h_full()
                            .overflow_hidden()
                            .child(paint_edges(
                                conv(&row.up),
                                conv(&row.down),
                                if is_wip { 0.5 } else { 1. },
                            ));
                        if !refs.is_empty() {
                            graph_col = graph_col.child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(zpx(ROW_H / 2. - 0.5))
                                    .h(px(1.))
                                    .w(zpx(lane_x(row.col)))
                                    .bg(color),
                            );
                        }
                        let dot = if is_wip {
                            div()
                                .absolute()
                                .left(zpx(lane_x(row.col) - 7.))
                                .top(zpx(ROW_H / 2. - 7.))
                                .size(zpx(14.))
                                .rounded_full()
                                .border_2()
                                .border_color(theme.muted_foreground)
                        } else if merge {
                            div()
                                .absolute()
                                .left(zpx(lane_x(row.col) - 5.))
                                .top(zpx(ROW_H / 2. - 5.))
                                .size(zpx(10.))
                                .rounded_full()
                                .bg(color)
                        } else {
                            // The ring has the branch's color, like the lines; what is inside tells who.
                            let (author, email) = commit
                                .as_ref()
                                .map_or(("", ""), |c| (c.author.as_str(), c.email.as_str()));
                            let person = person_key(author, email);
                            let (text, fill, fg) = match &task_commit {
                                Some(agent) => {
                                    let letter: String = initials(agent).chars().take(1).collect();
                                    (letter, agent_color(agent, &theme), theme.background)
                                }
                                None => (
                                    initials(author),
                                    theme.background,
                                    person_color(&person, &theme),
                                ),
                            };
                            let picture = (pictures && task_commit.is_none())
                                .then(|| Avatars::global(cx).update(cx, |a, cx| a.get(&person, cx)))
                                .flatten();
                            div()
                                .absolute()
                                .left(zpx(dot_left))
                                .top(zpx((ROW_H - 20.) / 2.))
                                .size(zpx(20.))
                                .rounded_full()
                                .border_2()
                                .border_color(color)
                                .bg(fill)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(zpx(9.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .map(|d| match picture {
                                    Some(picture) => d.child(
                                        img(picture)
                                            .size_full()
                                            .rounded_full()
                                            // One that can't be read.
                                            .with_fallback(move || {
                                                div()
                                                    .size_full()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(text.clone())
                                                    .into_any_element()
                                            }),
                                    ),
                                    None => d.child(text),
                                })
                        };
                        graph_col = graph_col.child(dot);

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
                            div().flex().items_center().w_full().child(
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

                        let hover = theme.list_hover;
                        let line = div()
                            .id(("hrow", ix))
                            .flex()
                            .items_center()
                            .h(zpx(ROW_H))
                            .w_full()
                            .text_sm()
                            .cursor_pointer()
                            .when(selected == Some(ix), |e| e.bg(selection_bg(&theme)))
                            .when(selected != Some(ix), |e| e.hover(move |s| s.bg(hover)))
                            .pr(zpx(6.))
                            .children(cells)
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.select(ix, cx);
                            }));
                        if targets.is_empty() {
                            return line.into_any_element();
                        }
                        line.context_menu(move |mut menu, _, _| {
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
struct DragGhost;

impl Render for DragGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl HistoryPanel {
    fn tab_label(&self, cx: &App) -> Option<SharedString> {
        let label = self.model.read(cx).repo_tab(self.project, "Graph");
        Some(label.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
