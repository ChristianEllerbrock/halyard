//! Center tab: a diff (working changes, a commit, or a task) in the kit's virtualized diff view.
//! The diff of a single Markdown file can show the file rendered instead; that of a single
//! picture shows the picture as it is after the change.

use super::code::{self, Loaded, Stamp};
use super::picture;
use crate::file_links::Places;
use crate::state::{AppModel, CenterView, ModelEvent, OpenTarget};
use gpui_kit::assets::IconName;
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{Diff, DiffFile, DiffMode, DiffState};
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::prelude::FluentBuilder as _;
use gpui_kit::gpui::{
    App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Task, Window, div,
};
use orch_git::Repo;
use std::time::Duration;

pub struct DiffPanel {
    model: Entity<AppModel>,
    target: OpenTarget,
    /// Whether this is the displayed tab (it reports its target as the center view).
    active: bool,
    /// The project's preview tab, which file clicks in the details retarget.
    preview: bool,
    state: Entity<DiffState>,
    /// Markdown files are shown rendered instead of their changes. Stays on while file
    /// clicks retarget the tab; other files show their changes.
    rendered: bool,
    /// The text after the change, when the diff is that of one Markdown file that has one.
    markdown: Option<SharedString>,
    /// The picture, when the diff is that of one picture file that is still there.
    picture: picture::Shown,
    stamp: Option<Stamp>,
    /// `None` until the first load finishes.
    loaded: Option<Result<Summary, String>>,
    /// Set when new content arrives: the diff widget sizes its rows from the
    /// viewport it measured in the previous frame, so a freshly shown diff needs
    /// one more frame or it stays as narrow as its longest line.
    relayout: bool,
    generation: u64,
    /// Raw patch text behind the shown files, to skip no-op reloads.
    last_text: Option<String>,
    _load: Option<Task<()>>,
    _poll: Option<Task<()>>,
    focus_handle: FocusHandle,
}

#[derive(Clone)]
struct Summary {
    files: usize,
    added: usize,
    removed: usize,
    /// Set when no file has content changes (pure renames or mode changes): what to say
    /// instead of an empty diff view.
    only_meta: Option<String>,
}

/// "Renamed a.txt → b.txt" lines for files without content changes, if that is all there is.
fn only_meta(files: &[DiffFile]) -> Option<String> {
    if files.is_empty()
        || files
            .iter()
            .any(|f| f.additions() > 0 || f.deletions() > 0 || f.is_binary())
    {
        return None;
    }
    let lines: Vec<String> = files
        .iter()
        .map(|f| match (f.original_path(), f.modified_path()) {
            (Some(old), Some(new)) if old != new => format!("Renamed {old} \u{2192} {new}"),
            (None, _) => format!("Added empty file {}", f.path()),
            (_, None) => format!("Deleted empty file {}", f.path()),
            _ => format!("{}: no content changes", f.path()),
        })
        .collect();
    Some(format!("{}\n(no content changes)", lines.join("\n")))
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
        t.push('\u{2026}');
        t
    }
}

impl DiffPanel {
    /// `target` is one of the diff variants of [`OpenTarget`]; the diff loads in the background.
    pub fn new(target: OpenTarget, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let _ = window;
        let model = AppModel::global(cx);
        let mut _poll = None;
        match &target {
            OpenTarget::TaskDiff { task } => {
                let task = *task;
                cx.subscribe(&model, move |this, _, ev: &ModelEvent, cx| {
                    if matches!(ev, ModelEvent::TaskChanged(id) if *id == task) {
                        this.reload(cx);
                    }
                })
                .detach();
            }
            OpenTarget::WorkingDiff { .. } => _poll = Some(Self::poll(cx)),
            _ => {}
        }
        let mut this = Self {
            model,
            target,
            active: false,
            preview: false,
            rendered: false,
            markdown: None,
            picture: None,
            stamp: None,
            state: cx.new(|cx| DiffState::new(Vec::<DiffFile>::new(), cx)),
            loaded: None,
            relayout: false,
            generation: 0,
            last_text: None,
            _load: None,
            _poll,
            focus_handle: cx.focus_handle(),
        };
        this.reload(cx);
        this
    }

