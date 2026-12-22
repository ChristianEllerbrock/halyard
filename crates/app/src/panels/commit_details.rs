//! Inspector content for what is selected in the History: a commit's message, author and changed
//! files, what differs between two commits, or the uncommitted changes.

use crate::avatars::Avatars;
use crate::format::{selection_bg, status_color};
use crate::panels::file_list::{self, Counts, Entry, Row};
use crate::state::{AppModel, CommitSelection, HistoryRev, ModelEvent, OpenTarget};
use crate::zoom::zpx;
use chrono::{DateTime, Local};
use gpui_kit::AppContext as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::Theme;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    ClickEvent, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Task, Window, div,
};
use orch_git::{CommitDetails, Comparison, FileChange, Repo, WorkingState};
use std::collections::HashSet;
use std::time::Duration;

mod commit;
mod compare;
mod wip;

#[derive(Clone)]
enum Data {
    Commit(Box<CommitDetails>),
    Compare(Box<Comparison>),
    /// With the branch checked out; `None` when there is none.
    Wip(WorkingState, Option<String>),
}

/// Where a file list comes from, unless it is the uncommitted changes: a commit, or what differs
/// from `base` to it.
struct Source<'a> {
    commit: &'a str,
    base: Option<&'a str>,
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

impl RowKind {
    fn id(self) -> &'static str {
        match self {
            RowKind::Plain => "plain",
            RowKind::Unstaged => "unstaged",
            RowKind::Staged => "staged",
        }
    }
}

/// Rows drawn at most in one file list ("View all files" of a large repository).
const MAX_ROWS: usize = 2000;

/// Settings keys of the file-list options, kept across restarts ("1" on, "0" off).
const TREE_KEY: &str = "inspector.tree";
const SORT_DESC_KEY: &str = "inspector.sort_desc";
const VIEW_ALL_KEY: &str = "inspector.view_all";

fn flag(model: &AppModel, key: &str) -> bool {
    model.setting(key).as_deref() == Some("1")
}

fn save_flag(model: &AppModel, key: &str, on: bool) {
    if let Err(e) = model.set_setting(key, Some(if on { "1" } else { "0" })) {
        eprintln!("halyard: could not save {key}: {e:#}");
    }
}

