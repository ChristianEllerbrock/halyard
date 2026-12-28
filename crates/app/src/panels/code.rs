//! Center tab: one project file, read-only, with line numbers and syntax highlighting.
//! Markdown can be shown rendered, JSON and CSV data as a table.

use super::data_table::DataTableView;
use super::linked;
use super::picture::{self, Picture};
use crate::file_links::Places;
use crate::state::{AppModel, CenterView, ModelEvent, OpenTarget};
use crate::table_data::{Table, may_be_table};
use crate::zoom::zpx;
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dock::Panel;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PromptLevel, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div,
};
use orch_core::model::{ProjectId, TaskId};
use std::path::PathBuf;

const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// How often the file shown is read again.
const RELOAD: std::time::Duration = std::time::Duration::from_secs(5);

pub struct CodePanel {
    model: Entity<AppModel>,
    project: ProjectId,
    root: PathBuf,
    /// Relative to `root`, with `/` separators.
    path: String,
    /// Shown as it was in this commit (`None`: the file on disk).
    rev: Option<String>,
    /// A picture kept of this task: `root` is then the task's folder of them, and nothing
    /// outside it is read.
    kept: Option<TaskId>,
    editor: Entity<EditorState>,
    /// Shown instead of the editor (too large, binary, unreadable).
    message: Option<String>,
    /// Whether `text` is what was read last.
    loaded: bool,
    /// The file's text, for the Markdown preview.
    text: SharedString,
    /// Markdown shown rendered, or data as a table, instead of as source.
    preview: bool,
    /// The data of a JSON or CSV file that holds a table.
    table: Option<Entity<DataTableView>>,
    load_task: Option<Task<()>>,
    poll: Option<Task<()>>,
    pdf: Pdf,
    /// The file is a picture: shown instead of all the above.
    picture: picture::Shown,
    /// The picture file read last, to decode it only when it changed.
    stamp: Option<Stamp>,
    /// What the editor was told; it wraps from the start.
    wrap: bool,
    focus_handle: FocusHandle,
}

/// The PDF export of a Markdown file.
enum Pdf {
    None,
    Working,
    /// Where the last one was saved.
    Saved(PathBuf),
}

pub enum Loaded {
    Text(String),
    Message(String),
    /// A picture, or why it cannot be shown.
    Picture(Result<Box<Picture>, String>, Stamp),
    /// The picture read before (`seen`) is still the same.
    Unchanged,
}

/// Tells one version of a picture file from another.
#[derive(Clone)]
pub struct Stamp {
    /// Size and time of change of the file on disk, where known.
    meta: Option<(u64, std::time::SystemTime)>,
    hash: u64,
}

fn hash(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher as _};
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);
    hasher.finish()
}

/// Whether the file is read as a picture: by its name, or by how it starts.
fn is_picture(path: &str, start: &[u8]) -> bool {
    picture::has_picture_name(path) || crate::avatars::picture_format(start).is_some()
}

fn read_file(full: &std::path::Path, path: &str, seen: Option<&Stamp>) -> Loaded {
    use std::io::Read as _;
    let cannot = |e: std::io::Error| Loaded::Message(format!("Cannot read file: {e}"));
    let meta = match std::fs::metadata(full) {
        Ok(m) => m,
        Err(e) => return cannot(e),
    };
    let mut file = match std::fs::File::open(full) {
        Ok(f) => f,
        Err(e) => return cannot(e),
    };
    let mut bytes = Vec::new();
    if let Err(e) = (&mut file).take(12).read_to_end(&mut bytes) {
        return cannot(e);
    }
    let pictured = is_picture(path, &bytes);
    let limit = if pictured {
        picture::MAX_BYTES
    } else {
        MAX_BYTES
    };
    if meta.len() > limit {
        return Loaded::Message(picture::too_large(meta.len()));
    }
    let changed = meta.modified().ok().map(|t| (meta.len(), t));
    if pictured && changed.is_some() && seen.is_some_and(|s| s.meta == changed) {
        return Loaded::Unchanged;
    }
    // One byte more than allowed, should the file have grown.
    if let Err(e) = file
        .take(limit + 1 - bytes.len() as u64)
        .read_to_end(&mut bytes)
    {
        return cannot(e);
    }
    from_bytes(bytes, path, changed, seen)
}

