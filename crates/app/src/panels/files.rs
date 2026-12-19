//! Left dock panel: the selected project's files as a tree (respects .gitignore); a click opens the file in a code tab.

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
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Task, Window, div, px,
};
use orch_core::model::ProjectId;
use std::collections::BTreeMap;

pub struct FilesPanel {
    model: Entity<AppModel>,
    tree: Entity<TreeState>,
    project: Option<ProjectId>,
    project_name: Option<String>,
    loading: bool,
    error: Option<String>,
    file_count: usize,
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
            load_task: None,
            focus_handle: cx.focus_handle(),
        };
        this.reload(cx);
        this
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
            self.tree.update(cx, |t, cx| t.set_items(Vec::new(), cx));
            cx.notify();
            return;
        };
        self.loading = true;
        cx.notify();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { orch_git::Repo::open(&root)?.list_files() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.project != selected {
                    return;
                }
                this.loading = false;
                match res {
                    Ok(files) => {
                        this.file_count = files.len();
                        let items = build_tree(&files);
                        this.tree.update(cx, |t, cx| t.set_items(items, cx));
                    }
                    Err(e) => {
                        this.file_count = 0;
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
            let muted = theme.muted_foreground;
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
                .child(tree(&self.tree, move |ix, entry, _selected, _, _| {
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
                    let row = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .pl(px(entry.depth() as f32 * 12.0))
                        .text_sm()
                        .text_color(fg)
                        .child(chevron)
                        .child(Icon::new(kind).xsmall().text_color(muted))
                        .child(item.label.clone());
                    let mut li = ListItem::new(ix).h(px(24.)).px_2().child(row);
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
}