    /// Working changes have no event when they change: reload every few seconds.
    fn poll(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                let again = this.update(cx, |this, cx| {
                    // A load that still runs (a large picture) is not started over.
                    if this._load.is_none() {
                        this.reload(cx);
                    }
                });
                if again.is_err() {
                    break;
                }
            }
        })
    }

    /// Show another working or commit diff in this tab (the preview tab). Task diffs keep
    /// their own tab and are not shown here.
    pub fn target(&self) -> &OpenTarget {
        &self.target
    }

    pub fn is_preview(&self) -> bool {
        self.preview
    }

    /// Show Markdown files rendered (`true`) or their changes.
    pub fn set_rendered(&mut self, on: bool) {
        self.rendered = on;
    }

    pub fn mark_preview(&mut self) {
        self.preview = true;
    }

    pub fn set_target(&mut self, target: OpenTarget, cx: &mut Context<Self>) {
        if self.target == target {
            return;
        }
        if self.active {
            AppModel::report_view(CenterView::Target(self.target.clone()), false, cx);
            AppModel::report_view(CenterView::Target(target.clone()), true, cx);
        }
        self._poll = matches!(target, OpenTarget::WorkingDiff { .. }).then(|| Self::poll(cx));
        self.target = target;
        self.loaded = None;
        self.last_text = None;
        self.markdown = None;
        self.picture = None;
        self.stamp = None;
        self.reload(cx);
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let model = self.model.read(cx);
        let target = self.target.clone();
        let file = self.file();
        let seen = self.stamp.clone();
        let rt = model.runtime().clone();
        let root = match &target {
            OpenTarget::WorkingDiff { project, .. } | OpenTarget::CommitDiff { project, .. } => {
                model.project_root(*project)
            }
            _ => None,
        };
        self._load = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let mut markdown = None;
                    let mut pictured = None;
                    if let (Some(root), Some(OpenTarget::File { path, rev, .. })) = (&root, file) {
                        let shows = code::is_markdown(&path) || picture::has_picture_name(&path);
                        if shows {
                            match code::load(root, &path, rev.as_deref(), seen.as_ref()) {
                                Loaded::Text(text) => markdown = Some(SharedString::from(text)),
                                loaded @ (Loaded::Picture(..) | Loaded::Unchanged) => {
                                    pictured = Some(loaded)
                                }
                                // Deleted, or too large to show.
                                Loaded::Message(_) => {}
                            }
                        }
                    }
                    let text = match target {
                        OpenTarget::WorkingDiff { path, .. } => {
                            let root = root.ok_or("project not found")?;
                            let repo = Repo::open(&root).map_err(|e| e.to_string())?;
                            repo.diff_working(path.as_deref())
                                .map_err(|e| e.to_string())?
                        }
                        OpenTarget::CommitDiff {
                            commit,
                            base,
                            path,
                            old_path,
                            ..
                        } => {
                            let root = root.ok_or("project not found")?;
                            let repo = Repo::open(&root).map_err(|e| e.to_string())?;
                            let old = old_path.as_deref();
                            match (base, path) {
                                (Some(base), path) => {
                                    repo.compare_patch(&base, &commit, path.as_deref(), old)
                                }
                                (None, Some(path)) => repo.show_file(&commit, &path, old),
                                (None, None) => repo.show(&commit),
                            }
                            .map_err(|e| e.to_string())?
                        }
                        OpenTarget::TaskDiff { task } => {
                            rt.diff(task).map_err(|e| format!("{e:#}"))?
                        }
                        _ => return Err("not a diff target".to_string()),
                    };
                    Ok::<_, String>((text, markdown, pictured))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this._load = None;
                match res {
                    Ok((text, markdown, pictured)) => {
                        // Before the patch is compared: that of a picture need not change.
                        match pictured {
                            Some(Loaded::Picture(read, stamp)) => {
                                picture::put(&mut this.picture, read, cx);
                                this.stamp = Some(stamp);
                                cx.notify();
                            }
                            Some(_) => {}
                            None => {
                                this.picture = None;
                                this.stamp = None;
                            }
                        }
                        if this.last_text.as_deref() == Some(text.as_str())
                            && matches!(this.loaded, Some(Ok(_)))
                        {
                            return;
                        }
                        this.markdown = markdown;
                        match DiffFile::parse(&text) {
                            Ok(files) => {
                                let summary = Summary {
                                    files: files.len(),
                                    added: files.iter().map(|f| f.additions()).sum(),
                                    removed: files.iter().map(|f| f.deletions()).sum(),
                                    only_meta: only_meta(&files),
                                };
                                this.state.update(cx, |s, cx| s.set_files(files, cx));
                                this.last_text = Some(text);
                                this.loaded = Some(Ok(summary));
                                this.relayout = true;
                            }
                            Err(e) => {
                                this.last_text = None;
                                this.loaded = Some(Err(e.to_string()));
                            }
                        }
                    }
                    Err(e) => {
                        this.last_text = None;
                        this.loaded = Some(Err(e));
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Where the links of the rendered file lead from.
    fn preview_places(&self, cx: &App) -> Places {
        match self.file() {
            Some(OpenTarget::File { project, path, .. }) => self
                .model
                .read(cx)
                .project_root(project)
                .map(|root| Places::beside(project, root, &path))
                .unwrap_or_default(),
            _ => Places::default(),
        }
    }

    /// The file of a diff that shows a single one, as it is after the change.
    fn file(&self) -> Option<OpenTarget> {
        let (project, path, rev) = match &self.target {
            OpenTarget::WorkingDiff {
                project,
                path: Some(path),
            } => (*project, path, None),
            OpenTarget::CommitDiff {
                project,
                path: Some(path),
                commit,
                ..
            } => (*project, path, Some(commit.clone())),
            _ => return None,
        };
        Some(OpenTarget::File {
            project,
            path: path.clone(),
            rev,
        })
    }

    fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| {
            let next = match s.mode() {
                DiffMode::Split => DiffMode::Unified,
                _ => DiffMode::Split,
            };
            s.set_mode(next, cx);
        });
        cx.notify();
    }
}