fn from_bytes(
    bytes: Vec<u8>,
    path: &str,
    meta: Option<(u64, std::time::SystemTime)>,
    seen: Option<&Stamp>,
) -> Loaded {
    if is_picture(path, &bytes) {
        let hash = hash(&bytes);
        if seen.is_some_and(|s| s.hash == hash) {
            return Loaded::Unchanged;
        }
        return Loaded::Picture(picture::decode(&bytes).map(Box::new), Stamp { meta, hash });
    }
    if bytes.len() as u64 > MAX_BYTES {
        return Loaded::Message(picture::too_large(bytes.len() as u64));
    }
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return Loaded::Message("Binary file".into());
    }
    Loaded::Text(String::from_utf8_lossy(&bytes).into_owned())
}

/// A project file on disk, or as it was in the commit `rev`. Blocks.
pub fn load(root: &std::path::Path, path: &str, rev: Option<&str>, seen: Option<&Stamp>) -> Loaded {
    let Some(rev) = rev else {
        return read_file(&root.join(path), path, seen);
    };
    match orch_git::Repo::open(root).and_then(|r| r.file_at(rev, path)) {
        Ok(bytes) => from_bytes(bytes, path, None, seen),
        Err(e) => Loaded::Message(format!("Cannot read file: {e:#}")),
    }
}

/// A kept picture, if `path` stays inside the task's folder `dir`. Blocks.
fn load_kept(dir: &std::path::Path, path: &str, seen: Option<&Stamp>) -> Loaded {
    match orch_runtime::kept::resolve(dir, path) {
        Some(file) => read_file(&file, path, seen),
        None => Loaded::Message("Halyard has no kept copy of this file".into()),
    }
}

pub fn is_markdown(path: &str) -> bool {
    language_for_path(path) == "markdown"
}

/// Markdown rendered, filling the space below a tab's header. `places` is where its links
/// lead from ([`Places::beside`]).
pub fn markdown_view(text: SharedString, color: Hsla, places: &Places) -> impl IntoElement {
    div()
        .id("md-preview")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .child(
            div()
                .max_w(zpx(860.))
                .px_6()
                .py_4()
                .text_color(color)
                .child(linked::markdown("md-preview-text", text, places)),
        )
}

/// The kit's language name for a path ("text" when unknown).
pub fn language_for_path(path: &str) -> &'static str {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name {
        "Cargo.lock" => return "toml",
        ".zshrc" | ".bashrc" | ".bash_profile" | ".zprofile" | ".profile" => return "bash",
        _ => {}
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return "text";
    };
    match ext.to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "json" | "jsonc" => "json",
        "html" | "htm" => "html",
        "css" | "scss" => "css",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "yml" | "yaml" => "yaml",
        "sh" | "bash" | "zsh" => "bash",
        "py" => "python",
        "go" => "go",
        _ => "text",
    }
}

impl CodePanel {
    pub fn target(&self) -> OpenTarget {
        if let Some(task) = self.kept {
            return OpenTarget::Kept {
                task,
                path: self.path.clone(),
            };
        }
        OpenTarget::File {
            project: self.project,
            path: self.path.clone(),
            rev: self.rev.clone(),
        }
    }

    fn view(&self) -> CenterView {
        CenterView::Target(self.target())
    }

    /// The commit shown, shortened ("c73e6ec").
    fn short_rev(&self) -> Option<String> {
        self.rev.as_ref().map(|r| r.chars().take(7).collect())
    }

    /// Show `root/path`. The file is read in the background.
    pub fn new(
        project: ProjectId,
        root: PathBuf,
        path: String,
        rev: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(project, root, path, rev, None, window, cx)
    }

