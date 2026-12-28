//! Center tab: one project file, read-only, with line numbers and syntax highlighting.
//! Markdown can be shown rendered, JSON and CSV data as a table.

use super::data_table::DataTableView;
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
use gpui_kit::component::text::TextView;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PromptLevel, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div,
};
use orch_core::model::ProjectId;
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
}

fn read_file(full: &std::path::Path) -> Loaded {
    use std::io::Read as _;
    let meta = match std::fs::metadata(full) {
        Ok(m) => m,
        Err(e) => return Loaded::Message(format!("Cannot read file: {e}")),
    };
    if meta.len() > MAX_BYTES {
        let mb = meta.len() as f64 / (1024.0 * 1024.0);
        return Loaded::Message(format!("File too large to show ({mb:.1} MB)"));
    }
    let mut bytes = Vec::new();
    if let Err(e) = std::fs::File::open(full).and_then(|mut f| f.read_to_end(&mut bytes)) {
        return Loaded::Message(format!("Cannot read file: {e}"));
    }
    from_bytes(bytes)
}

fn from_bytes(bytes: Vec<u8>) -> Loaded {
    if bytes.len() as u64 > MAX_BYTES {
        let mb = bytes.len() as f64 / (1024.0 * 1024.0);
        return Loaded::Message(format!("File too large to show ({mb:.1} MB)"));
    }
    if bytes.iter().take(8192).any(|b| *b == 0) {
        return Loaded::Message("Binary file".into());
    }
    Loaded::Text(String::from_utf8_lossy(&bytes).into_owned())
}

/// A project file on disk, or as it was in the commit `rev`. Blocks.
pub fn load(root: &std::path::Path, path: &str, rev: Option<&str>) -> Loaded {
    let Some(rev) = rev else {
        return read_file(&root.join(path));
    };
    match orch_git::Repo::open(root).and_then(|r| r.file_at(rev, path)) {
        Ok(bytes) => from_bytes(bytes),
        Err(e) => Loaded::Message(format!("Cannot read file: {e:#}")),
    }
}

pub fn is_markdown(path: &str) -> bool {
    language_for_path(path) == "markdown"
}

/// Markdown rendered, filling the space below a tab's header.
pub fn markdown_view(text: SharedString, color: Hsla) -> impl IntoElement {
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
                .child(TextView::markdown("md-preview-text", text)),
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
            editor,
            message: None,
            loaded: false,
            text: SharedString::default(),
            load_task: None,
            poll: None,
            pdf: Pdf::None,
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
        self.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let (loaded, table) = cx
                .background_executor()
                .spawn(async move {
                    let loaded = load(&root, &path, rev.as_deref());
                    let table = match &loaded {
                        Loaded::Text(text) => Table::parse(&name, text),
                        Loaded::Message(_) => None,
                    };
                    (loaded, table)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Unchanged: keep the scroll position and a table's sorting.
                if this.loaded && matches!(&loaded, Loaded::Text(t) if *t == *this.text) {
                    return;
                }
                this.table =
                    table.map(|t| cx.new(|cx| DataTableView::new(&this.path, t, window, cx)));
                match loaded {
                    Loaded::Text(text) => {
                        this.message = None;
                        this.loaded = true;
                        this.text = text.clone().into();
                        this.editor
                            .update(cx, |e, cx| e.set_value(text, window, cx));
                    }
                    Loaded::Message(m) => {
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
            },
        )
    }

    fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        // A task or another program may change the file: read it now and while it is shown.
        self.poll = (active && self.rev.is_none()).then(|| {
            cx.spawn_in(window, async move |this, cx| {
                while this
                    .update_in(cx, |this, window, cx| this.reload(window, cx))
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
        let shows_source = self.message.is_none()
            && !(self.preview && (self.is_markdown() || self.table.is_some()));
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
                    .text_xs()
                    .font_family(theme.mono_font_family.clone())
                    .text_color(theme.muted_foreground)
                    .child(match self.short_rev() {
                        Some(r) => format!("{} at {r}", self.path),
                        None => self.path.clone(),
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
                    .when(
                        self.preview && self.is_markdown() && self.message.is_none(),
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
                    .when(self.is_markdown() || self.table.is_some(), |d| {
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
                    })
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
        let body = match &self.message {
            Some(m) => div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(m.clone())
                .into_any_element(),
            None if self.preview && self.table.is_some() => div()
                .flex_1()
                .min_h_0()
                .children(self.table.clone())
                .into_any_element(),
            None if self.preview && self.is_markdown() => {
                markdown_view(self.text.clone(), theme.foreground).into_any_element()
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
