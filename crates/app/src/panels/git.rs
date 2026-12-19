//! Left dock panel: a navigator over the selected project's branches, task branches, remotes and
//! tags; a click opens the History tab and selects the row.

use crate::format::selection_bg;
use crate::state::{AppModel, CommitSelection, HistoryRev, ModelEvent, OpenTarget};
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div, px,
};
use orch_core::model::{ProjectId, Task as CoreTask, TaskId, TaskState};
use orch_git::{MergeOutcome, RefKind, RefLabel, Repo};
use std::time::Duration;

/// Tasks with an open (unmerged) branch that is still worth looking at.
fn open_branches<'a>(tasks: &[&'a CoreTask]) -> Vec<&'a CoreTask> {
    tasks
        .iter()
        .copied()
        .filter(|t| {
            t.branch.is_some()
                && t.merged_commit.is_none()
                && matches!(
                    t.state,
                    TaskState::Running | TaskState::Review | TaskState::Failed
                )
        })
        .collect()
}

/// A one-line merge result shown at the top of the task branches section.
struct MergeMsg {
    text: String,
    ok: bool,
}

fn merge_message(title: &str, res: anyhow::Result<MergeOutcome>) -> MergeMsg {
    match res {
        Ok(MergeOutcome::Merged { .. }) => MergeMsg {
            text: format!("Merged {title}"),
            ok: true,
        },
        Ok(MergeOutcome::UpToDate) => MergeMsg {
            text: "Nothing to merge".into(),
            ok: false,
        },
        Ok(MergeOutcome::Conflict { files }) => MergeMsg {
            text: format!("Conflict in {} file(s)", files.len()),
            ok: false,
        },
        Err(e) => MergeMsg {
            text: format!("{e:#}"),
            ok: false,
        },
    }
}

/// One navigable ref: its name and the commit it points at.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RefEntry {
    name: String,
    id: String,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct RefSections {
    /// Local branches (not `halyard/*`), current first; the flag marks the checked-out one.
    branches: Vec<(RefEntry, bool)>,
    remotes: Vec<RefEntry>,
    tags: Vec<RefEntry>,
}

/// Split the (already sorted) refs into the sidebar sections. Task branches (`halyard/*`)
/// are shown in their own section, so they are left out here.
fn split_refs(refs: Vec<(RefLabel, String)>) -> RefSections {
    let mut out = RefSections::default();
    for (label, id) in refs {
        let entry = RefEntry {
            name: label.name,
            id,
        };
        match label.kind {
            RefKind::Local { current } => {
                if current || !entry.name.starts_with("halyard/") {
                    out.branches.push((entry, current));
                }
            }
            RefKind::Remote => out.remotes.push(entry),
            RefKind::Tag => out.tags.push(entry),
            RefKind::DetachedHead => {}
        }
    }
    out
}

struct Snapshot {
    branch: String,
    changes: usize,
    refs: RefSections,
}

fn load(root: std::path::PathBuf) -> Result<Snapshot, String> {
    let run = || -> orch_git::Result<Snapshot> {
        let repo = Repo::open(&root)?;
        Ok(Snapshot {
            branch: repo
                .current_branch()
                .unwrap_or_else(|_| "(no commits)".into()),
            changes: repo.working_changes()?.len(),
            refs: split_refs(repo.refs()?),
        })
    };
    run().map_err(|e| e.to_string())
}

pub struct GitPanel {
    model: Entity<AppModel>,
    /// The project the shown data belongs to.
    project: Option<ProjectId>,
    data: Option<Result<Snapshot, String>>,
    generation: u64,
    merge_msg: Option<MergeMsg>,
    remotes_open: bool,
    tags_open: bool,
    /// The ref row clicked last ("<section>:<name>"); it stays highlighted while the
    /// commit it selected is still the selected one.
    clicked: Option<String>,
    _load: Option<Task<()>>,
    focus_handle: FocusHandle,
}