    /// Show the picture `path` kept of `task` in its folder `dir`.
    pub fn kept(
        task: TaskId,
        project: ProjectId,
        dir: PathBuf,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(project, dir, path, None, Some(task), window, cx)
    }

    fn build(
        project: ProjectId,
        root: PathBuf,
        path: String,
        rev: Option<String>,
        kept: Option<TaskId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let lang = language_for_path(&path);
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang)
                .line_number(true)
                .searchable(true)
        });
        let model = AppModel::global(cx);
        cx.subscribe(&model, |this, _, ev: &ModelEvent, cx| {
            if matches!(ev, ModelEvent::ShowRendered(t) if *t == this.target()) && !this.preview {
                this.set_preview(true);
                AppModel::tab_state_changed(cx);
                cx.notify();
            }
        })
        .detach();
        let mut this = Self {
            model,
            project,
            root,
            // Data opens as a table, if the file turns out to hold one, and the reports of
            // a research project are there to be read.
            preview: may_be_table(&path)
                || is_markdown(&path) && {
                    let m = AppModel::global(cx).read(cx);
                    m.research(m.shown_scope(project))
                },
            table: None,
            path,
            rev,
            kept,
            editor,
            message: None,
            loaded: false,
            text: SharedString::default(),
            load_task: None,
            poll: None,
            pdf: Pdf::None,
            picture: None,
            stamp: None,
            wrap: true,
            focus_handle: cx.focus_handle(),
        };
        this.reload(window, cx);
        this
    }

    /// Whether the file is Markdown, which can be previewed.
    fn is_markdown(&self) -> bool {
        is_markdown(&self.path)
    }

    /// Show a Markdown file rendered or data as a table (`true`), or the source.
    pub fn set_preview(&mut self, on: bool) {
        self.preview = on && (self.is_markdown() || may_be_table(&self.path));
    }

    /// "Export as PDF": ask where to save it, then make it in the background.
    fn export_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = crate::pdf::file_name(&self.path);
        let rx = cx.prompt_for_new_path(&crate::format::downloads(), Some(&name));
        let text = self.text.clone();
        let file = self.root.join(&self.path);
        cx.spawn_in(window, async move |this, cx| {
            let to = match rx.await {
                Ok(Ok(Some(to))) => Ok(to),
                Ok(Err(e)) => Err(e),
                // Cancelled.
                _ => return,
            };
            let result = match to {
                Err(e) => Err(e),
                Ok(to) => {
                    let _ = this.update(cx, |this, cx| {
                        this.pdf = Pdf::Working;
                        cx.notify();
                    });
                    cx.background_executor()
                        .spawn(async move {
                            let dir = file.parent().unwrap_or(&file);
                            crate::pdf::export(&text, dir, &to).map(|()| to)
                        })
                        .await
                }
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.pdf = match result {
                    Ok(to) => Pdf::Saved(to),
                    Err(e) => {
                        drop(window.prompt(
                            PromptLevel::Warning,
                            "The PDF was not made",
                            Some(&format!("{e:#}")),
                            &["OK"],
                            cx,
                        ));
                        Pdf::None
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (root, path, rev) = (self.root.clone(), self.path.clone(), self.rev.clone());
        let name = path.clone();
        let kept = self.kept.is_some();
        let seen = self.stamp.clone();
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let (loaded, table) = cx
                .background_executor()
                .spawn(async move {
                    let loaded = if kept {
                        load_kept(&root, &path, seen.as_ref())
                    } else {
                        load(&root, &path, rev.as_deref(), seen.as_ref())
                    };
                    let table = match &loaded {
                        Loaded::Text(text) => Table::parse(&name, text),
                        _ => None,
                    };
                    (loaded, table)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.load_task = None;
                // Unchanged: keep the scroll position and a table's sorting.
                if matches!(loaded, Loaded::Unchanged) {
                    return;
                }
                if this.loaded && matches!(&loaded, Loaded::Text(t) if *t == *this.text) {
                    return;
                }
                this.table =
                    table.map(|t| cx.new(|cx| DataTableView::new(&this.path, t, window, cx)));
                match loaded {
                    // Returned above.
                    Loaded::Unchanged => {}
                    Loaded::Picture(read, stamp) => {
                        picture::put(&mut this.picture, read, cx);
                        this.stamp = Some(stamp);
                        this.message = None;
                        this.loaded = false;
                    }
                    Loaded::Text(text) => {
                        this.picture = None;
                        this.stamp = None;
                        this.message = None;
                        this.loaded = true;
                        this.text = text.clone().into();
                        this.editor
                            .update(cx, |e, cx| e.set_value(text, window, cx));
                    }
                    Loaded::Message(m) => {
                        this.picture = None;
                        this.stamp = None;
                        this.message = Some(m);
                        this.loaded = false;
                    }
                }
                cx.notify();
            });
        }));
    }
}

