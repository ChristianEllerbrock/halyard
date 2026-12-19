//! Center tab: the project's commit graph across all branches (GitKraken-style).

use crate::format::{initials, lane_color, relative_time, selection_bg, status_color};
use crate::graph::{self, Row};
use crate::state::{AppModel, CenterView, CommitSelection, HistoryRev, ModelEvent, OpenTarget};
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, PathBuilder, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    UniformListScrollHandle, Window, canvas, div, point, px, uniform_list,
};
use orch_core::model::{ProjectId, TaskId};
use orch_git::{FileChange, GraphCommit, RefKind, RefLabel, Repo};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::Duration;

const ROW_H: f32 = 28.;
const LANE_W: f32 = 18.;
const REF_W: f32 = 180.;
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
    _poll: Task<()>,
}

impl HistoryPanel {
    pub fn project(&self) -> ProjectId {
        self.project
    }

    pub fn new(project: ProjectId, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| match ev {
            ModelEvent::SelectionChanged => {
                if let Some(ix) = this.selected_index(cx) {
                    this.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
                }
                cx.notify();
            }
            ModelEvent::RepoChanged(p) if *p == this.project => this.reload(cx),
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
                let mut b = PathBuilder::stroke(px(2.));
                let p0 = point(ox + px(lane_x(from)), y0);
                let p1 = point(ox + px(lane_x(to)), y1);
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
        let header = |t: &'static str| div().text_xs().text_color(theme.muted_foreground).child(t);
        let head = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(24.))
            .border_b_1()
            .border_color(theme.border)
            .child(div().w(px(REF_W)).px(px(6.)).child(header("BRANCH / TAG")))
            .child(div().w(px(gw)).flex_none().child(header("GRAPH")))
            .child(div().px(px(6.)).child(header("COMMIT MESSAGE")));

        let list = uniform_list(
            "history-rows",
            self.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let theme = cx.theme().clone();
                let selected = this.selected_index(cx);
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
                        let mut pills = div()
                            .w(px(REF_W))
                            .flex_none()
                            .px(px(6.))
                            .flex()
                            .items_center()
                            .gap_1();
                        let refs: &[RefLabel] = commit.as_ref().map_or(&[], |c| &c.refs);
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
                                .h(px(20.))
                                .px(px(6.))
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
                                None => pill,
                            };
                            pills = pills.child(pill);
                            if refs.len() > 1 {
                                pills = pills.child(
                                    div()
                                        .flex_none()
                                        .px(px(4.))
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
                            .w(px(gw))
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
                                    .top(px(ROW_H / 2. - 0.5))
                                    .h(px(1.))
                                    .w(px(lane_x(row.col)))
                                    .bg(color),
                            );
                        }
                        let dot = if is_wip {
                            div()
                                .absolute()
                                .left(px(lane_x(row.col) - 7.))
                                .top(px(ROW_H / 2. - 7.))
                                .size(px(14.))
                                .rounded_full()
                                .border_2()
                                .border_color(theme.muted_foreground)
                        } else if merge {
                            div()
                                .absolute()
                                .left(px(lane_x(row.col) - 5.))
                                .top(px(ROW_H / 2. - 5.))
                                .size(px(10.))
                                .rounded_full()
                                .bg(color)
                        } else {
                            let author = commit.as_ref().map_or("", |c| c.author.as_str());
                            let (text, fill, fg) = match &task_commit {
                                Some(agent) => (
                                    initials(agent).chars().take(1).collect::<String>(),
                                    color,
                                    theme.background,
                                ),
                                None => (initials(author), theme.background, color),
                            };
                            div()
                                .absolute()
                                .left(px(dot_left))
                                .top(px((ROW_H - 20.) / 2.))
                                .size(px(20.))
                                .rounded_full()
                                .border_2()
                                .border_color(color)
                                .bg(fill)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(9.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child(text)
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
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .w_full()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(theme.foreground)
                                        .child(c.subject.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!(
                                            "{} \u{b7} {}",
                                            c.author,
                                            relative_time(&c.date)
                                        )),
                                )
                        };

                        let hover = theme.list_hover;
                        div()
                            .id(("hrow", ix))
                            .flex()
                            .items_center()
                            .h(px(ROW_H))
                            .w_full()
                            .text_sm()
                            .cursor_pointer()
                            .when(selected == Some(ix), |e| e.bg(selection_bg(&theme)))
                            .when(selected != Some(ix), |e| e.hover(move |s| s.bg(hover)))
                            .child(pills)
                            .child(graph_col)
                            .child(div().flex_1().min_w_0().px(px(6.)).pr(px(12.)).child(msg))
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.select(ix, cx);
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .w_full();

        root.child(head).child(list)
    }
}

impl HistoryPanel {
    fn tab_label(&self, _: &App) -> Option<SharedString> {
        Some("Graph".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