impl GitPanel {
    /// Follows the selected project.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| {
            let repo_changed = matches!(ev, ModelEvent::RepoChanged(p) if this.project == Some(*p));
            if repo_changed
                || matches!(
                    ev,
                    ModelEvent::SelectionChanged
                        | ModelEvent::ProjectsChanged
                        | ModelEvent::TaskChanged(_)
                )
            {
                this.refresh(cx);
                cx.notify();
            } else if matches!(ev, ModelEvent::CenterViewChanged) {
                cx.notify();
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let mut this = Self {
            model,
            project: None,
            data: None,
            generation: 0,
            merge_msg: None,
            remotes_open: false,
            tags_open: false,
            clicked: None,
            _load: None,
            focus_handle: cx.focus_handle(),
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let selected = self.model.read(cx).selected_project();
        if selected != self.project {
            self.project = selected;
            self.data = None;
        }
        self.generation += 1;
        let generation = self.generation;
        let root = selected.and_then(|id| self.model.read(cx).project_root(id));
        let Some(root) = root else {
            self._load = None;
            cx.notify();
            return;
        };
        self._load = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { load(root) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.data = Some(res);
                    cx.notify();
                }
            });
        }));
    }

    fn merge(&mut self, id: TaskId, cx: &mut Context<Self>) {
        let title = self
            .model
            .read(cx)
            .task(id)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let job = self.model.read(cx).merge_task_async(id);
        cx.spawn(async move |this, cx| {
            let res = job.await;
            let _ = this.update(cx, |this, cx| {
                this.merge_msg = Some(merge_message(&title, res));
                this.refresh(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// The Graph row selected in this panel's project, while that Graph is the displayed
    /// tab (rows that point into the Graph are highlighted only then).
    fn selected_rev(&self, cx: &App) -> Option<HistoryRev> {
        let project = self.project?;
        let m = self.model.read(cx);
        if !m.shows(&OpenTarget::History { project }) {
            return None;
        }
        let sel = m.selected_commit()?;
        (sel.project == project).then(|| sel.rev.clone())
    }

    /// Open the History tab and select a row in it.
    fn show(&mut self, rev: Option<HistoryRev>, cx: &mut Context<Self>) {
        let Some(project) = self.project else { return };
        self.model.update(cx, |m, cx| {
            m.open(OpenTarget::History { project }, cx);
            if let Some(rev) = rev {
                m.select_commit(Some(CommitSelection { project, rev }), cx);
            }
        });
    }

    /// Compact rows for refs; a click shows the commit the ref points at.
    fn ref_rows(
        &self,
        prefix: &'static str,
        entries: &[(RefEntry, bool)],
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let rev = self.selected_rev(cx);
        entries
            .iter()
            .enumerate()
            .map(|(i, (e, current))| {
                let id = e.id.clone();
                let key = format!("{prefix}:{}", e.name);
                let active = self.clicked.as_deref() == Some(key.as_str())
                    && rev == Some(HistoryRev::Commit(id.clone()));
                div()
                    .id((prefix, i))
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(24.))
                    .px_2()
                    .cursor_pointer()
                    .when(active, |d| d.bg(selection_bg(&theme)))
                    .when(!active, |d| d.hover(|s| s.bg(theme.list_hover)))
                    .child(div().w_4().flex_none().when(*current, |d| {
                        d.child(Icon::new(IconName::Check).small().text_color(theme.green))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .when(*current, |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(SharedString::from(e.name.clone())),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.clicked = Some(key.clone());
                        this.show(Some(HistoryRev::Commit(id.clone())), cx)
                    }))
                    .into_any_element()
            })
            .collect()
    }
}

impl gpui_kit::base::dock::Panel for GitPanel {
    fn closable(&self, _: &gpui_kit::gpui::App) -> bool {
        false
    }

    fn panel_name(&self) -> &'static str {
        "git"
    }
}

impl Panel for GitPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Git".into())
    }
}

impl EventEmitter<PanelEvent> for GitPanel {}

impl Focusable for GitPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn section_title(text: String, color: Hsla) -> Div {
    div()
        .px_2()
        .pt_3()
        .pb_1()
        .text_xs()
        .text_color(color)
        .child(text.to_uppercase())
}

impl Render for GitPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let mut root = div()
            .id("git-panel")
            .size_full()
            .bg(theme.sidebar)
            .overflow_y_scroll()
            .text_sm()
            .text_color(theme.foreground)
            .flex()
            .flex_col();

        let Some(project) = self.project else {
            return root.child(div().p_3().text_color(muted).child("No project selected"));
        };

        let branch = match &self.data {
            Some(Ok(s)) => s.branch.clone(),
            _ => String::new(),
        };
        root = root.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .font_family(theme.mono_font_family.clone())
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(Icon::new(IconName::GitBranch).small().text_color(muted))
                        .child(if branch.is_empty() {
                            SharedString::from("Git")
                        } else {
                            SharedString::from(branch)
                        }),
                )
                .child(
                    Button::new("git-refresh")
                        .ghost()
                        .xsmall()
                        .icon(IconName::RefreshCw)
                        .tooltip("Refresh")
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.refresh(cx))),
                ),
        );

        match &self.data {
            None => root.child(div().p_3().text_color(muted).child("Loading…")),
            Some(Err(e)) => root.child(
                div()
                    .p_3()
                    .text_color(theme.red)
                    .child(SharedString::from(e.clone())),
            ),
            Some(Ok(snap)) => {
                let n = snap.changes;
                let wip_active = self.selected_rev(cx) == Some(HistoryRev::Wip);
                let branch_rows = self.ref_rows("git-branch", &snap.refs.branches, cx);
                let remote_entries: Vec<(RefEntry, bool)> = snap
                    .refs
                    .remotes
                    .iter()
                    .cloned()
                    .map(|e| (e, false))
                    .collect();
                let tag_entries: Vec<(RefEntry, bool)> =
                    snap.refs.tags.iter().cloned().map(|e| (e, false)).collect();
                let remote_rows = if self.remotes_open {
                    self.ref_rows("git-remote", &remote_entries, cx)
                } else {
                    Vec::new()
                };
                let tag_rows = if self.tags_open {
                    self.ref_rows("git-tag", &tag_entries, cx)
                } else {
                    Vec::new()
                };
                let n_branches = snap.refs.branches.len();
                let n_remotes = remote_entries.len();
                let n_tags = tag_entries.len();

                root = root
                    .child(
                        div().px_2().pt_2().child(
                            Button::new("git-open-graph")
                                .primary()
                                .xsmall()
                                .icon(IconName::GitBranch)
                                .label("Open Graph")
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.show(None, cx)),
                                ),
                        ),
                    )
                    .child(
                        div()
                            .id("git-wip")
                            .mt_2()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .h(px(24.))
                            .px_2()
                            .cursor_pointer()
                            .when(wip_active, |d| d.bg(selection_bg(&theme)))
                            .when(!wip_active, |d| d.hover(|s| s.bg(theme.list_hover)))
                            .child("Uncommitted changes")
                            .child(div().text_xs().text_color(muted).child(if n == 0 {
                                "clean".to_string()
                            } else if n == 1 {
                                "1 file".to_string()
                            } else {
                                format!("{n} files")
                            }))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.show(Some(HistoryRev::Wip), cx)
                            })),
                    )
                    .child(section_title(format!("Branches ({n_branches})"), muted))
                    .children(branch_rows);
                if n_branches == 0 {
                    root = root.child(div().px_2().py_1().text_color(muted).child("No branches"));
                }

                let all_tasks = self.model.read(cx).tasks_of(project);
                let branches = open_branches(&all_tasks);
                root = root.child(section_title(
                    format!("Task branches ({})", branches.len()),
                    muted,
                ));
                if let Some(m) = &self.merge_msg {
                    root = root.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(if m.ok { theme.green } else { theme.red })
                            .child(SharedString::from(m.text.clone())),
                    );
                }
                if branches.is_empty() {
                    root = root.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_color(muted)
                            .child("No open task branches"),
                    );
                }
                for (i, t) in branches.iter().enumerate() {
                    let id = t.id;
                    let dot = match t.state {
                        TaskState::Running => theme.blue,
                        TaskState::Review => theme.yellow,
                        _ => theme.red,
                    };
                    let review = t.state == TaskState::Review;
                    // Highlighted while its diff (what a click opens) is the displayed tab.
                    let task_active = self
                        .model
                        .read(cx)
                        .shows(&OpenTarget::TaskDiff { task: id });
                    let model = self.model.clone();
                    let mut row = div()
                        .id(("git-task", i))
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1()
                        .cursor_pointer()
                        .when(task_active, |d| d.bg(selection_bg(&theme)))
                        .when(!task_active, |d| d.hover(|s| s.bg(theme.list_hover)))
                        .child(div().flex_none().size_2().rounded_full().bg(dot))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(SharedString::from(t.title.clone())),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(SharedString::from(format!(
                                            "{} \u{b7} {}",
                                            t.agent,
                                            t.branch.clone().unwrap_or_default()
                                        ))),
                                ),
                        );
                    if review {
                        row = row.child(
                            Button::new(("git-task-merge", i))
                                .ghost()
                                .xsmall()
                                .icon(IconName::GitMerge)
                                .label("Merge")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.merge(id, cx);
                                })),
                        );
                    }
                    root = root.child(row.on_click(move |_: &ClickEvent, _, cx| {
                        model.update(cx, |m, cx| {
                            m.select_task(Some(id), cx);
                            m.open(OpenTarget::TaskDiff { task: id }, cx);
                        });
                    }));
                }

                root = root
                    .child(self.collapsible_header(
                        "git-remotes-header",
                        "Remote branches",
                        n_remotes,
                        self.remotes_open,
                        |this| this.remotes_open = !this.remotes_open,
                        cx,
                    ))
                    .children(remote_rows)
                    .child(self.collapsible_header(
                        "git-tags-header",
                        "Tags",
                        n_tags,
                        self.tags_open,
                        |this| this.tags_open = !this.tags_open,
                        cx,
                    ))
                    .children(tag_rows);
                root
            }
        }
    }
}