impl gpui_kit::base::dock::Panel for CodePanel {
    fn panel_name(&self) -> &'static str {
        "code"
    }

    fn dump(&self, _: &gpui_kit::gpui::App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::FileInfo {
                project: self.project,
                path: self.path.clone(),
                preview: self.preview,
                rev: self.rev.clone(),
                kept: self.kept,
            },
        )
    }

    fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A task or another program may change the file: read it now and while it is shown.
        self.poll = (active && self.rev.is_none()).then(|| {
            cx.spawn_in(window, async move |this, cx| {
                // A load that still runs (a large picture) is not started over.
                while this
                    .update_in(cx, |this, window, cx| {
                        if this.load_task.is_none() {
                            this.reload(window, cx);
                        }
                    })
                    .is_ok()
                {
                    cx.background_executor().timer(RELOAD).await;
                }
            })
        });
        AppModel::report_view(self.view(), active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        AppModel::report_view(self.view(), false, cx);
    }
}

impl Panel for CodePanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            self.tab_label(cx).unwrap_or_default(),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for CodePanel {}

impl Focusable for CodePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CodePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let wrap = self.model.read(cx).wrap_lines();
        if self.wrap != wrap {
            self.wrap = wrap;
            self.editor
                .update(cx, |e, cx| e.set_soft_wrap(wrap, window, cx));
        }
        let pictured = self.picture.is_some();
        let shows_source = self.message.is_none()
            && !pictured
            && !(self.preview && (self.is_markdown() || self.table.is_some()));
        let view = self.picture.as_ref().and_then(|p| p.as_ref().ok());
        let theme = cx.theme().clone();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(zpx(28.))
            .px_2()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_3()
                    .min_w_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(theme.mono_font_family.clone())
                            .child(match self.short_rev() {
                                Some(r) => format!("{} at {r}", self.path),
                                None => self.path.clone(),
                            }),
                    )
                    .when(self.kept.is_some(), |d| {
                        d.child(div().flex_none().child("Kept copy"))
                    })
                    .when_some(view, |d, view| {
                        d.child(div().flex_none().child(view.read(cx).info()))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .when(self.rev.is_some(), |d| {
                        let current = OpenTarget::File {
                            project: self.project,
                            path: self.path.clone(),
                            rev: None,
                        };
                        d.child(
                            Button::new("code-current")
                                .ghost()
                                .xsmall()
                                .label("Open current version")
                                .tooltip("The file as it is in the project now")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let t = current.clone();
                                    this.model.update(cx, |m, cx| m.open(t, cx));
                                })),
                        )
                    })
                    .when_some(self.table.as_ref().filter(|_| self.preview), |d, table| {
                        d.child(DataTableView::export_button(table))
                    })
                    .when_some(view, |d, view| d.child(picture::size_button(view, cx)))
                    .when(
                        self.preview && self.is_markdown() && self.message.is_none() && !pictured,
                        |d| {
                            let working = matches!(self.pdf, Pdf::Working);
                            d.when_some(
                                match &self.pdf {
                                    Pdf::Saved(to) => Some(to.clone()),
                                    _ => None,
                                },
                                |d, to| {
                                    d.child(
                                        Button::new("code-pdf-open")
                                            .ghost()
                                            .xsmall()
                                            .label("Open PDF")
                                            .tooltip(format!("Saved as {}", to.display()))
                                            .on_click(move |_, _, cx| cx.open_with_system(&to)),
                                    )
                                },
                            )
                            .child(
                                Button::new("code-pdf")
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::ArrowDownToLine)
                                    .label(if working {
                                        "Exporting\u{2026}"
                                    } else {
                                        "Export as PDF"
                                    })
                                    .tooltip("Save the rendered file as a PDF")
                                    .disabled(working)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.export_pdf(window, cx)
                                    })),
                            )
                        },
                    )
                    .when(
                        !pictured && (self.is_markdown() || self.table.is_some()),
                        |d| {
                            let preview = self.preview;
                            let table = self.table.is_some();
                            d.child(
                                Button::new("code-preview")
                                    .ghost()
                                    .xsmall()
                                    .icon(if preview {
                                        IconName::Code
                                    } else if table {
                                        IconName::Table
                                    } else {
                                        IconName::Eye
                                    })
                                    .label(match (preview, table) {
                                        (true, _) => "Source",
                                        (false, true) => "Table",
                                        (false, false) => "Preview",
                                    })
                                    .tooltip(match (preview, table) {
                                        (true, _) => "Show the text of the file",
                                        (false, true) => "Show the data as a table",
                                        (false, false) => "Show the Markdown rendered",
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_preview(!preview);
                                        AppModel::tab_state_changed(cx);
                                        cx.notify();
                                    })),
                            )
                        },
                    )
                    .when(shows_source, |d| d.child(crate::wrap::button(cx)))
                    .child(
                        Button::new("code-reload")
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .xsmall()
                            .tooltip("Reload")
                            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                    ),
            );
        let why = self.picture.as_ref().and_then(|p| p.as_ref().err());
        let body = match self.message.as_ref().or(why) {
            Some(m) => div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(m.clone())
                .into_any_element(),
            None if let Some(Ok(view)) = &self.picture => div()
                .flex_1()
                .min_h_0()
                .child(view.clone())
                .into_any_element(),
            None if self.preview && self.table.is_some() => div()
                .flex_1()
                .min_h_0()
                .children(self.table.clone())
                .into_any_element(),
            None if self.preview && self.is_markdown() => {
                let places = Places::beside(self.project, self.root.clone(), &self.path);
                markdown_view(self.text.clone(), theme.foreground, &places).into_any_element()
            }
            None => div()
                .flex_1()
                .min_h_0()
                .child(
                    Editor::new(&self.editor)
                        .readonly(true)
                        .bordered(false)
                        .size_full(),
                )
                .into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .child(header)
            .child(body)
    }
}

impl CodePanel {
    fn tab_label(&self, _: &App) -> Option<SharedString> {
        let name = self.path.rsplit('/').next().unwrap_or(&self.path);
        Some(match self.short_rev() {
            Some(r) => format!("{name} @ {r}").into(),
            None => name.to_string().into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages() {
        for (p, l) in [
            ("src/main.rs", "rust"),
            ("a/b.ts", "typescript"),
            ("x.tsx", "tsx"),
            ("x.mjs", "javascript"),
            ("package.json", "json"),
            ("index.html", "html"),
            ("s.scss", "css"),
            ("README.md", "markdown"),
            ("Cargo.toml", "toml"),
            ("Cargo.lock", "toml"),
            ("ci.yml", "yaml"),
            ("run.sh", "bash"),
            ("home/.zshrc", "bash"),
            ("x.py", "python"),
            ("main.go", "go"),
            ("Makefile", "text"),
            ("a.unknown", "text"),
            ("FOO.RS", "rust"),
        ] {
            assert_eq!(language_for_path(p), l, "{p}");
        }
    }
}
