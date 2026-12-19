//! Inspector content for a selected History row: a commit's message, author and changed
//! files, or the uncommitted changes.

use crate::format::{relative_time, selection_bg, status_color};
use crate::state::{AppModel, CommitSelection, HistoryRev, ModelEvent, OpenTarget};
use chrono::{DateTime, Local};
use gpui_kit::AppContext as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    ClickEvent, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
    px,
};
use orch_git::{CommitDetails, FileChange, Repo, WorkingState};
use std::time::Duration;

#[derive(Clone)]
enum Data {
    Commit(Box<CommitDetails>),
    Wip(WorkingState),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListMode {
    Path,
    Tree,
}

/// Which list a file row belongs to; decides its element ids and trailing button.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RowKind {
    /// A commit's file (no trailing button).
    Plain,
    Unstaged,
    Staged,
}

pub struct CommitDetailsView {
    model: Entity<AppModel>,
    shown: Option<CommitSelection>,
    /// `None` until the first load of the shown selection finishes.
    data: Option<Result<Data, String>>,
    generation: u64,
    mode: ListMode,
    /// Path of the last clicked file.
    clicked: Option<String>,
    /// A stage/unstage/commit operation is running.
    busy: bool,
    op_error: Option<String>,
    summary: Option<Entity<InputState>>,
    description: Option<Entity<TextareaState>>,
    /// Set after a successful commit; the next render (which has a window) clears the inputs.
    clear_inputs: bool,
    _op: Option<Task<()>>,
    _load: Option<Task<()>>,
    _poll: Task<()>,
}