impl GitPanel {
    fn collapsible_header(
        &self,
        id: &'static str,
        title: &str,
        count: usize,
        open: bool,
        toggle: fn(&mut Self),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .pt_3()
            .pb_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall(),
            )
            .child(format!("{} ({count})", title.to_uppercase()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                toggle(this);
                cx.notify();
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use orch_core::model::AgentMode;

    fn task(state: TaskState, branch: Option<&str>, merged: Option<&str>) -> CoreTask {
        let now = Utc::now();
        CoreTask {
            id: TaskId::new(),
            project_id: ProjectId::new(),
            title: "t".into(),
            description: String::new(),
            agent: "a".into(),
            mode: AgentMode::default(),
            state,
            branch: branch.map(Into::into),
            worktree: None,
            session_id: None,
            depends_on: vec![],
            result: None,
            error: None,
            cost_usd: None,
            tokens: None,
            merged_commit: merged.map(Into::into),
            model: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn filters_open_branches() {
        let a = task(TaskState::Review, Some("halyard/a"), None);
        let b = task(TaskState::Review, None, None);
        let c = task(TaskState::Review, Some("halyard/c"), Some("abc"));
        let d = task(TaskState::Running, Some("halyard/d"), None);
        let e = task(TaskState::Failed, Some("halyard/e"), None);
        let all = [&a, &b, &c, &d, &e];
        let got = open_branches(&all);
        let ids: Vec<_> = got.iter().map(|t| t.id).collect();
        assert_eq!(ids, [a.id, d.id, e.id]);
    }

    #[test]
    fn merge_messages() {
        let m = merge_message("x", Ok(MergeOutcome::UpToDate));
        assert_eq!(m.text, "Nothing to merge");
        let m = merge_message(
            "x",
            Ok(MergeOutcome::Conflict {
                files: vec!["a".into()],
            }),
        );
        assert_eq!(m.text, "Conflict in 1 file(s)");
        assert!(!m.ok);
        assert!(merge_message("x", Ok(MergeOutcome::Merged { commit: "c".into() })).ok);
    }

    fn label(name: &str, kind: RefKind) -> (RefLabel, String) {
        (
            RefLabel {
                name: name.into(),
                kind,
            },
            format!("id-{name}"),
        )
    }

    #[test]
    fn splits_refs_into_sections() {
        let got = split_refs(vec![
            label("main", RefKind::Local { current: true }),
            label("dev", RefKind::Local { current: false }),
            label("halyard/abc", RefKind::Local { current: false }),
            label("origin/main", RefKind::Remote),
            label("v1", RefKind::Tag),
            label("HEAD", RefKind::DetachedHead),
        ]);
        let names: Vec<_> = got
            .branches
            .iter()
            .map(|(e, c)| (e.name.as_str(), *c))
            .collect();
        assert_eq!(names, [("main", true), ("dev", false)]);
        assert_eq!(got.branches[0].0.id, "id-main");
        assert_eq!(got.remotes.len(), 1);
        assert_eq!(got.tags[0].name, "v1");
    }

    #[test]
    fn current_task_branch_is_kept() {
        let got = split_refs(vec![label("halyard/x", RefKind::Local { current: true })]);
        assert_eq!(got.branches.len(), 1);
    }
}
