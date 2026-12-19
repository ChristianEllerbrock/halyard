//! Center tab: a diff (working changes, a commit, or a task) in the kit's virtualized diff view.

use crate::state::{AppModel, OpenTarget};
use gpui_kit::base::dock::PanelEvent;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{Diff, DiffFile, DiffMode, DiffState};
use gpui_kit::component::dock::Panel;
use gpui_kit::gpui::{
    App, AppContext as _, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    Task, Window, div,
};
use orch_git::Repo;

pub struct DiffPanel {
    model: Entity<AppModel>,
    target: OpenTarget,
    state: Entity<DiffState>,
    /// `None` until the first load finishes.
    loaded: Option<Result<Summary, String>>,
    generation: u64,
    _load: Option<Task<()>>,
    focus_handle: FocusHandle,
}

#[derive(Clone, Copy)]
struct Summary {
    files: usize,
    added: usize,
    removed: usize,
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
        let mut this = Self {
            model: AppModel::global(cx),
            target,
            state: cx.new(|cx| DiffState::new(Vec::<DiffFile>::new(), cx)),
            loaded: None,
            generation: 0,
            _load: None,
            focus_handle: cx.focus_handle(),
        };
        this.reload(cx);
        this
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let model = self.model.read(cx);
        let target = self.target.clone();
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
                    let text = match target {
                        OpenTarget::WorkingDiff { path, .. } => {
                            let root = root.ok_or("project not found")?;
                            let repo = Repo::open(&root).map_err(|e| e.to_string())?;
                            repo.diff_working(path.as_deref())
                                .map_err(|e| e.to_string())?
                        }
                        OpenTarget::CommitDiff { commit, .. } => {
                            let root = root.ok_or("project not found")?;
                            let repo = Repo::open(&root).map_err(|e| e.to_string())?;
                            repo.show(&commit).map_err(|e| e.to_string())?
                        }
                        OpenTarget::TaskDiff { task } => {
                            rt.diff(task).map_err(|e| format!("{e:#}"))?
                        }
                        _ => return Err("not a diff target".to_string()),
                    };
                    DiffFile::parse(&text).map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loaded = Some(res.map(|files| {
                    let summary = Summary {
                        files: files.len(),
                        added: files.iter().map(|f| f.additions()).sum(),
                        removed: files.iter().map(|f| f.deletions()).sum(),
                    };
                    this.state.update(cx, |s, cx| s.set_files(files, cx));
                    summary
                }));
                cx.notify();
            });
        }));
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
}

impl Panel for DiffPanel {
    fn title(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.tab_name(cx).unwrap_or_default()
    }

    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        let name = match &self.target {
            OpenTarget::WorkingDiff { path: Some(p), .. } => {
                format!("\u{394} {}", p.rsplit('/').next().unwrap_or(p))
            }
            OpenTarget::WorkingDiff { path: None, .. } => "\u{394} Changes".to_string(),
            OpenTarget::CommitDiff { title, .. } => format!("\u{394} {}", truncate(title, 30)),
            OpenTarget::TaskDiff { task } => {
                let title = self
                    .model
                    .read(cx)
                    .task(*task)
                    .map(|t| t.title.clone())
                    .unwrap_or_else(|| "task".into());
                format!("\u{394} {}", truncate(&title, 30))
            }
            _ => "Diff".to_string(),
        };
        Some(name.into())
    }
}

impl EventEmitter<PanelEvent> for DiffPanel {}

impl Focusable for DiffPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for DiffPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let summary = match &self.loaded {
            Some(Ok(s)) => format!("{} files, +{} \u{2212}{}", s.files, s.added, s.removed),
            _ => String::new(),
        };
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
            .child(SharedString::from(summary))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new("diff-mode")
                            .ghost()
                            .xsmall()
                            .label(if split { "Unified" } else { "Split" })
                            .on_click(
                                cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_mode(cx)),
                            ),
                    )
                    .child(
                        Button::new("diff-refresh")
                            .ghost()
                            .xsmall()
                            .label("Refresh")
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
            Some(Ok(s)) if s.files == 0 => centered("No changes".into(), theme.muted_foreground),
            Some(Ok(_)) => div()
                .flex_1()
                .min_h_0()
                .child(Diff::new(&self.state).sticky_header(true).size_full()),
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