pub struct CommitDetailsView {
    model: Entity<AppModel>,
    shown: Option<CommitSelection>,
    /// `None` until the first load of the shown selection finishes.
    data: Option<Result<Data, String>>,
    generation: u64,
    mode: ListMode,
    /// File lists sorted Z→A.
    sort_desc: bool,
    /// "View all files": a commit's unchanged files too.
    view_all: bool,
    /// A commit's files for "View all files": (commit id, paths or why not).
    all_files: Option<(String, Result<Vec<String>, String>)>,
    _all_load: Option<Task<()>>,
    /// The magnifier was pressed: the filter shows and counts.
    filter_open: bool,
    /// "Filter files" (made at the first render, which has a window).
    filter: Option<Entity<InputState>>,
    /// Tree folders start open (or closed); `toggled` lists those switched from that.
    open_default: bool,
    toggled: HashSet<String>,
    /// A stage/unstage/commit operation is running.
    busy: bool,
    op_error: Option<String>,
    summary: Option<Entity<InputState>>,
    description: Option<Entity<TextareaState>>,
    /// Summary and description to put into the inputs at the next render, which has a window.
    fill_inputs: Option<(String, String)>,
    wip: wip::WipOptions,
    /// Of the box with a commit's message, at 100 % zoom.
    message_height: f32,
    _save: Option<Task<()>>,
    _amend: Option<Task<()>>,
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
            } else if matches!(ev, ModelEvent::CenterViewChanged) {
                cx.notify();
            } else if let ModelEvent::RepoChanged(p) = ev
                && this
                    .shown
                    .as_ref()
                    .is_some_and(|s| s.project == *p && s.rev == HistoryRev::Wip)
            {
                this.reload(cx);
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
        let (tree, sort_desc, view_all) = {
            let m = model.read(cx);
            (
                flag(m, TREE_KEY),
                flag(m, SORT_DESC_KEY),
                flag(m, VIEW_ALL_KEY),
            )
        };
        let wip = wip::WipOptions::new(model.read(cx));
        let message_height = commit::saved_height(model.read(cx));
        // The author's picture may arrive later.
        cx.observe(&Avatars::global(cx), |_, _, cx| cx.notify())
            .detach();
        let mut this = Self {
            model,
            shown: None,
            data: None,
            generation: 0,
            mode: if tree { ListMode::Tree } else { ListMode::Path },
            sort_desc,
            view_all,
            all_files: None,
            _all_load: None,
            filter_open: false,
            filter: None,
            // All files start folded; only the changes start open.
            open_default: !view_all,
            toggled: HashSet::new(),
            busy: false,
            op_error: None,
            summary: None,
            description: None,
            fill_inputs: None,
            wip,
            message_height,
            _save: None,
            _amend: None,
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
        let project = |s: &Option<CommitSelection>| s.as_ref().map(|s| s.project);
        if sel.is_some() && project(&sel) != project(&self.shown) {
            self.wip.leave_project();
        }
        self.shown = sel;
        self.data = None;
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
                        HistoryRev::Compare { base, to } => {
                            repo.compare(&base, &to).map(|c| Data::Compare(Box::new(c)))
                        }
                        HistoryRev::Wip => repo.working_state().map(|s| {
                            let branch = repo.current_branch().ok().filter(|b| b != "HEAD");
                            Data::Wip(s, branch)
                        }),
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

    /// Start reading every file of `commit` for "View all files" (once per commit).
    fn ensure_all_files(&mut self, commit: &str, cx: &mut Context<Self>) {
        if !self.view_all || self.all_files.as_ref().is_some_and(|(c, _)| c == commit) {
            return;
        }
        let Some(root) = self
            .shown
            .as_ref()
            .and_then(|s| self.model.read(cx).project_root(s.project))
        else {
            return;
        };
        let commit = commit.to_string();
        self.all_files = Some((commit.clone(), Err("Loading\u{2026}".into())));
        self._all_load = Some(cx.spawn(async move |this, cx| {
            let rev = commit.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    Repo::open(&root)
                        .and_then(|r| r.files_at(&rev))
                        .map_err(|e| format!("{e:#}"))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.all_files.as_ref().is_some_and(|(c, _)| *c == commit) {
                    this.all_files = Some((commit, res));
                    cx.notify();
                }
            });
        }));
    }

    /// The filter's text, lowercased by the list.
    fn filter_text(&self, cx: &gpui_kit::gpui::App) -> String {
        if !self.filter_open {
            return String::new();
        }
        self.filter
            .as_ref()
            .map(|f| f.read(cx).value().to_string())
            .unwrap_or_default()
    }

    fn sort_button(&self, cx: &mut Context<Self>) -> Button {
        let desc = self.sort_desc;

        Button::new("sort-files")
            .xsmall()
            .ghost()
            .icon(if desc {
                IconName::ArrowDownZA
            } else {
                IconName::ArrowUpAZ
            })
            .tooltip(if desc {
                "Sorted Z\u{2192}A"
            } else {
                "Sorted A\u{2192}Z"
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.sort_desc = !desc;
                save_flag(this.model.read(cx), SORT_DESC_KEY, !desc);
                cx.notify();
            }))
    }

    /// Path | Tree.
    fn mode_switch(&self, cx: &mut Context<Self>) -> gpui_kit::gpui::Div {
        let mode = |id, icon, label, to: ListMode, cx: &mut Context<Self>| {
            let on = self.mode == to;
            let b = Button::new(id).small().icon(icon).label(label);
            let b = if on { b.primary() } else { b.outline() };
            b.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.mode = to;
                save_flag(this.model.read(cx), TREE_KEY, to == ListMode::Tree);
                cx.notify();
            }))
        };
        let path = mode("path-mode", IconName::List, "Path", ListMode::Path, cx);
        let tree = mode("tree-mode", IconName::ListTree, "Tree", ListMode::Tree, cx);
        div().flex().child(path).child(tree)
    }

    /// Opens or closes all folders; only in the tree.
    fn expand_button(&self, cx: &mut Context<Self>) -> Option<Button> {
        let all_open = self.open_default && self.toggled.is_empty();
        (self.mode == ListMode::Tree).then(|| {
            Button::new("expand-all")
                .xsmall()
                .ghost()
                .icon(IconName::ChevronsUpDown)
                .tooltip(if all_open {
                    "Collapse all folders"
                } else {
                    "Expand all folders"
                })
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_default = !all_open;
                    this.toggled.clear();
                    cx.notify();
                }))
        })
    }

    /// The magnifier that shows and hides the filter.
    fn filter_button(&self, cx: &mut Context<Self>) -> Button {
        let open = self.filter_open;
        Button::new("filter-toggle")
            .xsmall()
            .ghost()
            .icon(IconName::Search)
            .tooltip(if open {
                "Close the filter"
            } else {
                "Filter files"
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.filter_open = !open;
                if let Some(f) = this.filter.clone().filter(|_| !open) {
                    f.update(cx, |f, cx| f.focus(window, cx));
                }
                cx.notify();
            }))
    }

    fn filter_field(&self, cx: &gpui_kit::gpui::App) -> Option<Input> {
        let icon = Icon::new(IconName::Search)
            .xsmall()
            .text_color(cx.theme().muted_foreground);
        let filter = self.filter.as_ref().filter(|_| self.filter_open)?;
        Some(Input::new(filter).small().cleanable(true).suffix(icon))
    }

    /// Save a height that is being dragged, once the pointer rests.
    fn save_height(&mut self, key: &'static str, height: f32, cx: &mut Context<Self>) {
        let model = self.model.clone();
        self._save = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            model.update(cx, |m, _| {
                if let Err(e) = m.set_setting(key, Some(&height.to_string())) {
                    eprintln!("halyard: could not save {key}: {e:#}");
                }
            });
        }));
    }

    /// The file rows, flat or as a tree depending on the toggle; with "View all files" the
    /// unchanged files too, muted.
    fn file_list(
        &mut self,
        files: &[FileChange],
        source: Option<&Source>,
        kind: RowKind,
        cx: &mut Context<Self>,
    ) -> gpui_kit::gpui::Div {
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let filter = self.filter_text(cx);
        let all = match (source, self.view_all, &self.all_files) {
            (Some(s), true, Some((id, Ok(all)))) if *id == s.commit => Some(all.clone()),
            (Some(_), true, Some((_, Err(e)))) => {
                return div().text_sm().text_color(muted).child(e.clone());
            }
            _ => None,
        };
        let entries = file_list::entries(files, all.as_deref(), &filter);
        let mut list = div().flex().flex_col();
        if entries.is_empty() {
            return list.child(div().text_sm().text_color(muted).child("No matching files"));
        }
        let mut shown = 0;
        match self.mode {
            ListMode::Path => {
                for i in file_list::path_order(&entries, self.sort_desc) {
                    if shown == MAX_ROWS {
                        break;
                    }
                    shown += 1;
                    list =
                        list.child(self.entry_row(files, &entries[i], 0, false, source, kind, cx));
                }
            }
            ListMode::Tree => {
                // While filtering, every folder is open so the matches show.
                let filtering = !filter.trim().is_empty();
                let (default, toggled) = (self.open_default, self.toggled.clone());
                let rows = file_list::tree_rows(&entries, files, self.sort_desc, |p| {
                    filtering || default != toggled.contains(p)
                });
                for row in rows {
                    if shown == MAX_ROWS {
                        break;
                    }
                    shown += 1;
                    list = match row {
                        Row::Folder {
                            path,
                            name,
                            depth,
                            open,
                            counts,
                        } => list.child(self.folder_row(kind, path, name, depth, open, counts, cx)),
                        Row::File { entry, depth } => list.child(self.entry_row(
                            files,
                            &entries[entry],
                            depth,
                            true,
                            source,
                            kind,
                            cx,
                        )),
                    };
                }
            }
        }
        if shown == MAX_ROWS {
            list = list.child(div().pt_1().text_xs().text_color(muted).child(format!(
                "Showing the first {MAX_ROWS} rows; filter to narrow down."
            )));
        }
        list
    }

    /// A folder of the tree: caret, name, and its change counts (✎ 9 + 1).
    #[allow(clippy::too_many_arguments)]
    fn folder_row(
        &self,
        kind: RowKind,
        path: String,
        name: String,
        depth: usize,
        open: bool,
        counts: Counts,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let hover_bg = theme.list_active.opacity(0.5);
        let mut badges = div().flex().flex_row().items_center().gap_2().text_xs();
        for (n, icon, status) in [
            (counts.modified, IconName::Pencil, 'M'),
            (counts.added, IconName::Plus, 'A'),
            (counts.deleted, IconName::Minus, 'D'),
            (counts.renamed, IconName::ArrowRight, 'R'),
        ] {
            if n > 0 {
                badges = badges.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_0p5()
                        .child(
                            Icon::new(icon)
                                .xsmall()
                                .text_color(status_color(status, &theme)),
                        )
                        .child(n.to_string()),
                );
            }
        }
        let id = SharedString::from(format!("folder-{}-{path}", kind.id()));
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .pl(zpx(16.0 * depth as f32))
            .py_0p5()
            .rounded_sm()
            .text_sm()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .child(
                Icon::new(if open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall()
                .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .text_color(if counts.is_empty() {
                        theme.muted_foreground
                    } else {
                        theme.foreground
                    })
                    .child(name),
            )
            .child(badges)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if !this.toggled.remove(&path) {
                    this.toggled.insert(path.clone());
                }
                cx.notify();
            }))
    }

    /// A changed file's row, or a muted one for a file the commit did not change (opens
    /// the file as it was in the commit).
    #[allow(clippy::too_many_arguments)]
    fn entry_row(
        &self,
        files: &[FileChange],
        entry: &Entry,
        depth: usize,
        name_only: bool,
        source: Option<&Source>,
        kind: RowKind,
        cx: &mut Context<Self>,
    ) -> gpui_kit::gpui::AnyElement {
        if let Some(i) = entry.change {
            return self
                .file_row(files, i, depth, name_only, source, kind, cx)
                .into_any_element();
        }
        let theme = cx.theme().clone();
        let (dir, name) = match entry.path.rsplit_once('/') {
            Some((d, n)) if !name_only => (d.to_string(), n.to_string()),
            Some((_, n)) => (String::new(), n.to_string()),
            None => (String::new(), entry.path.clone()),
        };
        // Opens the file as it was in this commit.
        let target = match (&self.shown, source) {
            (Some(sel), Some(c)) => Some(OpenTarget::File {
                project: sel.project,
                path: entry.path.clone(),
                rev: Some(c.commit.to_string()),
            }),
            _ => None,
        };
        let selected = target
            .as_ref()
            .is_some_and(|t| self.model.read(cx).shows(t));
        let hover_bg = theme.list_active.opacity(0.5);
        div()
            .id(SharedString::from(format!("unchanged-{}", entry.path)))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .pl(zpx(16.0 * depth as f32))
            .py_0p5()
            .rounded_sm()
            .text_sm()
            .text_color(theme.muted_foreground)
            .whitespace_nowrap()
            .overflow_hidden()
            .cursor_pointer()
            .when(selected, |d| d.bg(selection_bg(&theme)))
            .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if let Some(t) = target.clone() {
                    this.toggle_file(t, ev, cx);
                }
            }))
            // As wide as the status icon of the others.
            .child(div().flex_none().size_3())
            .child(folder_and_name(dir, "/", name, &theme))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn file_row(
        &self,
        files: &[FileChange],
        index: usize,
        depth: usize,
        name_only: bool,
        source: Option<&Source>,
        kind: RowKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let f = &files[index];
        let (dir, name) = match f.path.rsplit_once('/') {
            Some((d, n)) => (d.to_string(), n.to_string()),
            None => (String::new(), f.path.clone()),
        };
        // Rows read "folder/name", as in GitKraken.
        let (folder, between) = match (&f.old_path, name_only) {
            (Some(old), _) => (old.clone(), " \u{2192} "),
            (None, false) => (dir, "/"),
            (None, true) => (String::new(), ""),
        };
        let target = match (&self.shown, source) {
            (Some(sel), Some(c)) => Some(OpenTarget::CommitDiff {
                project: sel.project,
                commit: c.commit.to_string(),
                base: c.base.map(str::to_string),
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
        // Highlighted while its diff is the displayed tab.
        let selected = target
            .as_ref()
            .is_some_and(|t| self.model.read(cx).shows(t));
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
        let row_group = SharedString::from(format!("{row_id}-{index}"));
        div()
            .id((row_id, index))
            .group(row_group.clone())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .pl(zpx(16.0 * depth as f32))
            .py_0p5()
            .rounded_sm()
            .text_sm()
            .cursor_pointer()
            .when(selected, |d| d.bg(selection_bg(&theme)))
            .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
            .child(
                Icon::new(status_icon(f.status))
                    .xsmall()
                    .text_color(status_color(f.status, &theme)),
            )
            .child(folder_and_name(folder, between, name, &theme).text_color(theme.foreground))
            // The button to stage or unstage shows under the pointer.
            .children(action.map(|b| {
                div()
                    .flex_none()
                    .invisible()
                    .group_hover(row_group.clone(), |s| s.visible())
                    .child(b)
            }))
            .children(line_counts(f, &theme))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if let Some(t) = target.clone() {
                    this.toggle_file(t, ev, cx);
                }
                cx.notify();
            }))
    }

    /// A click on a file shows it in the middle; a click on the one shown there closes it.
    fn toggle_file(&mut self, target: OpenTarget, ev: &ClickEvent, cx: &mut Context<Self>) {
        // The second click of a double click must not take back what the first one did.
        if ev.click_count() > 1 {
            return;
        }
        self.model.update(cx, |m, cx| {
            if m.shows(&target) {
                m.close_target(target, cx);
            } else if matches!(target, OpenTarget::File { .. }) {
                m.open(target, cx);
            } else {
                m.preview(target, cx);
            }
        });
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

    fn ensure_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.filter.is_none() {
            let e = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files"));
            cx.subscribe_in(&e, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            self.filter = Some(e);
        }
    }

    /// Create the commit message inputs on first use (they need a window).
    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.summary.is_none() {
            let e = cx.new(|cx| InputState::new(window, cx).placeholder("Commit summary"));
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
                    .placeholder("Description")
                    .rows(3)
            });
            self.description = Some(e);
        }
        if let Some((summary, description)) = self.fill_inputs.take() {
            if let Some(e) = &self.summary {
                e.update(cx, |i, cx| i.set_value(summary, window, cx));
            }
            if let Some(e) = &self.description {
                e.update(cx, |i, cx| i.set_value(description, window, cx));
            }
        }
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

