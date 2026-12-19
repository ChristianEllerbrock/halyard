//! Left dock panel: the selected project's files as a tree (respects .gitignore); a click opens the file in a code tab.

use crate::format::{selection_bg, status_color};
use crate::state::{AppModel, ModelEvent, OpenTarget};
use gpui_kit::assets::IconName;
use gpui_kit::base::actions::Confirm;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Icon;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::list::ListItem;
use gpui_kit::component::tree::{TreeItem, TreeState, tree};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Task, Window, div, px,
};
use orch_core::model::ProjectId;
use orch_git::FileStatus;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// The letter shown for a changed file: untracked `?` as `U`, else the index letter if
/// set, else the worktree letter.
fn badge_letter(s: &FileStatus) -> char {
    if s.index == '?' {
        'U'
    } else if s.index != ' ' {
        s.index
    } else {
        s.worktree
    }
}

/// Uncommitted changes as the tree needs them.
#[derive(Debug, Default, PartialEq, Eq)]
struct Changes {
    /// File path to badge letter.
    files: HashMap<String, char>,
    /// Untracked directories (git reports them as `dir/`), with the trailing slash.
    untracked_dirs: Vec<String>,
    /// Every folder (no trailing slash) that contains a change.
    dirty_dirs: HashSet<String>,
}

impl Changes {
    fn new(statuses: &[FileStatus]) -> Self {
        let mut c = Changes::default();
        for s in statuses {
            let dir_path = if s.path.ends_with('/') {
                c.untracked_dirs.push(s.path.clone());
                s.path.trim_end_matches('/')
            } else {
                c.files.insert(s.path.clone(), badge_letter(s));
                &s.path
            };
            // The folder itself (for an untracked dir) and all its ancestors.
            let is_dir = s.path.ends_with('/');
            let mut end = dir_path.len();
            if is_dir {
                c.dirty_dirs.insert(dir_path.to_string());
            }
            while let Some(i) = dir_path[..end].rfind('/') {
                c.dirty_dirs.insert(dir_path[..i].to_string());
                end = i;
            }
        }
        c
    }

    /// The badge letter of a file (also for files inside an untracked directory).
    fn letter(&self, path: &str) -> Option<char> {
        self.files.get(path).copied().or_else(|| {
            self.untracked_dirs
                .iter()
                .any(|d| path.starts_with(d.as_str()))
                .then_some('U')
        })
    }

    fn folder_dirty(&self, path: &str) -> bool {
        self.dirty_dirs.contains(path)
            || self
                .untracked_dirs
                .iter()
                .any(|d| path.starts_with(d.as_str()))
    }
}

pub struct FilesPanel {
    model: Entity<AppModel>,
    tree: Entity<TreeState>,
    project: Option<ProjectId>,
    project_name: Option<String>,
    loading: bool,
    error: Option<String>,
    file_count: usize,
    changes: Arc<Changes>,
    status_task: Option<Task<()>>,
    load_task: Option<Task<()>>,
    focus_handle: FocusHandle,
}

impl FilesPanel {
    /// Follows the selected project.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| match ev {
            ModelEvent::SelectionChanged | ModelEvent::ProjectsChanged => {
                let selected = this.model.read(cx).selected_project();
                if selected != this.project {
                    this.reload(cx);
                }
            }
            ModelEvent::TaskChanged(_) => this.reload(cx),
            ModelEvent::CenterViewChanged => cx.notify(),
            _ => {}
        })
        .detach();
        let tree = cx.new(|cx| TreeState::new(cx));
        let mut this = Self {
            model,
            tree,
            project: None,
            project_name: None,
            loading: false,
            error: None,
            file_count: 0,
            changes: Arc::new(Changes::default()),
            status_task: None,
            load_task: None,
            focus_handle: cx.focus_handle(),
        };
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                if this.update(cx, |this, cx| this.poll_status(cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        this.reload(cx);
        this
    }

    /// Re-read the git status; only notifies when it changed.
    fn poll_status(&mut self, cx: &mut Context<Self>) {
        let selected = self.project;
        let Some(root) = selected.and_then(|id| self.model.read(cx).project_root(id)) else {
            return;
        };
        self.status_task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let repo = orch_git::Repo::open(&root)?;
                    repo.status(&root)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.project != selected {
                    return;
                }
                let new = Changes::new(&res.unwrap_or_default());
                if *this.changes != new {
                    this.changes = Arc::new(new);
                    cx.notify();
                }
            });
        }));
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let (selected, root, name) = {
            let m = self.model.read(cx);
            let sel = m.selected_project();
            (
                sel,
                sel.and_then(|id| m.project_root(id)),
                sel.and_then(|id| m.project(id).map(|p| p.name.clone())),
            )
        };
        self.project = selected;
        self.project_name = name;
        self.error = None;
        let Some(root) = root else {
            self.load_task = None;
            self.loading = false;
            self.file_count = 0;
            self.changes = Arc::new(Changes::default());
            self.tree.update(cx, |t, cx| t.set_items(Vec::new(), cx));
            cx.notify();
            return;
        };
        self.loading = true;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let repo = orch_git::Repo::open(&root)?;
                    let files = repo.list_files()?;
                    let status = repo.status(&root).unwrap_or_default();
                    Ok::<_, orch_git::GitError>((files, status))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.project != selected {
                    return;
                }
                this.loading = false;
                match res {
                    Ok((files, status)) => {
                        this.changes = Arc::new(Changes::new(&status));
                        this.file_count = files.len();
                        let items = build_tree(&files);
                        this.tree.update(cx, |t, cx| t.set_items(items, cx));
                    }
                    Err(e) => {
                        this.file_count = 0;
                        this.changes = Arc::new(Changes::default());
                        this.error = Some(format!("{e:#}"));
                        this.tree.update(cx, |t, cx| t.set_items(Vec::new(), cx));
                    }
                }
                cx.notify();
            });
        }));
    }
}