impl CommitDetailsView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| {
            if matches!(ev, ModelEvent::SelectionChanged) {
                this.sync(cx);
            }
        })
        .detach();
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let alive = this.update(cx, |this, cx| {
                    if matches!(
                        this.shown,
                        Some(CommitSelection {
                            rev: HistoryRev::Wip,
                            ..
                        })
                    ) {
                        this.reload(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        let mut this = Self {
            model,
            shown: None,
            data: None,
            generation: 0,
            mode: ListMode::Path,
            clicked: None,
            busy: false,
            op_error: None,
            summary: None,
            description: None,
            clear_inputs: false,
            _op: None,
            _load: None,
            _poll: poll,
        };
        this.sync(cx);
        this
    }

    /// Follow the model's selection; reload when it changed.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let sel = self.model.read(cx).selected_commit().cloned();
        if sel == self.shown {
            return;
        }
        self.shown = sel;
        self.data = None;
        self.clicked = None;
        self.op_error = None;
        self.generation += 1;
        self._load = None;
        self.reload(cx);
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.shown.clone() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        let root = self.model.read(cx).project_root(sel.project);
        let rev = sel.rev;
        self._load = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let root = root.ok_or("project not found")?;
                    let repo = Repo::open(&root).map_err(|e| format!("{e:#}"))?;
                    match rev {
                        HistoryRev::Commit(id) => {
                            repo.commit_details(&id).map(|d| Data::Commit(Box::new(d)))
                        }
                        HistoryRev::Wip => repo.working_state().map(Data::Wip),
                    }
                    .map_err(|e| format!("{e:#}"))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                // Keep the shown data when a poll yields the same result.
                let same = matches!((&this.data, &res), (Some(Ok(a)), Ok(b)) if same_data(a, b));
                if !same {
                    this.data = Some(res);
                    cx.notify();
                }
            });
        }));
    }

    fn select_commit(&self, rev: String, cx: &mut Context<Self>) {
        let Some(sel) = &self.shown else { return };
        let project = sel.project;
        self.model.update(cx, |m, cx| {
            m.select_commit(
                Some(CommitSelection {
                    project,
                    rev: HistoryRev::Commit(rev),
                }),
                cx,
            )
        });
    }

    fn files_section(
        &mut self,
        files: &[FileChange],
        commit: Option<&CommitDetails>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::gpui::Div {
        let header = self.files_header(files, commit, cx);
        let list = self.file_list(files, commit, RowKind::Plain, cx);
        div().flex().flex_col().gap_2().child(header).child(list)
    }

    /// "N files changed +a -r", the Path/Tree toggle and "View all".
    fn files_header(
        &mut self,
        files: &[FileChange],
        commit: Option<&CommitDetails>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::gpui::Div {
        let theme = cx.theme().clone();
        let (n, added, removed) = totals(files);
        let project = self.shown.as_ref().map(|s| s.project);
        let view_all = commit
            .map(|c| OpenTarget::CommitDiff {
                project: project.unwrap_or_default(),
                commit: c.id.clone(),
                title: format!("{} {}", c.short, c.subject),
                path: None,
                old_path: None,
            })
            .unwrap_or(OpenTarget::WorkingDiff {
                project: project.unwrap_or_default(),
                path: None,
            });

        let mode_btn = |id: &'static str, label: &'static str, m: ListMode, mode: ListMode| {
            let b = Button::new(id).small().label(label);
            let b = if mode == m { b.primary() } else { b };
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mode = m;
                cx.notify();
            }))
        };
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .text_sm()
                    .child(format!(
                        "{n} {} changed",
                        if n == 1 { "file" } else { "files" }
                    ))
                    .child(div().text_color(theme.green).child(format!("+{added}")))
                    .child(
                        div()
                            .text_color(theme.red)
                            .child(format!("\u{2212}{removed}")),
                    )
                    .flex()
                    .flex_row()
                    .gap_2(),
            )
            .child(mode_btn("mode-path", "Path", ListMode::Path, self.mode))
            .child(mode_btn("mode-tree", "Tree", ListMode::Tree, self.mode))
            .child(
                Button::new("view-all")
                    .small()
                    .label("View all")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        let t = view_all.clone();
                        this.model.update(cx, |m, cx| m.preview(t, cx));
                    })),
            )
    }

    /// The file rows, flat or as a tree depending on the toggle.
    fn file_list(
        &mut self,
        files: &[FileChange],
        commit: Option<&CommitDetails>,
        kind: RowKind,
        cx: &mut Context<Self>,
    ) -> gpui_kit::gpui::Div {
        let muted = cx.theme().muted_foreground;
        let mut list = div().flex().flex_col();
        match self.mode {
            ListMode::Path => {
                for i in sorted_indices(files) {
                    list = list.child(self.file_row(files, i, 0, false, commit, kind, cx));
                }
            }
            ListMode::Tree => {
                for row in tree_rows(files) {
                    list = match row {
                        TreeRow::Folder { name, depth } => list.child(
                            div()
                                .pl(px(16.0 * depth as f32))
                                .py_0p5()
                                .text_sm()
                                .text_color(muted)
                                .child(format!("{name}/")),
                        ),
                        TreeRow::File { index, depth } => {
                            list.child(self.file_row(files, index, depth, true, commit, kind, cx))
                        }
                    };
                }
            }
        }
        list
    }

    #[allow(clippy::too_many_arguments)]
    fn file_row(
        &self,
        files: &[FileChange],
        index: usize,
        depth: usize,
        name_only: bool,
        commit: Option<&CommitDetails>,
        kind: RowKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let f = &files[index];
        let (dir, name) = match f.path.rsplit_once('/') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => (String::new(), f.path.clone()),
        };
        let muted_part = match (&f.old_path, name_only) {
            (Some(old), _) => format!("{old} \u{2192} {}", f.path),
            (None, false) => dir,
            (None, true) => String::new(),
        };
        let letter = if f.status == '?' { 'U' } else { f.status };
        let color = status_color(f.status, &theme);
        let counts = match (f.added, f.removed) {
            (Some(a), Some(r)) => div()
                .flex()
                .flex_row()
                .gap_1()
                .child(div().text_color(theme.green).child(format!("+{a}")))
                .child(div().text_color(theme.red).child(format!("\u{2212}{r}"))),
            _ => div()
                .text_color(theme.muted_foreground)
                .child("bin".to_string()),
        };
        let selected = self.clicked.as_deref() == Some(f.path.as_str());
        let target = match (&self.shown, commit) {
            (Some(sel), Some(c)) => Some(OpenTarget::CommitDiff {
                project: sel.project,
                commit: c.id.clone(),
                title: name.clone(),
                path: Some(f.path.clone()),
                old_path: f.old_path.clone(),
            }),
            (Some(sel), None) => Some(OpenTarget::WorkingDiff {
                project: sel.project,
                path: Some(f.path.clone()),
            }),
            _ => None,
        };
        let path = f.path.clone();
        let hover_bg = theme.list_active.opacity(0.5);
        let busy = self.busy;
        let (row_id, btn_id) = match kind {
            RowKind::Plain => ("file", "file-action"),
            RowKind::Unstaged => ("unstaged-file", "stage-file"),
            RowKind::Staged => ("staged-file", "unstage-file"),
        };
        let action = match kind {
            RowKind::Plain => None,
            RowKind::Unstaged => Some((IconName::Plus, "Stage")),
            RowKind::Staged => Some((IconName::Minus, "Unstage")),
        };
        let action = action.map(|(icon, tip)| {
            let change = f.clone();
            Button::new((btn_id, index))
                .xsmall()
                .ghost()
                .icon(icon)
                .tooltip(tip)
                .disabled(busy)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if kind == RowKind::Staged {
                        let paths = unstage_paths(&change);
                        this.run_op(move |r| r.unstage(&paths), |_, _| {}, cx);
                    } else {
                        let paths = vec![change.path.clone()];
                        this.run_op(move |r| r.stage(&paths), |_, _| {}, cx);
                    }
                }))
        });
        div()
            .id((row_id, index))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .pl(px(16.0 * depth as f32))
            .py_0p5()
            .rounded_sm()
            .text_sm()
            .cursor_pointer()
            .when(selected, |d| d.bg(selection_bg(&theme)))
            .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
            .child(
                div()
                    .w_4()
                    .flex_none()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(color)
                    .child(letter.to_string()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(div().flex_none().child(name))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(muted_part),
                    ),
            )
            .child(div().flex_none().text_xs().child(counts))
            .children(action)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.clicked = Some(path.clone());
                if let Some(t) = target.clone() {
                    this.model.update(cx, |m, cx| m.preview(t, cx));
                }
                cx.notify();
            }))
    }

    /// Run a git operation on the background executor, then reload and tell other git views.
    /// Does nothing while another operation runs.
    fn run_op<T: Send + 'static>(
        &mut self,
        op: impl FnOnce(&Repo) -> orch_git::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, T) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(project) = self.shown.as_ref().map(|s| s.project) else {
            return;
        };
        let Some(root) = self.model.read(cx).project_root(project) else {
            return;
        };
        self.busy = true;
        self.op_error = None;
        cx.notify();
        self._op = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let repo = Repo::open(&root)?;
                    op(&repo)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(v) => done(this, v),
                    Err(e) => this.op_error = Some(format!("{e}")),
                }
                this.reload(cx);
                let model = this.model.clone();
                model.update(cx, |m, cx| m.repo_changed(project, cx));
                cx.notify();
            });
        }));
    }

    fn commit(&mut self, cx: &mut Context<Self>) {
        let (Some(summary), Some(description)) = (&self.summary, &self.description) else {
            return;
        };
        let Some(msg) = commit_message(
            summary.read(cx).value().as_ref(),
            description.read(cx).value().as_ref(),
        ) else {
            return;
        };
        self.run_op(
            move |r| r.commit_staged(&msg),
            |this, _| this.clear_inputs = true,
            cx,
        );
    }

    /// Create the commit message inputs on first use (they need a window).
    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.summary.is_none() {
            let e = cx.new(|cx| InputState::new(window, cx).placeholder("Summary"));
            cx.subscribe_in(&e, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.summary = Some(e);
        }
        if self.description.is_none() {
            let e = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("Description (optional)")
                    .rows(3)
            });
            self.description = Some(e);
        }
        if self.clear_inputs {
            self.clear_inputs = false;
            if let Some(e) = &self.summary {
                e.update(cx, |i, cx| i.set_value("", window, cx));
            }
            if let Some(e) = &self.description {
                e.update(cx, |i, cx| i.set_value("", window, cx));
            }
        }
    }

    /// "Unstaged (n)" / "Staged (n)" label with its "Stage all" / "Unstage all" button.
    fn section_header(
        &mut self,
        staged: bool,
        count: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::gpui::Div {
        let muted = cx.theme().muted_foreground;
        let (title, label, id) = if staged {
            ("Staged", "Unstage all", "unstage-all")
        } else {
            ("Unstaged", "Stage all", "stage-all")
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(format!("{title} ({count})")),
            )
            .child(
                Button::new(id)
                    .small()
                    .ghost()
                    .label(label)
                    .disabled(self.busy || count == 0)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if staged {
                            this.run_op(|r| r.unstage_all(), |_, _| {}, cx);
                        } else {
                            this.run_op(|r| r.stage_all(), |_, _| {}, cx);
                        }
                    })),
            )
    }

    fn wip_view(&mut self, state: &WorkingState, cx: &mut Context<Self>) -> gpui_kit::gpui::Div {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let all: Vec<FileChange> = state
            .staged
            .iter()
            .chain(&state.unstaged)
            .cloned()
            .collect();
        let header = self.files_header(&all, None, cx);
        let mut col = div().flex().flex_col().gap_2().child(header);

        col = col.child(self.section_header(false, state.unstaged.len(), cx));
        col = if state.unstaged.is_empty() {
            col.child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("No unstaged changes"),
            )
        } else {
            col.child(self.file_list(&state.unstaged, None, RowKind::Unstaged, cx))
        };
        col = col.child(self.section_header(true, state.staged.len(), cx));
        col = if state.staged.is_empty() {
            col.child(div().text_sm().text_color(muted).child("Nothing staged"))
        } else {
            col.child(self.file_list(&state.staged, None, RowKind::Staged, cx))
        };

        let n = state.staged.len();
        let has_summary = self
            .summary
            .as_ref()
            .is_some_and(|e| !e.read(cx).value().trim().is_empty());
        let mut commit_box = div().flex().flex_col().gap_2().pt_2();
        if let Some(e) = &self.summary {
            commit_box = commit_box.child(Input::new(e));
        }
        if let Some(e) = &self.description {
            commit_box = commit_box.child(Textarea::new(e));
        }
        commit_box = commit_box.child(
            Button::new("commit")
                .primary()
                .w_full()
                .label(format!(
                    "Commit {n} {}",
                    if n == 1 { "file" } else { "files" }
                ))
                .disabled(self.busy || n == 0 || !has_summary)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.commit(cx))),
        );
        col = col.child(commit_box);
        if let Some(e) = &self.op_error {
            col = col.child(div().text_sm().text_color(theme.red).child(e.clone()));
        }
        col
    }

    fn commit_view(&mut self, d: &CommitDetails, cx: &mut Context<Self>) -> gpui_kit::gpui::Div {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let mono = theme.mono_font_family.clone();

        let mut top = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
            .text_xs()
            .font_family(mono.clone())
            .text_color(muted)
            .child(div().flex_1().child(format!("commit {}", d.short)));
        for (i, p) in d.parents.iter().enumerate() {
            let short: String = p.chars().take(d.short.len().max(7)).collect();
            let full = p.clone();
            top = top.child(
                div()
                    .id(("parent", i))
                    .cursor_pointer()
                    .text_color(theme.blue)
                    .hover(|s| s.underline())
                    .child(format!("parent {short}"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.select_commit(full.clone(), cx)
                    })),
            );
        }

        let mut message = div()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(d.subject.clone()),
            );
        if !d.body.trim().is_empty() {
            message = message.child(
                div()
                    .id("commit-body")
                    .max_h(px(180.0))
                    .overflow_y_scroll()
                    .text_sm()
                    .text_color(muted)
                    .flex()
                    .flex_col()
                    .children(
                        d.body
                            .lines()
                            .map(|l| div().min_h(px(8.0)).child(l.to_string())),
                    ),
            );
        }

        let mut author = div().flex().flex_col().child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(d.author.clone()),
        );
        author = author.child(
            div()
                .text_xs()
                .text_color(muted)
                .child(format!("authored {}", when(&d.date))),
        );
        if d.committer != d.author {
            author = author.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("committed by {}", d.committer)),
            );
        }

        let task = self
            .shown
            .as_ref()
            .and_then(|s| {
                self.model
                    .read(cx)
                    .task_for_commit_subject(s.project, &d.subject)
            })
            .map(|t| (t.id, t.agent.clone(), t.title.clone()));

        let mut col = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(top)
            .child(message)
            .child(author);
        if let Some((id, agent, title)) = task {
            col = col.child(
                div()
                    .id("commit-task")
                    .cursor_pointer()
                    .text_sm()
                    .text_color(theme.blue)
                    .hover(|s| s.underline())
                    .child(format!("Halyard task: {agent} \u{b7} {title}"))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.model.update(cx, |m, cx| m.select_task(Some(id), cx));
                    })),
            );
        }
        col.child(self.files_section(&d.files, Some(d), cx))
    }
}