impl gpui_kit::base::dock::Panel for DiffPanel {
    fn panel_name(&self) -> &'static str {
        "diff"
    }

    fn dump(&self, _: &gpui_kit::gpui::App) -> gpui_kit::base::dock::PanelState {
        crate::layout::panel_state(
            self.panel_name(),
            &crate::layout::DiffInfo {
                target: self.target.clone(),
                preview: self.preview,
                rendered: self.rendered,
            },
        )
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut Context<Self>) {
        self.active = active;
        AppModel::report_view(CenterView::Target(self.target.clone()), active, cx);
    }

    fn on_removed(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.active = false;
        AppModel::report_view(CenterView::Target(self.target.clone()), false, cx);
    }
}

impl Panel for DiffPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let closable = gpui_kit::base::dock::Panel::closable(self, cx);
        crate::tab_menu::tab_title(
            self.tab_label(cx).unwrap_or_default(),
            cx.entity_id(),
            closable,
        )
    }
}

impl EventEmitter<PanelEvent> for DiffPanel {}

impl Focusable for DiffPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DiffPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.relayout) {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let theme = cx.theme().clone();
        let summary = match &self.loaded {
            Some(Ok(s)) => format!("{} files, +{} \u{2212}{}", s.files, s.added, s.removed),
            _ => String::new(),
        };
        let rendered = self.markdown.clone().filter(|_| self.rendered);
        let view = self.picture.as_ref().and_then(|p| p.as_ref().ok());
        let shows_diff = rendered.is_none() && self.picture.is_none();
        let split = self.state.read(cx).mode() == DiffMode::Split;
        let toolbar = div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(SharedString::from(match view {
                Some(view) => view.read(cx).info(),
                None => summary,
            }))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .when_some(self.file(), |d, file| {
                        d.child(
                            Button::new("diff-open-file")
                                .ghost()
                                .xsmall()
                                .label("Open file")
                                .tooltip("The whole file; JSON and CSV data as a table")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    let t = file.clone();
                                    this.model.update(cx, |m, cx| m.open(t, cx));
                                })),
                        )
                    })
                    .when_some(view, |d, view| d.child(picture::size_button(view, cx)))
                    .when(self.markdown.is_some(), |d| {
                        d.child(
                            Button::new("diff-preview")
                                .ghost()
                                .xsmall()
                                .icon(if !self.rendered {
                                    IconName::Eye
                                } else {
                                    IconName::FileDiff
                                })
                                .label(if !self.rendered { "Preview" } else { "Changes" })
                                .tooltip(if !self.rendered {
                                    "Show the Markdown rendered, with these changes"
                                } else {
                                    "Show what changed"
                                })
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.set_rendered(!this.rendered);
                                    this.relayout = true;
                                    AppModel::tab_state_changed(cx);
                                    cx.notify();
                                })),
                        )
                    })
                    .when(shows_diff, |d| {
                        d.child(crate::wrap::button(cx)).child(
                            Button::new("diff-mode")
                                .ghost()
                                .xsmall()
                                .icon(if split {
                                    IconName::Rows2
                                } else {
                                    IconName::Columns2
                                })
                                .tooltip(if split { "Unified" } else { "Side by side" })
                                .on_click(
                                    cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_mode(cx)),
                                ),
                        )
                    })
                    .child(
                        Button::new("diff-refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh")
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.reload(cx))),
                    ),
            );

        let centered = |text: SharedString, color| {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p_3()
                .text_sm()
                .text_color(color)
                .child(text)
        };
        let body = match &self.loaded {
            None => centered("Loading\u{2026}".into(), theme.muted_foreground),
            Some(Err(e)) => centered(e.clone().into(), theme.red),
            Some(Ok(_)) if let Some(text) = rendered => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(code::markdown_view(
                    text,
                    theme.foreground,
                    &self.preview_places(cx),
                )),
            Some(Ok(s)) if s.files == 0 => centered("No changes".into(), theme.muted_foreground),
            Some(Ok(_)) if let Some(Ok(view)) = &self.picture => {
                div().flex_1().min_h_0().child(view.clone())
            }
            Some(Ok(_)) if let Some(Err(why)) = &self.picture => {
                centered(why.clone().into(), theme.muted_foreground)
            }
            Some(Ok(Summary {
                only_meta: Some(text),
                ..
            })) => centered(text.clone().into(), theme.muted_foreground),
            Some(Ok(_)) => div().flex_1().min_h_0().child(
                Diff::new(&self.state)
                    .sticky_header(true)
                    .soft_wrap(self.model.read(cx).wrap_lines())
                    .size_full(),
            ),
        };

        div()
            .id("diff-panel")
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .child(toolbar)
            .child(body)
    }
}