#[derive(Default)]
struct Node {
    dirs: BTreeMap<String, Node>,
    files: Vec<String>,
}

/// Turn sorted-or-not relative `/` paths into a tree: folders first, then files, each
/// alphabetical (case-insensitive). Item ids are the relative paths. All folders collapsed.
fn build_tree(paths: &[String]) -> Vec<TreeItem> {
    let mut root = Node::default();
    for p in paths {
        let mut parts: Vec<&str> = p.split('/').filter(|s| !s.is_empty()).collect();
        let Some(file) = parts.pop() else { continue };
        let mut node = &mut root;
        for d in parts {
            node = node.dirs.entry(d.to_string()).or_default();
        }
        node.files.push(file.to_string());
    }
    fn convert(node: &Node, prefix: &str) -> Vec<TreeItem> {
        let mut dirs: Vec<(&String, &Node)> = node.dirs.iter().collect();
        dirs.sort_by_key(|(n, _)| (n.to_lowercase(), (*n).clone()));
        let mut files: Vec<&String> = node.files.iter().collect();
        files.sort_by_key(|n| (n.to_lowercase(), (*n).clone()));
        let mut out = Vec::new();
        for (name, child) in dirs {
            let id = format!("{prefix}{name}");
            let children = convert(child, &format!("{id}/"));
            out.push(
                TreeItem::new(id, name.clone())
                    .folder(true)
                    .expanded(false)
                    .children(children),
            );
        }
        for name in files {
            out.push(TreeItem::new(format!("{prefix}{name}"), name.clone()));
        }
        out
    }
    convert(&root, "")
}

impl gpui_kit::base::dock::Panel for FilesPanel {
    fn closable(&self, _: &gpui_kit::gpui::App) -> bool {
        false
    }

    fn panel_name(&self) -> &'static str {
        "files"
    }
}

impl Panel for FilesPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, _: &App) -> Option<SharedString> {
        Some("Files".into())
    }
}

impl EventEmitter<PanelEvent> for FilesPanel {}