/// Commit message from the two inputs: `None` for a blank summary, otherwise the trimmed
/// summary plus the trimmed description after a blank line.
fn commit_message(summary: &str, description: &str) -> Option<String> {
    let summary = summary.trim();
    if summary.is_empty() {
        return None;
    }
    let description = description.trim();
    Some(if description.is_empty() {
        summary.to_string()
    } else {
        format!("{summary}\n\n{description}")
    })
}

/// The paths to unstage for a change: a rename needs both its sides.
fn unstage_paths(f: &FileChange) -> Vec<String> {
    let mut paths = vec![f.path.clone()];
    paths.extend(f.old_path.clone());
    paths
}

fn same_data(a: &Data, b: &Data) -> bool {
    match (a, b) {
        (Data::Commit(a), Data::Commit(b)) => a == b,
        (Data::Wip(a), Data::Wip(b)) => a == b,
        _ => false,
    }
}

/// "3d ago · 2024-05-01 14:30" for an ISO 8601 time.
fn when(iso: &str) -> String {
    let abs = DateTime::parse_from_rfc3339(iso)
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    format!("{} \u{b7} {abs}", relative_time(iso))
}

/// (files, added, removed); binary files add nothing to the line counts.
fn totals(files: &[FileChange]) -> (usize, u32, u32) {
    (
        files.len(),
        files.iter().filter_map(|f| f.added).sum(),
        files.iter().filter_map(|f| f.removed).sum(),
    )
}