/// "+254 −0" at the end of a file's row; nothing for a binary file, which has no lines.
fn line_counts(f: &FileChange, theme: &Theme) -> Option<gpui_kit::gpui::Div> {
    let (added, removed) = (f.added?, f.removed?);
    Some(
        div()
            .flex_none()
            .flex()
            .gap_1()
            .pr_1()
            .text_xs()
            .child(div().text_color(theme.green).child(format!("+{added}")))
            .child(
                div()
                    .text_color(theme.red)
                    .child(format!("\u{2212}{removed}")),
            ),
    )
}

/// "folder/name" with the folder muted. A long folder is shortened, but keeps what stands `between`;
/// the name only once little is left of the folder.
fn folder_and_name(
    folder: String,
    between: &'static str,
    name: String,
    theme: &Theme,
) -> gpui_kit::gpui::Div {
    let muted = theme.muted_foreground;
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .overflow_hidden()
        .whitespace_nowrap()
        .when(!folder.is_empty(), |d| {
            // A long one keeps a stub, "s\u{2026}/", so that no bare "/" stands before the name.
            let stub = if folder.chars().count() > 3 { 22. } else { 0. };
            let mut short = div()
                .min_w(zpx(stub))
                .truncate()
                .text_color(muted)
                .child(folder);
            // Gives way long before the name does.
            short.style().flex_shrink = Some(1000.);
            d.child(short)
                .child(div().flex_none().text_color(muted).child(between))
        })
        .child(div().min_w_0().truncate().child(name))
}