impl DiffPanel {
    fn tab_label(&self, cx: &App) -> Option<SharedString> {
        let name = match &self.target {
            OpenTarget::WorkingDiff { path: Some(p), .. } => {
                format!("\u{394} {}", p.rsplit('/').next().unwrap_or(p))
            }
            OpenTarget::WorkingDiff { path: None, .. } => "\u{394} Changes".to_string(),
            OpenTarget::CommitDiff { title, .. } => format!("\u{394} {}", truncate(title, 30)),
            OpenTarget::TaskDiff { task } => {
                let model = self.model.read(cx);
                match model.task(*task) {
                    Some(t) => {
                        format!("\u{394} {} {}", model.task_label(t), truncate(&t.title, 30))
                    }
                    None => "\u{394} task".to_string(),
                }
            }
            _ => "Diff".to_string(),
        };
        Some(name.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_rename_is_described_instead_of_shown() {
        let patch = "diff --git a/a.txt b/alpha.txt\nsimilarity index 100%\nrename from a.txt\nrename to alpha.txt\n";
        let files = DiffFile::parse(patch).unwrap();
        let text = only_meta(&files).expect("rename only");
        assert!(text.contains("Renamed a.txt \u{2192} alpha.txt"), "{text}");

        let patch = "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-x\n+y\n";
        assert_eq!(only_meta(&DiffFile::parse(patch).unwrap()), None);
    }
}