impl Focusable for FilesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for FilesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(px(32.))
            .px_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .overflow_hidden()
                    .child(self.project_name.clone().unwrap_or_default()),
            )
            .child(
                Button::new("files-refresh")
                    .ghost()
                    .xsmall()
                    .icon(IconName::RefreshCw)
                    .tooltip("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            );
        let body = if self.project.is_none() {
            div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("No project selected")
                .into_any_element()
        } else if let Some(err) = &self.error {
            div()
                .p_3()
                .text_sm()
                .text_color(theme.red)
                .child(err.clone())
                .into_any_element()
        } else if self.loading && self.file_count == 0 {
            div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child("Loading...")
                .into_any_element()
        } else {
            let model = self.model.clone();
            let project = self.project;
            let fg = theme.foreground;
            let dirty_color = theme.yellow;
            let theme = theme.clone();
            let muted = theme.muted_foreground;
            let changes = self.changes.clone();
            let confirm_model = self.model.clone();
            let confirm_tree = self.tree.clone();
            div()
                .flex_1()
                .min_h_0()
                .capture_action(move |_: &Confirm, _, cx| {
                    let Some(project) = project else { return };
                    let picked = confirm_tree
                        .read(cx)
                        .selected_entry()
                        .filter(|e| !e.is_folder())
                        .map(|e| e.item().id.to_string());
                    if let Some(path) = picked {
                        confirm_model
                            .update(cx, |m, cx| m.open(OpenTarget::File { project, path }, cx));
                    }
                })
                .child(tree(&self.tree, move |ix, entry, _, _, cx| {
                    let item = entry.item();
                    let is_folder = entry.is_folder();
                    let chevron = if !is_folder {
                        div().w(px(12.)).into_any_element()
                    } else if entry.is_expanded() {
                        Icon::new(IconName::ChevronDown)
                            .xsmall()
                            .text_color(muted)
                            .into_any_element()
                    } else {
                        Icon::new(IconName::ChevronRight)
                            .xsmall()
                            .text_color(muted)
                            .into_any_element()
                    };
                    let kind = if !is_folder {
                        IconName::File
                    } else if entry.is_expanded() {
                        IconName::FolderOpen
                    } else {
                        IconName::Folder
                    };
                    let id = item.id.to_string();
                    let model = model.clone();
                    let letter = if is_folder { None } else { changes.letter(&id) };
                    let dirty_folder = is_folder && changes.folder_dirty(&id);
                    // "U" here means untracked (new), not git's unmerged: color it as added.
                    let tint = letter.map(|l| status_color(if l == 'U' { '?' } else { l }, &theme));
                    let row = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .w_full()
                        .pl(px(8.0 + entry.depth() as f32 * 12.0))
                        .text_sm()
                        .text_color(fg)
                        .child(chevron)
                        .child(Icon::new(kind).xsmall().text_color(muted))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .when_some(tint, |d, c| d.text_color(c))
                                .child(item.label.clone()),
                        )
                        .when_some(letter.zip(tint), |d, (l, c)| {
                            d.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(c)
                                    .child(l.to_string()),
                            )
                        })
                        .when(dirty_folder, |d| {
                            d.child(
                                div()
                                    .flex_none()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(dirty_color),
                            )
                        });
                    // Highlighted while this file is the displayed center tab. The row fills
                    // the item and always has a background, which hides ListItem's own
                    // (faint) selection and hover colors; the row brings its own hover.
                    let shown = !is_folder
                        && project.is_some_and(|project| {
                            model.read(cx).shows(&OpenTarget::File {
                                project,
                                path: id.clone(),
                            })
                        });
                    let hover_bg = theme.list_hover;
                    let row = row
                        .id(("file-row", ix))
                        .h(px(24.))
                        .pr_2()
                        .bg(if shown {
                            selection_bg(&theme)
                        } else {
                            theme.sidebar
                        })
                        .when(!shown, |d| d.hover(move |s| s.bg(hover_bg)));
                    let mut li = ListItem::new(ix).h(px(24.)).px_0().py_0().child(row);
                    if !is_folder && let Some(project) = project {
                        li = li.on_click(move |_, _, cx| {
                            let target = OpenTarget::File {
                                project,
                                path: id.clone(),
                            };
                            model.update(cx, |m, cx| m.open(target, cx));
                        });
                    }
                    li
                }))
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.sidebar)
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(items: &[TreeItem]) -> Vec<String> {
        items.iter().map(|i| i.id.to_string()).collect()
    }

    fn paths(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn nested_dirs_and_ids() {
        let t = build_tree(&paths(&["src/a/b.rs", "src/main.rs", "README.md"]));
        assert_eq!(ids(&t), ["src", "README.md"]);
        assert!(t[0].is_folder());
        assert!(!t[0].is_expanded());
        assert_eq!(ids(&t[0].children), ["src/a", "src/main.rs"]);
        assert_eq!(ids(&t[0].children[0].children), ["src/a/b.rs"]);
        assert_eq!(t[0].children[0].children[0].label.as_ref(), "b.rs");
    }

    #[test]
    fn folders_first_then_case_insensitive() {
        let t = build_tree(&paths(&["b.txt", "A.txt", "z/x", "Y/x", "c.txt"]));
        assert_eq!(ids(&t), ["Y", "z", "A.txt", "b.txt", "c.txt"]);
    }

    #[test]
    fn file_and_folder_with_similar_names() {
        let t = build_tree(&paths(&["foo.rs", "foo/bar.rs", "foo-bar.rs", "foobar/x"]));
        assert_eq!(ids(&t), ["foo", "foobar", "foo-bar.rs", "foo.rs"]);
        assert!(t[0].is_folder());
        assert_eq!(ids(&t[0].children), ["foo/bar.rs"]);
    }

    fn st(path: &str, index: char, worktree: char) -> FileStatus {
        FileStatus {
            path: path.into(),
            index,
            worktree,
        }
    }

    #[test]
    fn badge_letters() {
        assert_eq!(badge_letter(&st("a", '?', '?')), 'U');
        assert_eq!(badge_letter(&st("a", 'A', ' ')), 'A');
        assert_eq!(badge_letter(&st("a", 'M', 'M')), 'M');
        assert_eq!(badge_letter(&st("a", ' ', 'D')), 'D');
    }

    #[test]
    fn dirty_folders_and_lookup() {
        let c = Changes::new(&[
            st("src/a/b.rs", ' ', 'M'),
            st("README.md", '?', '?'),
            st("new/", '?', '?'),
        ]);
        assert!(c.folder_dirty("src"));
        assert!(c.folder_dirty("src/a"));
        assert!(!c.folder_dirty("docs"));
        assert!(c.folder_dirty("new"));
        assert!(c.folder_dirty("new/sub"));
        assert_eq!(c.letter("src/a/b.rs"), Some('M'));
        assert_eq!(c.letter("README.md"), Some('U'));
        assert_eq!(c.letter("new/x.rs"), Some('U'));
        assert_eq!(c.letter("src/a/c.rs"), None);
    }
}