fn status_icon(status: char) -> IconName {
    match status {
        'A' | '?' => IconName::Plus,
        'D' => IconName::Minus,
        'R' | 'C' => IconName::ArrowRight,
        _ => IconName::Pencil,
    }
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
        (Data::Compare(a), Data::Compare(b)) => a == b,
        (Data::Wip(a, on), Data::Wip(b, now)) => a == b && on == now,
        _ => false,
    }
}

/// "2024-05-01 14:30", in local time, for an ISO 8601 time.
fn when(iso: &str) -> String {
    DateTime::parse_from_rfc3339(iso)
        .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// (files, added, removed); binary files add nothing to the line counts.
fn totals(files: &[FileChange]) -> (usize, u32, u32) {
    (
        files.len(),
        files.iter().filter_map(|f| f.added).sum(),
        files.iter().filter_map(|f| f.removed).sum(),
    )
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
        self.ensure_filter(window, cx);
        match data {
            None => body
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Loading\u{2026}"),
            Some(Err(e)) => body.text_sm().text_color(theme.red).child(e),
            // Its list scrolls by itself.
            Some(Ok(Data::Commit(d))) => return self.commit_view(&d, cx).into_any_element(),
            Some(Ok(Data::Compare(c))) => return self.compare_view(&c, cx).into_any_element(),
            Some(Ok(Data::Wip(state, _)))
                if state.staged.is_empty() && state.unstaged.is_empty() =>
            {
                body.text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No uncommitted changes")
            }
            // Its lists scroll by themselves.
            Some(Ok(Data::Wip(state, branch))) => {
                return self
                    .wip_view(&state, branch.as_deref(), cx)
                    .into_any_element();
            }
        }
        .into_any_element()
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
}