fn sorted_indices(files: &[FileChange]) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..files.len()).collect();
    idx.sort_by(|&a, &b| files[a].path.split('/').cmp(files[b].path.split('/')));
    idx
}

#[derive(Debug, PartialEq, Eq)]
enum TreeRow {
    Folder {
        name: String,
        depth: usize,
    },
    /// `index` into the file slice.
    File {
        index: usize,
        depth: usize,
    },
}

/// Files grouped under their directories, each folder once, sorted by path.
fn tree_rows(files: &[FileChange]) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    let mut stack: Vec<&str> = Vec::new();
    for i in sorted_indices(files) {
        let comps: Vec<&str> = files[i].path.split('/').collect();
        let dirs = &comps[..comps.len() - 1];
        let common = stack.iter().zip(dirs).take_while(|(a, b)| a == b).count();
        stack.truncate(common);
        for (d, name) in dirs.iter().enumerate().skip(common) {
            rows.push(TreeRow::Folder {
                name: (*name).to_string(),
                depth: d,
            });
            stack.push(name);
        }
        rows.push(TreeRow::File {
            index: i,
            depth: dirs.len(),
        });
    }
    rows
}

impl Render for CommitDetailsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body = div()
            .id("commit-details")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_2();
        let data = self.data.clone();
        let wip = matches!(
            self.shown,
            Some(CommitSelection {
                rev: HistoryRev::Wip,
                ..
            })
        );
        if wip {
            self.ensure_inputs(window, cx);
        }
        match data {
            None => body
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Loading\u{2026}"),
            Some(Err(e)) => body.text_sm().text_color(theme.red).child(e),
            Some(Ok(Data::Commit(d))) => body.child(self.commit_view(&d, cx)),
            Some(Ok(Data::Wip(state))) if wip => {
                let mut col = div().flex().flex_col().gap_2().child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Uncommitted changes"),
                );
                col = if state.staged.is_empty() && state.unstaged.is_empty() {
                    col.child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("No uncommitted changes"),
                    )
                } else {
                    col.child(self.wip_view(&state, cx))
                };
                body.child(col)
            }
            Some(Ok(Data::Wip(_))) => body,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fc(path: &str, a: Option<u32>, r: Option<u32>) -> FileChange {
        FileChange {
            path: path.into(),
            old_path: None,
            status: 'M',
            added: a,
            removed: r,
        }
    }

    #[test]
    fn commit_message_rules() {
        assert_eq!(commit_message("  \n", "body"), None);
        assert_eq!(commit_message("  fix it \n", ""), Some("fix it".into()));
        assert_eq!(
            commit_message(" fix ", "\n why \n"),
            Some("fix\n\nwhy".into())
        );
        assert_eq!(commit_message("fix", "  \n "), Some("fix".into()));
    }

    #[test]
    fn unstage_paths_include_rename_source() {
        assert_eq!(
            unstage_paths(&fc("a/b", None, None)),
            vec!["a/b".to_string()]
        );
        let mut r = fc("new", None, None);
        r.old_path = Some("old".into());
        assert_eq!(
            unstage_paths(&r),
            vec!["new".to_string(), "old".to_string()]
        );
    }

    #[test]
    fn totals_skip_binary_counts() {
        let files = [
            fc("a", Some(3), Some(1)),
            fc("b", None, None),
            fc("c", Some(2), Some(0)),
        ];
        assert_eq!(totals(&files), (3, 5, 1));
        assert_eq!(totals(&[]), (0, 0, 0));
    }

    #[test]
    fn tree_nests_sorts_and_dedups_folders() {
        let files = [
            fc("src/b/z.rs", None, None),
            fc("README.md", None, None),
            fc("src/a.rs", None, None),
            fc("src/b/y.rs", None, None),
        ];
        let folder = |name: &str, depth| TreeRow::Folder {
            name: name.into(),
            depth,
        };
        assert_eq!(
            tree_rows(&files),
            vec![
                TreeRow::File { index: 1, depth: 0 },
                folder("src", 0),
                TreeRow::File { index: 2, depth: 1 },
                folder("b", 1),
                TreeRow::File { index: 3, depth: 2 },
                TreeRow::File { index: 0, depth: 2 },
            ]
        );
    }

    #[test]
    fn tree_reopens_folder_after_leaving_it() {
        let files = [
            fc("a/x", None, None),
            fc("a/b/y", None, None),
            fc("a/c/d/z", None, None),
        ];
        let rows = tree_rows(&files);
        let folders: Vec<_> = rows
            .iter()
            .filter_map(|r| match r {
                TreeRow::Folder { name, depth } => Some((name.as_str(), *depth)),
                _ => None,
            })
            .collect();
        assert_eq!(folders, vec![("a", 0), ("b", 1), ("c", 1), ("d", 2)]);
    }
}
